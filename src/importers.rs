//! Eight zero-dependency personal data importers + recurring subscription & price-hike detector.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::json::{escape_json, parse_json, JsonVal};
use crate::sha256::sha256_hex;
use crate::sqlite3::{
    read_sqlite_tables, read_table_by_name, EventRow, ImportRow, LifeDb, SubscriptionRow,
};

#[derive(Debug, Clone)]
pub struct ImportSummary {
    pub source: String,
    pub added: usize,
    pub deduped: usize,
    pub subscriptions_found: usize,
}

pub fn detect_source(path: &Path) -> String {
    if path.is_dir() {
        return "notes".to_string();
    }
    let name = path
        .file_name()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let ext = path
        .extension()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default();

    if ext == "mbox" || name.ends_with(".mbox") {
        return "mbox".to_string();
    }
    if ext == "csv" {
        return "finance".to_string();
    }
    if ext == "ofx" || ext == "qfx" {
        return "ofx".to_string();
    }
    if ext == "xml" || name.contains("export.xml") {
        return "apple-health".to_string();
    }
    if ext == "md" || ext == "ics" {
        return "notes".to_string();
    }
    if name == "chat.db" {
        return "imessage".to_string();
    }
    if name == "history" || name == "history.db" || name == "places.sqlite" {
        return "browser".to_string();
    }
    if ext == "json" {
        if let Ok(head) = fs::read_to_string(path) {
            if head.contains("\"Browser History\"") {
                return "browser".to_string();
            }
            if head.contains("\"messages\"") {
                return "telegram".to_string();
            }
        }
        return "telegram".to_string();
    }
    if ext == "txt" {
        return "whatsapp".to_string();
    }
    // Check SQLite magic
    if let Ok(bytes) = fs::read(path) {
        if bytes.starts_with(b"SQLite format 3\0") {
            let tables = read_sqlite_tables(&bytes);
            if tables.contains_key("message") && tables.contains_key("handle") {
                return "imessage".to_string();
            }
            if tables.contains_key("urls")
                || tables.contains_key("moz_places")
                || tables.contains_key("history_items")
            {
                return "browser".to_string();
            }
        }
    }
    "notes".to_string()
}

pub fn import_into_db(db: &mut LifeDb, source: &str, path: &Path) -> io::Result<ImportSummary> {
    let resolved = if source == "auto" {
        detect_source(path)
    } else {
        source.to_lowercase()
    };

    let raw_events = match resolved.as_str() {
        "mbox" | "email" => import_mbox(path)?,
        "whatsapp" => import_whatsapp(path)?,
        "telegram" => import_telegram(path)?,
        "apple-health" | "health" => import_apple_health(path)?,
        "finance" | "csv" | "bank" => import_finance_csv(path)?,
        "ofx" | "qfx" => import_ofx(path)?,
        "browser" => import_browser(path)?,
        "imessage" => import_imessage(path)?,
        "notes" | "markdown" | "ics" => import_notes_and_ics(path)?,
        other => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "unknown source '{}' (expected: auto, mbox, whatsapp, telegram, apple-health, finance, ofx, browser, imessage, notes)",
                    other
                ),
            ));
        }
    };

    let mut existing: BTreeSet<String> = db.events.iter().map(|e| e.content_hash.clone()).collect();
    let mut next_id = db.events.iter().map(|e| e.id).max().unwrap_or(0) + 1;

    let mut added = 0usize;
    let mut deduped = 0usize;
    for mut ev in raw_events {
        if ev.content_hash.is_empty() {
            ev.content_hash = compute_event_hash(&ev);
        }
        if existing.contains(&ev.content_hash) {
            deduped += 1;
            continue;
        }
        existing.insert(ev.content_hash.clone());
        ev.id = next_id;
        next_id += 1;
        db.events.push(ev);
        added += 1;
    }

    db.subscriptions = detect_subscriptions(&db.events);

    let next_imp_id = db.imports.iter().map(|m| m.id).max().unwrap_or(0) + 1;
    db.imports.push(ImportRow {
        id: next_imp_id,
        source: resolved.clone(),
        path: path.display().to_string(),
        imported_at: now_iso_unix(),
        rows_added: added as i64,
        rows_deduped: deduped as i64,
    });

    Ok(ImportSummary {
        source: resolved,
        added,
        deduped,
        subscriptions_found: db.subscriptions.len(),
    })
}

pub fn compute_event_hash(ev: &EventRow) -> String {
    let key = format!(
        "{}|{}|{}|{}|{}|{}|{}|{}",
        ev.source, ev.category, ev.ts, ev.actor, ev.title, ev.body, ev.amount_cents, ev.currency
    );
    sha256_hex(key.as_bytes())
}

// 1. MBOX Email Importer
pub fn import_mbox(path: &Path) -> io::Result<Vec<EventRow>> {
    let raw = fs::read_to_string(path)?;
    let mut events = Vec::new();
    let mut cur_from = String::new();
    let mut cur_subj = String::new();
    let mut cur_date = String::new();
    let mut cur_body = String::new();
    let mut in_headers = false;
    let mut active = false;

    let flush = |events: &mut Vec<EventRow>,
                 from: &mut String,
                 subj: &mut String,
                 date: &mut String,
                 body: &mut String| {
        if from.is_empty() && subj.is_empty() && body.trim().is_empty() {
            return;
        }
        let mut ev = EventRow {
            id: 0,
            source: "mbox".into(),
            category: "email".into(),
            ts: date.trim().to_string(),
            actor: from.trim().to_string(),
            title: subj.trim().to_string(),
            body: body.trim().to_string(),
            amount_cents: 0,
            currency: String::new(),
            meta_json: "{}".into(),
            content_hash: String::new(),
        };
        ev.content_hash = compute_event_hash(&ev);
        events.push(ev);
        from.clear();
        subj.clear();
        date.clear();
        body.clear();
    };

    for line in raw.lines() {
        if line.starts_with("From ") {
            if active {
                flush(
                    &mut events,
                    &mut cur_from,
                    &mut cur_subj,
                    &mut cur_date,
                    &mut cur_body,
                );
            }
            active = true;
            in_headers = true;
            continue;
        }
        if !active {
            active = true;
            in_headers = true;
        }
        if in_headers {
            if line.trim().is_empty() {
                in_headers = false;
                continue;
            }
            if let Some(v) = strip_prefix_ci(line, "From:") {
                cur_from = v.trim().to_string();
            } else if let Some(v) = strip_prefix_ci(line, "Subject:") {
                cur_subj = v.trim().to_string();
            } else if let Some(v) = strip_prefix_ci(line, "Date:") {
                cur_date = v.trim().to_string();
            }
        } else {
            if !cur_body.is_empty() {
                cur_body.push('\n');
            }
            cur_body.push_str(line);
        }
    }
    if active {
        flush(
            &mut events,
            &mut cur_from,
            &mut cur_subj,
            &mut cur_date,
            &mut cur_body,
        );
    }
    Ok(events)
}

// 2. WhatsApp .txt Chat Importer
pub fn import_whatsapp(path: &Path) -> io::Result<Vec<EventRow>> {
    let raw = fs::read_to_string(path)?;
    let mut events: Vec<EventRow> = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim_start_matches('\u{feff}').trim_end();
        if let Some((ts, actor, msg)) = parse_whatsapp_line(trimmed) {
            let mut ev = EventRow {
                id: 0,
                source: "whatsapp".into(),
                category: "chat".into(),
                ts,
                actor,
                title: "WhatsApp message".into(),
                body: msg,
                amount_cents: 0,
                currency: String::new(),
                meta_json: "{}".into(),
                content_hash: String::new(),
            };
            ev.content_hash = compute_event_hash(&ev);
            events.push(ev);
        } else if let Some(last) = events.last_mut() {
            if !trimmed.is_empty() {
                last.body.push('\n');
                last.body.push_str(trimmed);
                last.content_hash = compute_event_hash(last);
            }
        }
    }
    Ok(events)
}

fn parse_whatsapp_line(line: &str) -> Option<(String, String, String)> {
    // Format A: [DD/MM/YYYY, HH:MM:SS] Sender: message
    if let Some(rest) = line.strip_prefix('[') {
        let (ts, after) = rest.split_once("] ")?;
        let (actor, msg) = after.split_once(": ")?;
        return Some((ts.trim().into(), actor.trim().into(), msg.into()));
    }
    // Format B: M/D/YY, HH:MM - Sender: message
    if let Some((ts, after)) = line.split_once(" - ") {
        if ts.contains('/') && ts.contains(':') {
            let (actor, msg) = after.split_once(": ")?;
            return Some((ts.trim().into(), actor.trim().into(), msg.into()));
        }
    }
    None
}

// 3. Telegram Desktop result.json Importer
pub fn import_telegram(path: &Path) -> io::Result<Vec<EventRow>> {
    let raw = fs::read_to_string(path)?;
    let Some(root) = parse_json(&raw) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid telegram JSON",
        ));
    };
    let chat_name = root
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("Telegram")
        .to_string();
    let Some(msgs) = root.get("messages").and_then(|v| v.as_arr()) else {
        return Ok(Vec::new());
    };
    let mut events = Vec::new();
    for m in msgs {
        let ts = m
            .get("date")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let actor = m
            .get("from")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown")
            .to_string();
        let body = extract_telegram_text(m.get("text"));
        if body.is_empty() {
            continue;
        }
        let mut ev = EventRow {
            id: 0,
            source: "telegram".into(),
            category: "chat".into(),
            ts,
            actor,
            title: chat_name.clone(),
            body,
            amount_cents: 0,
            currency: String::new(),
            meta_json: "{}".into(),
            content_hash: String::new(),
        };
        ev.content_hash = compute_event_hash(&ev);
        events.push(ev);
    }
    Ok(events)
}

fn extract_telegram_text(val: Option<&JsonVal>) -> String {
    match val {
        Some(JsonVal::Str(s)) => s.clone(),
        Some(JsonVal::Arr(arr)) => {
            let mut out = String::new();
            for item in arr {
                match item {
                    JsonVal::Str(s) => out.push_str(s),
                    JsonVal::Obj(m) => {
                        if let Some(JsonVal::Str(t)) = m.get("text") {
                            out.push_str(t);
                        }
                    }
                    _ => {}
                }
            }
            out
        }
        _ => String::new(),
    }
}

// 4. Apple Health export.xml Importer
pub fn import_apple_health(path: &Path) -> io::Result<Vec<EventRow>> {
    let raw = fs::read_to_string(path)?;
    let mut events = Vec::new();
    for line in raw.lines() {
        let t = line.trim();
        if !t.starts_with("<Record ") {
            continue;
        }
        let kind = xml_attr(t, "type").unwrap_or_default();
        let start = xml_attr(t, "startDate").unwrap_or_default();
        let val = xml_attr(t, "value").unwrap_or_default();
        let unit = xml_attr(t, "unit").unwrap_or_default();
        let src_name = xml_attr(t, "sourceName").unwrap_or_else(|| "Apple Health".into());
        let short_kind = kind
            .strip_prefix("HKQuantityTypeIdentifier")
            .or_else(|| kind.strip_prefix("HKCategoryTypeIdentifier"))
            .unwrap_or(&kind)
            .to_string();
        let mut ev = EventRow {
            id: 0,
            source: "apple-health".into(),
            category: "health".into(),
            ts: start,
            actor: src_name,
            title: short_kind,
            body: format!("{} {}", val, unit).trim().to_string(),
            amount_cents: (val.parse::<f64>().unwrap_or(0.0) * 100.0).round() as i64,
            currency: unit,
            meta_json: "{}".into(),
            content_hash: String::new(),
        };
        ev.content_hash = compute_event_hash(&ev);
        events.push(ev);
    }
    Ok(events)
}

fn xml_attr(tag: &str, name: &str) -> Option<String> {
    let needle = format!("{}=\"", name);
    let idx = tag.find(&needle)?;
    let rest = &tag[idx + needle.len()..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

// 5. Finance / Bank CSV Importer + Recurring Subscription & Price-Hike Detector
pub fn import_finance_csv(path: &Path) -> io::Result<Vec<EventRow>> {
    let raw = fs::read_to_string(path)?;
    let mut lines = raw.lines();
    let Some(header_line) = lines.next() else {
        return Ok(Vec::new());
    };
    let headers: Vec<String> = parse_csv_row(header_line)
        .into_iter()
        .map(|s| s.trim().to_lowercase())
        .collect();

    let date_idx = find_col(&headers, &["date", "posted", "timestamp", "time"]).unwrap_or(0);
    let desc_idx = find_col(
        &headers,
        &["merchant", "description", "payee", "name", "memo"],
    )
    .unwrap_or(1.min(headers.len().saturating_sub(1)));
    let amt_idx = find_col(&headers, &["amount", "total", "debit", "value"])
        .unwrap_or(2.min(headers.len().saturating_sub(1)));
    let cur_idx = find_col(&headers, &["currency", "ccy"]);
    let cat_idx = find_col(&headers, &["category", "type"]);

    let mut events = Vec::new();
    for line in lines {
        if line.trim().is_empty() {
            continue;
        }
        let cols = parse_csv_row(line);
        if cols.len() <= amt_idx || cols.len() <= desc_idx {
            continue;
        }
        let ts = cols
            .get(date_idx)
            .cloned()
            .unwrap_or_default()
            .trim()
            .to_string();
        let merchant = cols[desc_idx].trim().to_string();
        let amt_str = cols[amt_idx].trim().replace(['$', '€', '£', ',', ' '], "");
        let amt_f: f64 = amt_str.parse().unwrap_or(0.0);
        let cents = (amt_f * 100.0).round() as i64;
        let currency = cur_idx
            .and_then(|i| cols.get(i))
            .map(|s| s.trim().to_uppercase())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "USD".into());
        let category = cat_idx
            .and_then(|i| cols.get(i))
            .map(|s| s.trim().to_lowercase())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "finance".into());

        let mut ev = EventRow {
            id: 0,
            source: "finance".into(),
            category,
            ts,
            actor: merchant.clone(),
            title: merchant,
            body: format!("{:.2} {}", (cents as f64) / 100.0, currency),
            amount_cents: cents,
            currency,
            meta_json: "{}".into(),
            content_hash: String::new(),
        };
        ev.content_hash = compute_event_hash(&ev);
        events.push(ev);
    }
    Ok(events)
}

pub fn detect_subscriptions(events: &[EventRow]) -> Vec<SubscriptionRow> {
    let mut by_merchant: BTreeMap<String, Vec<(String, i64)>> = BTreeMap::new();
    for ev in events {
        if ev.source != "finance" || ev.amount_cents == 0 {
            continue;
        }
        let norm = normalize_merchant(&ev.actor);
        if norm.is_empty() {
            continue;
        }
        let charge = ev.amount_cents.abs();
        by_merchant
            .entry(norm)
            .or_default()
            .push((ev.ts.clone(), charge));
    }

    let mut subs = Vec::new();
    let mut id = 1i64;
    for (merchant, mut entries) in by_merchant {
        if entries.len() < 2 {
            continue;
        }
        entries.sort_by(|a, b| a.0.cmp(&b.0));

        // Infer cadence from day spacing between ISO dates (YYYY-MM-DD)
        let days: Vec<i64> = entries
            .iter()
            .filter_map(|(d, _)| parse_iso_days(d))
            .collect();
        let avg_gap = if days.len() >= 2 {
            let mut sum = 0i64;
            let mut cnt = 0i64;
            for w in days.windows(2) {
                let g = (w[1] - w[0]).abs();
                if g > 0 {
                    sum += g;
                    cnt += 1;
                }
            }
            if cnt > 0 {
                sum / cnt
            } else {
                30
            }
        } else {
            30
        };

        let (cadence, mult) = if (5..=10).contains(&avg_gap) {
            ("weekly", 52i64)
        } else if (24..=38).contains(&avg_gap) {
            ("monthly", 12i64)
        } else if (350..=380).contains(&avg_gap) {
            ("yearly", 1i64)
        } else {
            continue; // Not a clean recurring subscription cadence
        };

        let latest = entries.last().unwrap().1;
        let prev = entries[entries.len() - 2].1;
        let hike_pct = if prev > 0 && latest > prev {
            (((latest - prev) as f64 / (prev as f64)) * 100.0).round() as i64
        } else {
            0
        };
        let last_seen = entries.last().unwrap().0.clone();

        subs.push(SubscriptionRow {
            id,
            merchant,
            cadence: cadence.into(),
            occurrences: entries.len() as i64,
            latest_cents: latest,
            previous_cents: prev,
            hike_pct,
            annual_cents: latest * mult,
            last_seen,
        });
        id += 1;
    }
    subs
}

fn normalize_merchant(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.to_uppercase().chars() {
        if ch.is_ascii_alphabetic() || ch == ' ' {
            out.push(ch);
        }
    }
    out.split_whitespace().take(3).collect::<Vec<_>>().join(" ")
}

// 9. OFX / QFX Bank Statement Importer (SGML 1.x & XML 2.x)
pub fn import_ofx(path: &Path) -> io::Result<Vec<EventRow>> {
    let raw = fs::read_to_string(path)?;
    let currency = extract_ofx_tag(&raw, "CURDEF")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "USD".to_string());

    let mut events = Vec::new();
    let upper = raw.to_uppercase();
    let mut pos = 0usize;
    while let Some(rel) = upper[pos..].find("<STMTTRN>") {
        let start = pos + rel + "<STMTTRN>".len();
        let end = upper[start..]
            .find("</STMTTRN>")
            .or_else(|| upper[start..].find("<STMTTRN>"))
            .map(|e| start + e)
            .unwrap_or(raw.len());
        let block = &raw[start..end];
        let dt_raw = extract_ofx_tag(block, "DTPOSTED").unwrap_or_default();
        let ts = format_ofx_date(&dt_raw);
        let amt_raw = extract_ofx_tag(block, "TRNAMT").unwrap_or_default();
        let amt_f: f64 = amt_raw.trim().parse().unwrap_or(0.0);
        let cents = (amt_f * 100.0).round() as i64;
        let name = extract_ofx_tag(block, "NAME").unwrap_or_default();
        let memo = extract_ofx_tag(block, "MEMO").unwrap_or_default();
        let trntype = extract_ofx_tag(block, "TRNTYPE")
            .unwrap_or_else(|| "debit".into())
            .to_lowercase();
        let merchant = if !name.is_empty() { name } else { memo.clone() };
        if !merchant.is_empty() || cents != 0 {
            let body = if memo.is_empty() || memo == merchant {
                format!("{:.2} {}", (cents as f64) / 100.0, currency)
            } else {
                format!("{:.2} {} — {}", (cents as f64) / 100.0, currency, memo)
            };
            let mut ev = EventRow {
                id: 0,
                source: "finance".into(),
                category: trntype,
                ts,
                actor: merchant.clone(),
                title: merchant,
                body,
                amount_cents: cents,
                currency: currency.clone(),
                meta_json: "{\"format\":\"ofx\"}".into(),
                content_hash: String::new(),
            };
            ev.content_hash = compute_event_hash(&ev);
            events.push(ev);
        }
        pos = end;
    }
    Ok(events)
}

fn extract_ofx_tag(block: &str, tag: &str) -> Option<String> {
    let needle = format!("<{}>", tag.to_uppercase());
    let upper = block.to_uppercase();
    let idx = upper.find(&needle)?;
    let rest = &block[idx + needle.len()..];
    let end = rest.find(['<', '\r', '\n']).unwrap_or(rest.len());
    Some(rest[..end].trim().to_string())
}

fn format_ofx_date(raw: &str) -> String {
    let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() >= 8 {
        format!("{}-{}-{}", &digits[0..4], &digits[4..6], &digits[6..8])
    } else {
        raw.trim().to_string()
    }
}

fn parse_iso_days(ts: &str) -> Option<i64> {
    let date_part = ts.split(['T', ' ']).next()?;
    let mut it = date_part.split('-');
    let y: i64 = it.next()?.parse().ok()?;
    let m: i64 = it.next()?.parse().ok()?;
    let d: i64 = it.next()?.parse().ok()?;
    Some(y * 365 + m * 30 + d)
}

// 6. Browser History Importer (Chrome History, Firefox places.sqlite, Safari History.db, Takeout JSON)
pub fn import_browser(path: &Path) -> io::Result<Vec<EventRow>> {
    let bytes = fs::read(path)?;
    if bytes.starts_with(b"SQLite format 3\0") {
        let tables = read_sqlite_tables(&bytes);
        let mut events = Vec::new();
        if tables.contains_key("urls") {
            // Chrome History: id, url, title, visit_count, typed_count, last_visit_time
            for (_, cols) in read_table_by_name(&bytes, "urls") {
                if cols.len() >= 3 {
                    let url = cols[1].as_str();
                    let title = cols[2].as_str();
                    let ts = cols.get(5).map(|v| v.as_str()).unwrap_or_default();
                    let mut ev = EventRow {
                        id: 0,
                        source: "browser".into(),
                        category: "web".into(),
                        ts,
                        actor: "chrome".into(),
                        title: if title.is_empty() { url.clone() } else { title },
                        body: url,
                        amount_cents: 0,
                        currency: String::new(),
                        meta_json: "{}".into(),
                        content_hash: String::new(),
                    };
                    ev.content_hash = compute_event_hash(&ev);
                    events.push(ev);
                }
            }
        } else if tables.contains_key("moz_places") {
            for (_, cols) in read_table_by_name(&bytes, "moz_places") {
                if cols.len() >= 3 {
                    let url = cols[1].as_str();
                    let title = cols[2].as_str();
                    let mut ev = EventRow {
                        id: 0,
                        source: "browser".into(),
                        category: "web".into(),
                        ts: String::new(),
                        actor: "firefox".into(),
                        title: if title.is_empty() { url.clone() } else { title },
                        body: url,
                        amount_cents: 0,
                        currency: String::new(),
                        meta_json: "{}".into(),
                        content_hash: String::new(),
                    };
                    ev.content_hash = compute_event_hash(&ev);
                    events.push(ev);
                }
            }
        } else if tables.contains_key("history_items") {
            for (_, cols) in read_table_by_name(&bytes, "history_items") {
                if cols.len() >= 2 {
                    let url = cols[1].as_str();
                    let mut ev = EventRow {
                        id: 0,
                        source: "browser".into(),
                        category: "web".into(),
                        ts: String::new(),
                        actor: "safari".into(),
                        title: url.clone(),
                        body: url,
                        amount_cents: 0,
                        currency: String::new(),
                        meta_json: "{}".into(),
                        content_hash: String::new(),
                    };
                    ev.content_hash = compute_event_hash(&ev);
                    events.push(ev);
                }
            }
        }
        return Ok(events);
    }

    // Google Takeout BrowserHistory.json
    let raw = String::from_utf8_lossy(&bytes);
    let Some(root) = parse_json(&raw) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid browser history file",
        ));
    };
    let Some(items) = root.get("Browser History").and_then(|v| v.as_arr()) else {
        return Ok(Vec::new());
    };
    let mut events = Vec::new();
    for item in items {
        let title = item
            .get("title")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let url = item
            .get("url")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let usec = item
            .get("time_usec")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0) as i64;
        let mut ev = EventRow {
            id: 0,
            source: "browser".into(),
            category: "web".into(),
            ts: (usec / 1_000_000).to_string(),
            actor: "takeout".into(),
            title: if title.is_empty() { url.clone() } else { title },
            body: url,
            amount_cents: 0,
            currency: String::new(),
            meta_json: "{}".into(),
            content_hash: String::new(),
        };
        ev.content_hash = compute_event_hash(&ev);
        events.push(ev);
    }
    Ok(events)
}

// 7. macOS iMessage chat.db Importer (pure-Rust SQLite reader)
pub fn import_imessage(path: &Path) -> io::Result<Vec<EventRow>> {
    let bytes = fs::read(path)?;
    if !bytes.starts_with(b"SQLite format 3\0") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "not a SQLite3 chat.db file",
        ));
    }
    let mut handles: BTreeMap<i64, String> = BTreeMap::new();
    for (rowid, cols) in read_table_by_name(&bytes, "handle") {
        if let Some(id_str) = cols.get(1).map(|v| v.as_str()) {
            handles.insert(rowid, id_str);
        }
    }
    let mut events = Vec::new();
    for (_, cols) in read_table_by_name(&bytes, "message") {
        // Common chat.db layout: (rowid, guid, text, ..., handle_id, ..., date) OR synthetic (id, handle_id, date, text)
        let (actor, ts, body) =
            if cols.len() >= 4 && cols[2].as_str().len() > 2 && cols[1].as_i64() > 0 {
                let h = cols[1].as_i64();
                (
                    handles
                        .get(&h)
                        .cloned()
                        .unwrap_or_else(|| format!("handle:{}", h)),
                    cols[2].as_str(),
                    cols[3].as_str(),
                )
            } else if cols.len() >= 3 {
                ("imessage".to_string(), cols[1].as_str(), cols[2].as_str())
            } else {
                continue;
            };
        if body.trim().is_empty() {
            continue;
        }
        let mut ev = EventRow {
            id: 0,
            source: "imessage".into(),
            category: "chat".into(),
            ts,
            actor,
            title: "iMessage".into(),
            body,
            amount_cents: 0,
            currency: String::new(),
            meta_json: "{}".into(),
            content_hash: String::new(),
        };
        ev.content_hash = compute_event_hash(&ev);
        events.push(ev);
    }
    Ok(events)
}

// 8. Markdown Notes & .ics Calendar Importer
pub fn import_notes_and_ics(path: &Path) -> io::Result<Vec<EventRow>> {
    let mut events = Vec::new();
    if path.is_dir() {
        walk_notes(path, &mut events)?;
    } else {
        import_single_note_or_ics(path, &mut events)?;
    }
    Ok(events)
}

fn walk_notes(dir: &Path, events: &mut Vec<EventRow>) -> io::Result<()> {
    let mut entries: Vec<_> = fs::read_dir(dir)?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            let name = p
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            if !name.starts_with('.') {
                walk_notes(&p, events)?;
            }
        } else {
            import_single_note_or_ics(&p, events)?;
        }
    }
    Ok(())
}

fn import_single_note_or_ics(path: &Path, events: &mut Vec<EventRow>) -> io::Result<()> {
    let ext = path
        .extension()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if ext == "ics" {
        let raw = fs::read_to_string(path)?;
        let mut in_ev = false;
        let mut summary = String::new();
        let mut dtstart = String::new();
        let mut desc = String::new();
        for line in raw.lines() {
            let l = line.trim();
            if l == "BEGIN:VEVENT" {
                in_ev = true;
                summary.clear();
                dtstart.clear();
                desc.clear();
            } else if l == "END:VEVENT" && in_ev {
                in_ev = false;
                let mut ev = EventRow {
                    id: 0,
                    source: "calendar".into(),
                    category: "event".into(),
                    ts: dtstart.clone(),
                    actor: "ics".into(),
                    title: summary.clone(),
                    body: desc.clone(),
                    amount_cents: 0,
                    currency: String::new(),
                    meta_json: format!("{{\"file\":{}}}", escape_json(&path.display().to_string())),
                    content_hash: String::new(),
                };
                ev.content_hash = compute_event_hash(&ev);
                events.push(ev);
            } else if in_ev {
                if let Some(v) = l.strip_prefix("SUMMARY:") {
                    summary = v.to_string();
                } else if let Some(v) = l.strip_prefix("DTSTART") {
                    if let Some((_, val)) = v.split_once(':') {
                        dtstart = val.to_string();
                    }
                } else if let Some(v) = l.strip_prefix("DESCRIPTION:") {
                    desc = v.to_string();
                }
            }
        }
    } else if ext == "md" || ext == "markdown" || ext == "txt" {
        let raw = fs::read_to_string(path)?;
        let mut title = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "note".into());
        let mut ts = String::new();
        for line in raw.lines().take(20) {
            if let Some(h) = line.strip_prefix("# ") {
                title = h.trim().to_string();
            } else if let Some(d) = line.strip_prefix("date:") {
                ts = d.trim().trim_matches('"').to_string();
            }
        }
        let mut ev = EventRow {
            id: 0,
            source: "notes".into(),
            category: "note".into(),
            ts,
            actor: "local".into(),
            title,
            body: raw,
            amount_cents: 0,
            currency: String::new(),
            meta_json: format!("{{\"file\":{}}}", escape_json(&path.display().to_string())),
            content_hash: String::new(),
        };
        ev.content_hash = compute_event_hash(&ev);
        events.push(ev);
    }
    Ok(())
}

fn find_col(headers: &[String], candidates: &[&str]) -> Option<usize> {
    for c in candidates {
        if let Some(pos) = headers.iter().position(|h| h == c || h.contains(c)) {
            return Some(pos);
        }
    }
    None
}

fn parse_csv_row(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                if in_quotes && chars.peek() == Some(&'"') {
                    chars.next();
                    cur.push('"');
                } else {
                    in_quotes = !in_quotes;
                }
            }
            ',' if !in_quotes => {
                out.push(cur.clone());
                cur.clear();
            }
            other => cur.push(other),
        }
    }
    out.push(cur);
    out
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() >= prefix.len() && s[..prefix.len()].eq_ignore_ascii_case(prefix) {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

fn now_iso_unix() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("unix:{}", secs)
}
