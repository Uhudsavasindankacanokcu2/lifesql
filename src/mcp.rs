//! Stdio JSON-RPC 2.0 MCP server for LifeSQL (supports --redact-pii by default for AI safety).

use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Write};
use std::path::Path;

use crate::json::{escape_json, extract_json_id, parse_json};
use crate::search::bm25_search;
use crate::sql::eval_sql;
use crate::sqlite3::LifeDb;

pub fn handle_mcp_request(line: &str, default_db: &Path, default_redact: bool) -> Option<String> {
    let val = parse_json(line)?;
    let method = val.get("method")?.as_str()?;
    let id = extract_json_id(line);
    if method == "notifications/initialized" || id.is_none() {
        return None;
    }
    let id = id.unwrap();

    match method {
        "initialize" => Some(format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{{\"protocolVersion\":\"2024-11-05\",\"capabilities\":{{\"tools\":{{}}}},\"serverInfo\":{{\"name\":\"lifesql\",\"version\":\"1.0.0\"}}}}}}",
            id
        )),
        "tools/list" => Some(format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{{\"tools\":[{{\"name\":\"lifesql_search\",\"description\":\"BM25 full-text search across your local LifeSQL personal warehouse (PII-redacted)\",\"inputSchema\":{{\"type\":\"object\",\"required\":[\"query\"],\"properties\":{{\"query\":{{\"type\":\"string\"}},\"source\":{{\"type\":\"string\"}},\"limit\":{{\"type\":\"integer\"}},\"db\":{{\"type\":\"string\"}}}}}}}},{{\"name\":\"lifesql_sql\",\"description\":\"Run read-only SQL SELECT queries over events, subscriptions, and imports tables\",\"inputSchema\":{{\"type\":\"object\",\"required\":[\"query\"],\"properties\":{{\"query\":{{\"type\":\"string\"}},\"db\":{{\"type\":\"string\"}}}}}}}},{{\"name\":\"lifesql_subscriptions\",\"description\":\"List detected recurring subscriptions, annual burn, and silent price hikes\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"db\":{{\"type\":\"string\"}}}}}}}},{{\"name\":\"lifesql_stats\",\"description\":\"Summarize event counts by source and import history in the local warehouse\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"db\":{{\"type\":\"string\"}}}}}}}}]}}}}",
            id
        )),
        "tools/call" => {
            let params = val.get("params")?;
            let name = params.get("name")?.as_str()?;
            let args = params.get("arguments");
            let db_path = args
                .and_then(|a| a.get("db"))
                .and_then(|v| v.as_str())
                .map(Path::new)
                .unwrap_or(default_db);

            let res = dispatch_tool(name, args, db_path, default_redact);
            match res {
                Ok(text) => Some(format!(
                    "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{{\"content\":[{{\"type\":\"text\",\"text\":{}}}]}}}}",
                    id,
                    escape_json(&text)
                )),
                Err(err) => Some(format!(
                    "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{{\"isError\":true,\"content\":[{{\"type\":\"text\",\"text\":{}}}]}}}}",
                    id,
                    escape_json(&err)
                )),
            }
        }
        _ => Some(format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":{},\"error\":{{\"code\":-32601,\"message\":\"method not found\"}}}}",
            id
        )),
    }
}

fn dispatch_tool(
    name: &str,
    args: Option<&crate::json::JsonVal>,
    db_path: &Path,
    redact: bool,
) -> Result<String, String> {
    let db = LifeDb::load(db_path).map_err(|e| e.to_string())?;
    match name {
        "lifesql_search" => {
            let query = args
                .and_then(|a| a.get("query"))
                .and_then(|v| v.as_str())
                .ok_or("missing query")?;
            let source = args.and_then(|a| a.get("source")).and_then(|v| v.as_str());
            let limit = args
                .and_then(|a| a.get("limit"))
                .and_then(|v| v.as_f64())
                .map(|n| n as usize)
                .unwrap_or(10);
            let hits = bm25_search(&db, query, source, None, limit, redact);
            if hits.is_empty() {
                return Ok("No matching events.".into());
            }
            let lines: Vec<String> = hits
                .iter()
                .map(|h| {
                    format!(
                        "[{:.2}] ({}) {} | {} | {}",
                        h.score, h.event.source, h.event.ts, h.event.title, h.event.body
                    )
                })
                .collect();
            Ok(lines.join("\n"))
        }
        "lifesql_sql" => {
            let query = args
                .and_then(|a| a.get("query"))
                .and_then(|v| v.as_str())
                .ok_or("missing query")?;
            let res = eval_sql(&db, query)?;
            Ok(res.format_table())
        }
        "lifesql_subscriptions" => {
            if db.subscriptions.is_empty() {
                return Ok("No recurring subscriptions detected.".into());
            }
            let lines: Vec<String> = db
                .subscriptions
                .iter()
                .map(|s| {
                    let hike = if s.hike_pct > 0 {
                        format!(" [PRICE HIKE +{}%]", s.hike_pct)
                    } else {
                        String::new()
                    };
                    format!(
                        "{} ({}) — ${:.2} (${:.2}/yr, {} charges){}",
                        s.merchant,
                        s.cadence,
                        (s.latest_cents as f64) / 100.0,
                        (s.annual_cents as f64) / 100.0,
                        s.occurrences,
                        hike
                    )
                })
                .collect();
            Ok(lines.join("\n"))
        }
        "lifesql_stats" => {
            let mut by_src: BTreeMap<String, usize> = BTreeMap::new();
            for e in &db.events {
                *by_src.entry(e.source.clone()).or_insert(0) += 1;
            }
            let mut lines = vec![format!(
                "events={} subscriptions={} imports={}",
                db.events.len(),
                db.subscriptions.len(),
                db.imports.len()
            )];
            for (k, v) in by_src {
                lines.push(format!("  {}: {}", k, v));
            }
            Ok(lines.join("\n"))
        }
        other => Err(format!("unknown tool: {}", other)),
    }
}

pub fn serve_stdio(default_db: &Path, redact: bool) -> io::Result<()> {
    let stdin = io::stdin();
    let mut reader = BufReader::new(stdin.lock());
    let stdout = io::stdout();
    let mut out = stdout.lock();

    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(len_str) = trimmed.strip_prefix("Content-Length:") {
            let len: usize = len_str.trim().parse().unwrap_or(0);
            loop {
                let mut hdr = String::new();
                if reader.read_line(&mut hdr)? == 0 || hdr.trim().is_empty() {
                    break;
                }
            }
            let mut buf = vec![0u8; len];
            io::Read::read_exact(&mut reader, &mut buf)?;
            let body = String::from_utf8_lossy(&buf);
            if let Some(resp) = handle_mcp_request(&body, default_db, redact) {
                write!(out, "Content-Length: {}\r\n\r\n{}", resp.len(), resp)?;
                out.flush()?;
            }
        } else if let Some(resp) = handle_mcp_request(trimmed, default_db, redact) {
            writeln!(out, "{}", resp)?;
            out.flush()?;
        }
    }
    Ok(())
}
