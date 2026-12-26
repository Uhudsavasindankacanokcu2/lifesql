//! Built-in zero-dependency SQL subset evaluator over LifeDb tables (`events`, `subscriptions`, `imports`).

use std::collections::BTreeMap;

use crate::json::escape_json;
use crate::sqlite3::LifeDb;

#[derive(Debug, Clone)]
pub struct QueryResult {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<String>>,
}

impl QueryResult {
    pub fn to_json(&self) -> String {
        let mut items = Vec::with_capacity(self.rows.len());
        for row in &self.rows {
            let mut pairs = Vec::with_capacity(self.columns.len());
            for (c, v) in self.columns.iter().zip(row.iter()) {
                pairs.push(format!("{}:{}", escape_json(c), escape_json(v)));
            }
            items.push(format!("{{{}}}", pairs.join(",")));
        }
        format!("[{}]", items.join(","))
    }

    pub fn format_table(&self) -> String {
        if self.rows.is_empty() {
            return "(0 rows)".to_string();
        }
        let mut widths: Vec<usize> = self.columns.iter().map(|c| c.len()).collect();
        for r in &self.rows {
            for (i, v) in r.iter().enumerate() {
                if i < widths.len() {
                    widths[i] = widths[i].max(v.len().min(48));
                }
            }
        }
        let mut lines = Vec::new();
        let hdr: Vec<String> = self
            .columns
            .iter()
            .enumerate()
            .map(|(i, c)| format!("{:<w$}", c, w = widths[i]))
            .collect();
        lines.push(hdr.join(" | "));
        let sep: Vec<String> = widths.iter().map(|&w| "-".repeat(w)).collect();
        lines.push(sep.join("-+-"));
        for r in &self.rows {
            let cells: Vec<String> = r
                .iter()
                .enumerate()
                .map(|(i, v)| {
                    let s: String = v.replace('\n', " ").chars().take(48).collect();
                    format!("{:<w$}", s, w = widths.get(i).copied().unwrap_or(10))
                })
                .collect();
            lines.push(cells.join(" | "));
        }
        lines.join("\n")
    }
}

pub fn eval_sql(db: &LifeDb, query: &str) -> Result<QueryResult, String> {
    let clean = query.trim().trim_end_matches(';').trim();
    let upper = clean.to_uppercase();
    if !upper.starts_with("SELECT ") {
        return Err("only SELECT queries are supported by built-in SQL evaluator".into());
    }
    let from_pos = upper
        .find(" FROM ")
        .ok_or_else(|| "missing FROM clause".to_string())?;
    let select_part = clean[7..from_pos].trim();
    let after_from = clean[from_pos + 6..].trim();

    let (table_name, rest) = split_first_word(after_from);
    let table_lower = table_name.to_lowercase();
    let (all_cols, raw_rows) = load_table_as_maps(db, &table_lower)?;

    // Parse optional WHERE, GROUP BY, ORDER BY, LIMIT
    let (where_clause, group_col, order_spec, limit) = parse_clauses(rest);

    let filtered: Vec<BTreeMap<String, String>> = raw_rows
        .into_iter()
        .filter(|r| match &where_clause {
            None => true,
            Some(cond) => eval_where(r, cond),
        })
        .collect();

    let sel_items: Vec<String> = select_part
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    let has_agg = sel_items.iter().any(|s| {
        let u = s.to_uppercase();
        u.starts_with("COUNT(") || u.starts_with("SUM(")
    });

    if let Some(gcol) = group_col {
        let mut groups: BTreeMap<String, Vec<&BTreeMap<String, String>>> = BTreeMap::new();
        for r in &filtered {
            let k = r.get(&gcol).cloned().unwrap_or_default();
            groups.entry(k).or_default().push(r);
        }
        let mut out_rows = Vec::new();
        for (gk, grp) in groups {
            let mut row = Vec::new();
            for item in &sel_items {
                row.push(eval_agg_item(item, &gcol, &gk, &grp));
            }
            out_rows.push(row);
        }
        sort_and_limit(&sel_items, &mut out_rows, order_spec.as_deref(), limit);
        return Ok(QueryResult {
            columns: sel_items,
            rows: out_rows,
        });
    }

    if has_agg {
        let refs: Vec<&BTreeMap<String, String>> = filtered.iter().collect();
        let row: Vec<String> = sel_items
            .iter()
            .map(|item| eval_agg_item(item, "", "", &refs))
            .collect();
        return Ok(QueryResult {
            columns: sel_items,
            rows: vec![row],
        });
    }

    let cols: Vec<String> = if sel_items.len() == 1 && sel_items[0] == "*" {
        all_cols
    } else {
        sel_items.iter().map(|s| s.to_lowercase()).collect()
    };

    let mut out_rows: Vec<Vec<String>> = filtered
        .iter()
        .map(|r| {
            cols.iter()
                .map(|c| r.get(c).cloned().unwrap_or_default())
                .collect()
        })
        .collect();
    sort_and_limit(&cols, &mut out_rows, order_spec.as_deref(), limit);
    Ok(QueryResult {
        columns: cols,
        rows: out_rows,
    })
}

fn eval_agg_item(item: &str, gcol: &str, gk: &str, grp: &[&BTreeMap<String, String>]) -> String {
    let u = item.to_uppercase();
    if u.starts_with("COUNT(") {
        grp.len().to_string()
    } else if u.starts_with("SUM(") && u.ends_with(')') {
        let inner = item[4..item.len() - 1].trim().to_lowercase();
        let sum: i64 = grp
            .iter()
            .filter_map(|r| r.get(&inner).and_then(|v| v.parse::<i64>().ok()))
            .sum();
        sum.to_string()
    } else if item.eq_ignore_ascii_case(gcol) {
        gk.to_string()
    } else {
        grp.first()
            .and_then(|r| r.get(&item.to_lowercase()).cloned())
            .unwrap_or_default()
    }
}

fn sort_and_limit(
    cols: &[String],
    rows: &mut Vec<Vec<String>>,
    order_spec: Option<&str>,
    limit: Option<usize>,
) {
    if let Some(spec) = order_spec {
        let parts: Vec<&str> = spec.split_whitespace().collect();
        if let Some(col) = parts.first() {
            let desc = parts
                .get(1)
                .map(|d| d.eq_ignore_ascii_case("DESC"))
                .unwrap_or(false);
            if let Some(idx) = cols.iter().position(|c| c.eq_ignore_ascii_case(col)) {
                rows.sort_by(|a, b| {
                    let av = a.get(idx).map(|s| s.as_str()).unwrap_or("");
                    let bv = b.get(idx).map(|s| s.as_str()).unwrap_or("");
                    let ord = match (av.parse::<i64>(), bv.parse::<i64>()) {
                        (Ok(an), Ok(bn)) => an.cmp(&bn),
                        _ => av.cmp(bv),
                    };
                    if desc {
                        ord.reverse()
                    } else {
                        ord
                    }
                });
            }
        }
    }
    if let Some(n) = limit {
        rows.truncate(n);
    }
}

type TableData = (Vec<String>, Vec<BTreeMap<String, String>>);

fn load_table_as_maps(db: &LifeDb, table: &str) -> Result<TableData, String> {
    match table {
        "events" => {
            let cols = vec![
                "id",
                "source",
                "category",
                "ts",
                "actor",
                "title",
                "body",
                "amount_cents",
                "currency",
            ]
            .into_iter()
            .map(String::from)
            .collect();
            let rows = db
                .events
                .iter()
                .map(|e| {
                    let mut m = BTreeMap::new();
                    m.insert("id".into(), e.id.to_string());
                    m.insert("source".into(), e.source.clone());
                    m.insert("category".into(), e.category.clone());
                    m.insert("ts".into(), e.ts.clone());
                    m.insert("actor".into(), e.actor.clone());
                    m.insert("title".into(), e.title.clone());
                    m.insert("body".into(), e.body.clone());
                    m.insert("amount_cents".into(), e.amount_cents.to_string());
                    m.insert("currency".into(), e.currency.clone());
                    m.insert("content_hash".into(), e.content_hash.clone());
                    m
                })
                .collect();
            Ok((cols, rows))
        }
        "subscriptions" => {
            let cols = vec![
                "id",
                "merchant",
                "cadence",
                "occurrences",
                "latest_cents",
                "previous_cents",
                "hike_pct",
                "annual_cents",
                "last_seen",
            ]
            .into_iter()
            .map(String::from)
            .collect();
            let rows = db
                .subscriptions
                .iter()
                .map(|s| {
                    let mut m = BTreeMap::new();
                    m.insert("id".into(), s.id.to_string());
                    m.insert("merchant".into(), s.merchant.clone());
                    m.insert("cadence".into(), s.cadence.clone());
                    m.insert("occurrences".into(), s.occurrences.to_string());
                    m.insert("latest_cents".into(), s.latest_cents.to_string());
                    m.insert("previous_cents".into(), s.previous_cents.to_string());
                    m.insert("hike_pct".into(), s.hike_pct.to_string());
                    m.insert("annual_cents".into(), s.annual_cents.to_string());
                    m.insert("last_seen".into(), s.last_seen.clone());
                    m
                })
                .collect();
            Ok((cols, rows))
        }
        "imports" => {
            let cols = vec![
                "id",
                "source",
                "path",
                "imported_at",
                "rows_added",
                "rows_deduped",
            ]
            .into_iter()
            .map(String::from)
            .collect();
            let rows = db
                .imports
                .iter()
                .map(|x| {
                    let mut m = BTreeMap::new();
                    m.insert("id".into(), x.id.to_string());
                    m.insert("source".into(), x.source.clone());
                    m.insert("path".into(), x.path.clone());
                    m.insert("imported_at".into(), x.imported_at.clone());
                    m.insert("rows_added".into(), x.rows_added.to_string());
                    m.insert("rows_deduped".into(), x.rows_deduped.to_string());
                    m
                })
                .collect();
            Ok((cols, rows))
        }
        other => Err(format!(
            "unknown table '{}' (expected: events, subscriptions, imports)",
            other
        )),
    }
}

fn split_first_word(s: &str) -> (&str, &str) {
    let s = s.trim();
    match s.find(char::is_whitespace) {
        Some(idx) => (&s[..idx], s[idx..].trim()),
        None => (s, ""),
    }
}

fn parse_clauses(
    rest: &str,
) -> (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<usize>,
) {
    let upper = rest.to_uppercase();
    let markers = ["WHERE ", "GROUP BY ", "ORDER BY ", "LIMIT "];
    let mut positions: Vec<(usize, &str)> = Vec::new();
    for m in markers {
        if let Some(p) = upper.find(m) {
            positions.push((p, m));
        }
    }
    positions.sort_by_key(|x| x.0);

    let mut where_c = None;
    let mut group_c = None;
    let mut order_c = None;
    let mut limit_c = None;

    for (i, &(pos, kw)) in positions.iter().enumerate() {
        let end = positions.get(i + 1).map(|x| x.0).unwrap_or(rest.len());
        let val = rest[pos + kw.len()..end].trim();
        match kw {
            "WHERE " => where_c = Some(val.to_string()),
            "GROUP BY " => group_c = Some(val.to_lowercase()),
            "ORDER BY " => order_c = Some(val.to_string()),
            "LIMIT " => limit_c = val.parse::<usize>().ok(),
            _ => {}
        }
    }
    (where_c, group_c, order_c, limit_c)
}

fn eval_where(row: &BTreeMap<String, String>, cond: &str) -> bool {
    // Support simple AND conjunctions of col = 'val', col LIKE '%x%', col > N, col < N
    for part in cond.split(" AND ").flat_map(|s| s.split(" and ")) {
        let p = part.trim();
        let u = p.to_uppercase();
        if let Some(idx) = u.find(" LIKE ") {
            let col = p[..idx].trim().to_lowercase();
            let pat = p[idx + 6..]
                .trim()
                .trim_matches('\'')
                .trim_matches('%')
                .to_lowercase();
            let val = row.get(&col).map(|s| s.to_lowercase()).unwrap_or_default();
            if !val.contains(&pat) {
                return false;
            }
        } else if let Some((l, r)) = p.split_once(">=") {
            if !cmp_num(row, l, r, |a, b| a >= b) {
                return false;
            }
        } else if let Some((l, r)) = p.split_once("<=") {
            if !cmp_num(row, l, r, |a, b| a <= b) {
                return false;
            }
        } else if let Some((l, r)) = p.split_once("!=") {
            let col = l.trim().to_lowercase();
            let want = r.trim().trim_matches('\'');
            let val = row.get(&col).map(|s| s.as_str()).unwrap_or("");
            if val.eq_ignore_ascii_case(want) {
                return false;
            }
        } else if let Some((l, r)) = p.split_once('>') {
            if !cmp_num(row, l, r, |a, b| a > b) {
                return false;
            }
        } else if let Some((l, r)) = p.split_once('<') {
            if !cmp_num(row, l, r, |a, b| a < b) {
                return false;
            }
        } else if let Some((l, r)) = p.split_once('=') {
            let col = l.trim().to_lowercase();
            let want = r.trim().trim_matches('\'');
            let val = row.get(&col).map(|s| s.as_str()).unwrap_or("");
            if !val.eq_ignore_ascii_case(want) {
                return false;
            }
        }
    }
    true
}

fn cmp_num<F: Fn(i64, i64) -> bool>(
    row: &BTreeMap<String, String>,
    l: &str,
    r: &str,
    f: F,
) -> bool {
    let col = l.trim().to_lowercase();
    let rhs: i64 = r.trim().trim_matches('\'').parse().unwrap_or(0);
    let lhs: i64 = row
        .get(&col)
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(0);
    f(lhs, rhs)
}
