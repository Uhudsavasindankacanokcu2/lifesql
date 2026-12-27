//! 16 built-in end-to-end verification tests + 5,000-event benchmark for LifeSQL.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use crate::importers::{compute_event_hash, import_into_db};
use crate::mcp::handle_mcp_request;
use crate::redact::redact_pii;
use crate::search::bm25_search;
use crate::sql::eval_sql;
use crate::sqlite3::{encode_record, EventRow, LifeDb, SqlVal};
use crate::timeline::render_almanac_html;

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        let p = std::env::temp_dir().join(format!("lifesql-test-{}-{}", tag, std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).expect("create temp dir");
        Self { path: p }
    }
    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

type TestFn = fn() -> Result<(), String>;

pub fn run_selftest() -> Result<usize, String> {
    let tests: &[(&str, TestFn)] = &[
        ("t01_mbox_import_and_dedup", t01_mbox_import_and_dedup),
        (
            "t02_whatsapp_multiline_import",
            t02_whatsapp_multiline_import,
        ),
        ("t03_telegram_json_import", t03_telegram_json_import),
        ("t04_apple_health_xml_import", t04_apple_health_xml_import),
        (
            "t05_finance_csv_subscription_hike",
            t05_finance_csv_subscription_hike,
        ),
        (
            "t06_browser_takeout_json_import",
            t06_browser_takeout_json_import,
        ),
        (
            "t07_browser_chrome_sqlite_import",
            t07_browser_chrome_sqlite_import,
        ),
        (
            "t08_imessage_chatdb_sqlite_import",
            t08_imessage_chatdb_sqlite_import,
        ),
        ("t09_notes_markdown_and_ics", t09_notes_markdown_and_ics),
        (
            "t10_sqlite3_multipage_and_overflow_roundtrip",
            t10_sqlite3_multipage_and_overflow_roundtrip,
        ),
        (
            "t11_sqlite3_cli_pragma_integrity_check",
            t11_sqlite3_cli_pragma_integrity_check,
        ),
        ("t12_bm25_search_and_ranking", t12_bm25_search_and_ranking),
        ("t13_pii_redactor", t13_pii_redactor),
        ("t14_sql_subset_evaluator", t14_sql_subset_evaluator),
        ("t15_almanac_html_generation", t15_almanac_html_generation),
        ("t16_mcp_jsonrpc_roundtrip", t16_mcp_jsonrpc_roundtrip),
        (
            "t17_ofx_bank_statement_and_subscription",
            t17_ofx_bank_statement_and_subscription,
        ),
        (
            "t18_ofx_dedup_and_sqlite_integrity",
            t18_ofx_dedup_and_sqlite_integrity,
        ),
        (
            "t19_inverted_search_index_sqlite_integrity",
            t19_inverted_search_index_sqlite_integrity,
        ),
        (
            "t20_indexed_vs_scan_bm25_parity",
            t20_indexed_vs_scan_bm25_parity,
        ),
        ("t21_rebuild_index_roundtrip", t21_rebuild_index_roundtrip),
    ];

    for (name, f) in tests {
        f().map_err(|e| format!("FAIL {}: {}", name, e))?;
        println!("  PASS {}", name);
    }
    Ok(tests.len())
}

fn t01_mbox_import_and_dedup() -> Result<(), String> {
    let td = TempDir::new("t01");
    let mbox = td.path().join("mail.mbox");
    fs::write(
        &mbox,
        "From alice@example.com Mon Jan 01 00:00:00 2026\nFrom: Alice <alice@example.com>\nSubject: Rust Migration\nDate: 2026-01-01\n\nWe finished the Rust port.\n\nFrom bob@example.com Tue Jan 02 00:00:00 2026\nFrom: Bob <bob@example.com>\nSubject: Flight Receipt\nDate: 2026-01-02\n\nBooking confirmed.\n",
    )
    .map_err(|e| e.to_string())?;
    let mut db = LifeDb::default();
    let s1 = import_into_db(&mut db, "mbox", &mbox).map_err(|e| e.to_string())?;
    if s1.added != 2 || s1.deduped != 0 {
        return Err(format!("expected 2 added, got {:?}", s1));
    }
    let s2 = import_into_db(&mut db, "auto", &mbox).map_err(|e| e.to_string())?;
    if s2.added != 0 || s2.deduped != 2 {
        return Err(format!("expected 2 deduped on re-import, got {:?}", s2));
    }
    Ok(())
}

fn t02_whatsapp_multiline_import() -> Result<(), String> {
    let td = TempDir::new("t02");
    let chat = td.path().join("chat.txt");
    fs::write(
        &chat,
        "[14/03/2026, 10:22:01] Deniz: Did you push the release?\nSecond line detail.\n[14/03/2026, 10:23:10] Berkan: Yes, all tests green.\n",
    )
    .map_err(|e| e.to_string())?;
    let mut db = LifeDb::default();
    let s = import_into_db(&mut db, "whatsapp", &chat).map_err(|e| e.to_string())?;
    if s.added != 2 || !db.events[0].body.contains("Second line detail") {
        return Err("whatsapp multiline parse failed".into());
    }
    Ok(())
}

fn t03_telegram_json_import() -> Result<(), String> {
    let td = TempDir::new("t03");
    let tg = td.path().join("result.json");
    fs::write(
        &tg,
        r#"{"name":"Security Team","messages":[{"id":1,"date":"2026-04-10T12:00:00","from":"Ece","text":["Check ",{"type":"link","text":"https://example.org"}]},{"id":2,"date":"2026-04-10T12:05:00","from":"Mert","text":"Patched in v2."}]}"#,
    )
    .map_err(|e| e.to_string())?;
    let mut db = LifeDb::default();
    let s = import_into_db(&mut db, "auto", &tg).map_err(|e| e.to_string())?;
    if s.added != 2 || !db.events[0].body.contains("https://example.org") {
        return Err("telegram import failed".into());
    }
    Ok(())
}

fn t04_apple_health_xml_import() -> Result<(), String> {
    let td = TempDir::new("t04");
    let xml = td.path().join("export.xml");
    fs::write(
        &xml,
        "<HealthData>\n<Record type=\"HKQuantityTypeIdentifierStepCount\" sourceName=\"Watch\" unit=\"count\" startDate=\"2026-05-01 08:00:00\" value=\"8420\"/>\n<Record type=\"HKQuantityTypeIdentifierRestingHeartRate\" sourceName=\"Watch\" unit=\"count/min\" startDate=\"2026-05-01 08:00:00\" value=\"54\"/>\n</HealthData>\n",
    )
    .map_err(|e| e.to_string())?;
    let mut db = LifeDb::default();
    let s = import_into_db(&mut db, "auto", &xml).map_err(|e| e.to_string())?;
    if s.added != 2 || db.events[0].title != "StepCount" {
        return Err("apple health import failed".into());
    }
    Ok(())
}

fn t05_finance_csv_subscription_hike() -> Result<(), String> {
    let td = TempDir::new("t05");
    let csv = td.path().join("card.csv");
    fs::write(
        &csv,
        "date,description,amount,currency\n2026-01-15,CLOUDSTREAM PRO #101,-14.99,USD\n2026-02-15,CLOUDSTREAM PRO #102,-14.99,USD\n2026-03-15,CLOUDSTREAM PRO #103,-19.99,USD\n2026-03-20,CORNER COFFEE,-4.50,USD\n",
    )
    .map_err(|e| e.to_string())?;
    let mut db = LifeDb::default();
    let s = import_into_db(&mut db, "finance", &csv).map_err(|e| e.to_string())?;
    if s.added != 4 || db.subscriptions.len() != 1 {
        return Err(format!(
            "expected 1 subscription, got {:?}",
            db.subscriptions
        ));
    }
    let sub = &db.subscriptions[0];
    if sub.cadence != "monthly" || sub.hike_pct < 30 {
        return Err(format!("expected monthly +33% hike, got {:?}", sub));
    }
    Ok(())
}

fn t06_browser_takeout_json_import() -> Result<(), String> {
    let td = TempDir::new("t06");
    let f = td.path().join("BrowserHistory.json");
    fs::write(
        &f,
        r#"{"Browser History":[{"title":"SQLite File Format","url":"https://www.sqlite.org/fileformat.html","time_usec":1767225600000000}]}"#,
    )
    .map_err(|e| e.to_string())?;
    let mut db = LifeDb::default();
    let s = import_into_db(&mut db, "auto", &f).map_err(|e| e.to_string())?;
    if s.added != 1 || db.events[0].source != "browser" {
        return Err("takeout browser history import failed".into());
    }
    Ok(())
}

fn build_mini_sqlite(table_name: &str, sql: &str, rows: &[(i64, Vec<SqlVal>)]) -> Vec<u8> {
    let page_size = 4096usize;
    let mut bytes = vec![0u8; page_size * 2];
    bytes[..16].copy_from_slice(b"SQLite format 3\0");
    bytes[16..18].copy_from_slice(&(page_size as u16).to_be_bytes());
    bytes[18] = 1;
    bytes[19] = 1;
    bytes[21] = 64;
    bytes[22] = 32;
    bytes[23] = 32;
    bytes[24..28].copy_from_slice(&1u32.to_be_bytes());
    bytes[28..32].copy_from_slice(&2u32.to_be_bytes());
    bytes[40..44].copy_from_slice(&1u32.to_be_bytes());
    bytes[44..48].copy_from_slice(&4u32.to_be_bytes());
    bytes[56..60].copy_from_slice(&1u32.to_be_bytes());

    let mrec = encode_record(&[
        SqlVal::Text("table".into()),
        SqlVal::Text(table_name.into()),
        SqlVal::Text(table_name.into()),
        SqlVal::Int(2),
        SqlVal::Text(sql.into()),
    ]);
    let mut mcell = Vec::new();
    push_small_varint(&mut mcell, mrec.len() as u64);
    push_small_varint(&mut mcell, 1);
    mcell.extend_from_slice(&mrec);
    let moff = page_size - mcell.len();
    bytes[moff..page_size].copy_from_slice(&mcell);
    bytes[100] = 0x0d;
    bytes[103..105].copy_from_slice(&1u16.to_be_bytes());
    bytes[105..107].copy_from_slice(&(moff as u16).to_be_bytes());
    bytes[108..110].copy_from_slice(&(moff as u16).to_be_bytes());

    // Page 2 data
    let p2 = page_size;
    bytes[p2] = 0x0d;
    bytes[p2 + 3..p2 + 5].copy_from_slice(&(rows.len() as u16).to_be_bytes());
    let mut cur = page_size;
    for (i, (rid, vals)) in rows.iter().enumerate() {
        let rec = encode_record(vals);
        let mut cell = Vec::new();
        push_small_varint(&mut cell, rec.len() as u64);
        push_small_varint(&mut cell, *rid as u64);
        cell.extend_from_slice(&rec);
        cur -= cell.len();
        bytes[p2 + cur..p2 + cur + cell.len()].copy_from_slice(&cell);
        bytes[p2 + 8 + i * 2..p2 + 10 + i * 2].copy_from_slice(&(cur as u16).to_be_bytes());
    }
    bytes[p2 + 5..p2 + 7].copy_from_slice(&(cur as u16).to_be_bytes());
    bytes
}

fn push_small_varint(out: &mut Vec<u8>, v: u64) {
    if v < 0x80 {
        out.push(v as u8);
    } else {
        out.push((((v >> 7) & 0x7f) as u8) | 0x80);
        out.push((v & 0x7f) as u8);
    }
}

fn t07_browser_chrome_sqlite_import() -> Result<(), String> {
    let td = TempDir::new("t07");
    let hist = td.path().join("History");
    let raw = build_mini_sqlite(
        "urls",
        "CREATE TABLE urls(id INTEGER PRIMARY KEY, url TEXT, title TEXT, visit_count INT, typed_count INT, last_visit_time INT)",
        &[(
            1,
            vec![
                SqlVal::Null,
                SqlVal::Text("https://rust-lang.org".into()),
                SqlVal::Text("Rust Programming Language".into()),
                SqlVal::Int(5),
                SqlVal::Int(1),
                SqlVal::Int(13380000000),
            ],
        )],
    );
    fs::write(&hist, raw).map_err(|e| e.to_string())?;
    let mut db = LifeDb::default();
    let s = import_into_db(&mut db, "browser", &hist).map_err(|e| e.to_string())?;
    if s.added != 1 || !db.events[0].body.contains("rust-lang.org") {
        return Err("chrome SQLite browser import failed".into());
    }
    Ok(())
}

fn t08_imessage_chatdb_sqlite_import() -> Result<(), String> {
    let td = TempDir::new("t08");
    let chatdb = td.path().join("chat.db");
    let raw = build_mini_sqlite(
        "message",
        "CREATE TABLE message(id INTEGER PRIMARY KEY, date TEXT, text TEXT)",
        &[(
            1,
            vec![
                SqlVal::Null,
                SqlVal::Text("2026-06-11".into()),
                SqlVal::Text("Meet at 7pm near Kizilay".into()),
            ],
        )],
    );
    fs::write(&chatdb, raw).map_err(|e| e.to_string())?;
    let mut db = LifeDb::default();
    let s = import_into_db(&mut db, "imessage", &chatdb).map_err(|e| e.to_string())?;
    if s.added != 1 || !db.events[0].body.contains("Kizilay") {
        return Err("imessage chat.db import failed".into());
    }
    Ok(())
}

fn t09_notes_markdown_and_ics() -> Result<(), String> {
    let td = TempDir::new("t09");
    fs::write(
        td.path().join("idea.md"),
        "---\ndate: 2026-07-01\n---\n# Architecture Note\nZero-dependency SQLite writer.\n",
    )
    .map_err(|e| e.to_string())?;
    fs::write(
        td.path().join("cal.ics"),
        "BEGIN:VCALENDAR\nBEGIN:VEVENT\nDTSTART:20260705T090000Z\nSUMMARY:Dentist Appointment\nDESCRIPTION:Annual checkup\nEND:VEVENT\nEND:VCALENDAR\n",
    )
    .map_err(|e| e.to_string())?;
    let mut db = LifeDb::default();
    let s = import_into_db(&mut db, "notes", td.path()).map_err(|e| e.to_string())?;
    if s.added != 2 {
        return Err(format!("expected 2 note/ics events, got {}", s.added));
    }
    Ok(())
}

fn t10_sqlite3_multipage_and_overflow_roundtrip() -> Result<(), String> {
    let td = TempDir::new("t10");
    let db_path = td.path().join("life.db");
    let mut db = LifeDb::default();
    for i in 1..=260i64 {
        let body = if i == 100 {
            "X".repeat(6200) // forces SQLite overflow page chain (> 4061 bytes)
        } else {
            format!("Event payload number {} with searchable keywords", i)
        };
        let mut ev = EventRow {
            id: i,
            source: "notes".into(),
            category: "note".into(),
            ts: format!("2026-01-{:02}", (i % 28) + 1),
            actor: "local".into(),
            title: format!("Title {}", i),
            body,
            amount_cents: i * 100,
            currency: "USD".into(),
            meta_json: "{}".into(),
            content_hash: String::new(),
        };
        ev.content_hash = compute_event_hash(&ev);
        db.events.push(ev);
    }
    db.save(&db_path).map_err(|e| e.to_string())?;
    let loaded = LifeDb::load(&db_path).map_err(|e| e.to_string())?;
    if loaded.events.len() != 260 {
        return Err(format!("expected 260 events, got {}", loaded.events.len()));
    }
    if loaded.events[99].body.len() != 6200 {
        return Err(format!(
            "overflow payload corrupted: len={}",
            loaded.events[99].body.len()
        ));
    }
    Ok(())
}

fn t11_sqlite3_cli_pragma_integrity_check() -> Result<(), String> {
    let td = TempDir::new("t11");
    let db_path = td.path().join("verify.db");
    let mut db = LifeDb::default();
    for i in 1..=350i64 {
        let body = if i == 42 || i == 300 {
            "OverflowBlock-".repeat(400) // 5600 bytes -> multi-page overflow chain
        } else {
            format!("Standard record #{} verified by PRAGMA integrity_check", i)
        };
        let mut ev = EventRow {
            id: i,
            source: "finance".into(),
            category: "expense".into(),
            ts: format!("2026-02-{:02}", (i % 28) + 1),
            actor: "ACME CORP".into(),
            title: format!("Row {}", i),
            body,
            amount_cents: -1299,
            currency: "USD".into(),
            meta_json: "{}".into(),
            content_hash: String::new(),
        };
        ev.content_hash = compute_event_hash(&ev);
        db.events.push(ev);
    }
    db.save(&db_path).map_err(|e| e.to_string())?;

    // If system sqlite3 CLI is installed, assert PRAGMA integrity_check == ok and exact COUNT(*)
    if let Ok(out) = Command::new("sqlite3")
        .arg(&db_path)
        .arg("PRAGMA integrity_check; SELECT COUNT(*), LENGTH(body) FROM events WHERE id = 42;")
        .output()
    {
        if !out.status.success() {
            return Err(format!(
                "sqlite3 exited with error: {}",
                String::from_utf8_lossy(&out.stderr)
            ));
        }
        let stdout = String::from_utf8_lossy(&out.stdout);
        let lines: Vec<&str> = stdout.lines().collect();
        if lines.first().copied() != Some("ok") {
            return Err(format!("PRAGMA integrity_check failed: {}", stdout));
        }
        if lines.get(1).copied() != Some("1|5600") {
            return Err(format!("overflow query mismatch: {}", stdout));
        }
    }
    Ok(())
}

fn t12_bm25_search_and_ranking() -> Result<(), String> {
    let mut db = LifeDb::default();
    for (id, title, body) in [
        (1, "Grocery list", "milk eggs bread"),
        (
            2,
            "Kubernetes admission webhook",
            "audit RBAC and webhook timeout",
        ),
        (3, "Webhook postmortem", "webhook retry storm fixed"),
    ] {
        db.events.push(EventRow {
            id,
            source: "notes".into(),
            category: "note".into(),
            ts: "2026-03-01".into(),
            actor: "me".into(),
            title: title.into(),
            body: body.into(),
            amount_cents: 0,
            currency: String::new(),
            meta_json: "{}".into(),
            content_hash: format!("h{}", id),
        });
    }
    let hits = bm25_search(&db, "kubernetes webhook", None, None, 5, false);
    if hits.is_empty() || hits[0].event.id != 2 {
        return Err("BM25 top hit should be event #2".into());
    }
    Ok(())
}

fn t13_pii_redactor() -> Result<(), String> {
    let sample = "Contact jane.doe@example.com or +1 (415) 555-0199, SSN 123-45-6789, IBAN DE89370400440532013000.";
    let red = redact_pii(sample);
    if red.contains("jane.doe@example.com")
        || red.contains("123-45-6789")
        || red.contains("DE89370400440532013000")
        || red.contains("555-0199")
    {
        return Err(format!("PII leaked after redaction: {}", red));
    }
    Ok(())
}

fn t14_sql_subset_evaluator() -> Result<(), String> {
    let mut db = LifeDb::default();
    for (id, src, amt) in [(1, "finance", 1000), (2, "finance", 2500), (3, "mbox", 0)] {
        db.events.push(EventRow {
            id,
            source: src.into(),
            category: "x".into(),
            ts: "2026-01-01".into(),
            actor: "a".into(),
            title: "t".into(),
            body: "b".into(),
            amount_cents: amt,
            currency: "USD".into(),
            meta_json: "{}".into(),
            content_hash: format!("c{}", id),
        });
    }
    let r = eval_sql(
        &db,
        "SELECT source, COUNT(*), SUM(amount_cents) FROM events GROUP BY source ORDER BY source ASC",
    )?;
    if r.rows.len() != 2 || r.rows[0][0] != "finance" || r.rows[0][2] != "3500" {
        return Err(format!("unexpected SQL result: {:?}", r.rows));
    }
    Ok(())
}

fn t15_almanac_html_generation() -> Result<(), String> {
    let db = LifeDb::default();
    let html = render_almanac_html(&db, true);
    if !html.contains("<!doctype html>") || !html.contains("LifeSQL Personal Almanac") {
        return Err("almanac HTML missing expected header".into());
    }
    Ok(())
}

fn t16_mcp_jsonrpc_roundtrip() -> Result<(), String> {
    let td = TempDir::new("t16");
    let db_path = td.path().join("life.db");
    let mut db = LifeDb::default();
    db.events.push(EventRow {
        id: 1,
        source: "mbox".into(),
        category: "email".into(),
        ts: "2026-05-05".into(),
        actor: "alice@secret.org".into(),
        title: "Passport renewal".into(),
        body: "Call +1 555-867-5309 for alice@secret.org".into(),
        amount_cents: 0,
        currency: String::new(),
        meta_json: "{}".into(),
        content_hash: "abc".into(),
    });
    db.save(&db_path).map_err(|e| e.to_string())?;

    let list = handle_mcp_request(
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
        &db_path,
        true,
    )
    .ok_or("missing tools/list")?;
    if !list.contains("lifesql_search") || !list.contains("lifesql_subscriptions") {
        return Err("tools/list incomplete".into());
    }
    let call = handle_mcp_request(
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"lifesql_search","arguments":{"query":"passport"}}}"#,
        &db_path,
        true,
    )
    .ok_or("missing tools/call")?;
    if !call.contains("REDACTED_EMAIL") || call.contains("alice@secret.org") {
        return Err(format!("MCP redaction failed: {}", call));
    }
    Ok(())
}

fn t17_ofx_bank_statement_and_subscription() -> Result<(), String> {
    let td = TempDir::new("t17");
    let ofx = td.path().join("bank.ofx");
    fs::write(
        &ofx,
        "OFXHEADER:100\n<OFX><BANKMSGSRSV1><STMTRS><CURDEF>USD<BANKTRANLIST>\n\
         <STMTTRN><TRNTYPE>DEBIT<DTPOSTED>20260110120000<TRNAMT>-12.00<FITID>1<NAME>DEVHOST CLOUD</STMTTRN>\n\
         <STMTTRN><TRNTYPE>DEBIT<DTPOSTED>20260210120000<TRNAMT>-12.00<FITID>2<NAME>DEVHOST CLOUD</STMTTRN>\n\
         <STMTTRN><TRNTYPE>DEBIT<DTPOSTED>20260310120000<TRNAMT>-16.00<FITID>3<NAME>DEVHOST CLOUD</STMTTRN>\n\
         </BANKTRANLIST></STMTRS></BANKMSGSRSV1></OFX>\n",
    )
    .map_err(|e| e.to_string())?;
    let mut db = LifeDb::default();
    let s = import_into_db(&mut db, "auto", &ofx).map_err(|e| e.to_string())?;
    if s.source != "ofx"
        || s.added != 3
        || db.subscriptions.len() != 1
        || db.subscriptions[0].hike_pct < 30
    {
        return Err(format!(
            "OFX import/subscription hike failed: {:?} {:?}",
            s, db.subscriptions
        ));
    }
    Ok(())
}

fn t18_ofx_dedup_and_sqlite_integrity() -> Result<(), String> {
    let td = TempDir::new("t18");
    let qfx = td.path().join("stmt.qfx");
    let db_path = td.path().join("ofx.db");
    fs::write(
        &qfx,
        "<OFX><CURDEF>EUR<STMTTRN><TRNTYPE>DEBIT<DTPOSTED>20260401<TRNAMT>-9.99<NAME>MUSIC STREAM<MEMO>Monthly plan</STMTTRN></OFX>\n",
    )
    .map_err(|e| e.to_string())?;
    let mut db = LifeDb::default();
    let s1 = import_into_db(&mut db, "auto", &qfx).map_err(|e| e.to_string())?;
    let s2 = import_into_db(&mut db, "ofx", &qfx).map_err(|e| e.to_string())?;
    if s1.added != 1 || s2.deduped != 1 {
        return Err("OFX dedup failed".into());
    }
    db.save(&db_path).map_err(|e| e.to_string())?;
    let loaded = LifeDb::load(&db_path).map_err(|e| e.to_string())?;
    if loaded.events.len() != 1 || loaded.events[0].currency != "EUR" {
        return Err("OFX SQLite roundtrip failed".into());
    }
    Ok(())
}

fn t19_inverted_search_index_sqlite_integrity() -> Result<(), String> {
    let td = TempDir::new("t19");
    let db_path = td.path().join("indexed.db");
    let mut db = LifeDb::default();
    for i in 1..=25 {
        db.events.push(EventRow {
            id: i,
            source: "notes".into(),
            category: "doc".into(),
            ts: "2026-12-27".into(),
            actor: "self".into(),
            title: format!("Kernel note {}", i),
            body: if i == 17 {
                "io_uring submission queue overflow audit".into()
            } else {
                format!("routine daily architecture journal entry {}", i)
            },
            amount_cents: 0,
            currency: String::new(),
            meta_json: "{}".into(),
            content_hash: format!("h{}", i),
        });
    }
    db.save(&db_path).map_err(|e| e.to_string())?;

    if let Ok(out) = Command::new("sqlite3")
        .arg(&db_path)
        .arg("PRAGMA integrity_check; SELECT COUNT(*) FROM search_index;")
        .output()
    {
        if out.status.success() {
            let txt = String::from_utf8_lossy(&out.stdout);
            let mut lines = txt.lines();
            let integ = lines.next().unwrap_or("");
            let cnt: usize = lines.next().unwrap_or("0").trim().parse().unwrap_or(0);
            if integ.trim() != "ok" || cnt < 10 {
                return Err(format!("sqlite3 check failed: integ={} cnt={}", integ, cnt));
            }
        }
    }
    let loaded = LifeDb::load(&db_path).map_err(|e| e.to_string())?;
    if loaded.search_index.is_empty() || loaded.doc_lengths.len() != 25 {
        return Err("failed to reload search_index from SQLite3 B-tree".into());
    }
    Ok(())
}

fn t20_indexed_vs_scan_bm25_parity() -> Result<(), String> {
    let td = TempDir::new("t20");
    let db_path = td.path().join("parity.db");
    let mut raw_db = LifeDb::default();
    let samples = [
        (
            "Netflix billing",
            "Monthly streaming invoice raised to 22.99",
        ),
        (
            "Rust audit",
            "Zero-dependency SQLite3 B-tree inverted posting list",
        ),
        ("Dentist appointment", "Annual checkup scheduled for Friday"),
        (
            "Rust search",
            "Inverted posting index speeds up BM25 search",
        ),
    ];
    for (i, (title, body)) in samples.iter().enumerate() {
        raw_db.events.push(EventRow {
            id: (i + 1) as i64,
            source: "notes".into(),
            category: "note".into(),
            ts: "2026-12-27".into(),
            actor: "me".into(),
            title: (*title).into(),
            body: (*body).into(),
            amount_cents: 0,
            currency: String::new(),
            meta_json: "{}".into(),
            content_hash: format!("p{}", i),
        });
    }
    let scan_hits = bm25_search(&raw_db, "rust inverted posting", None, None, 10, false);
    raw_db.save(&db_path).map_err(|e| e.to_string())?;
    let idx_db = LifeDb::load(&db_path).map_err(|e| e.to_string())?;
    let idx_hits = bm25_search(&idx_db, "rust inverted posting", None, None, 10, false);
    if scan_hits.len() != idx_hits.len() || scan_hits.len() != 2 {
        return Err(format!(
            "parity hit count mismatch: scan={} idx={}",
            scan_hits.len(),
            idx_hits.len()
        ));
    }
    for (a, b) in scan_hits.iter().zip(idx_hits.iter()) {
        if a.event.id != b.event.id || (a.score - b.score).abs() > 1e-9 {
            return Err(format!(
                "BM25 parity mismatch: scan=({}, {}) idx=({}, {})",
                a.event.id, a.score, b.event.id, b.score
            ));
        }
    }
    Ok(())
}

fn t21_rebuild_index_roundtrip() -> Result<(), String> {
    let mut db = LifeDb::default();
    db.events.push(EventRow {
        id: 1,
        source: "mbox".into(),
        category: "email".into(),
        ts: "2026-12-27".into(),
        actor: "ops@example.com".into(),
        title: "Kubernetes cluster upgrade".into(),
        body: "Control plane upgraded cleanly".into(),
        amount_cents: 0,
        currency: String::new(),
        meta_json: "{}".into(),
        content_hash: "r1".into(),
    });
    db.rebuild_index();
    if !db.search_index.contains_key("kubernetes") || db.doc_lengths != vec![11] {
        return Err(format!(
            "rebuild_index failed: terms={} lens={:?}",
            db.search_index.len(),
            db.doc_lengths
        ));
    }
    Ok(())
}

pub fn run_bench() -> Result<(), String> {
    let td = TempDir::new("bench");
    let db_path = td.path().join("bench.db");
    let count = 5_000usize;
    let mut db = LifeDb::default();

    let t0 = Instant::now();
    for i in 1..=count {
        let mut ev = EventRow {
            id: i as i64,
            source: if i % 3 == 0 { "finance" } else if i % 2 == 0 { "mbox" } else { "notes" }.into(),
            category: "record".into(),
            ts: format!("2026-{:02}-{:02}", (i % 12) + 1, (i % 28) + 1),
            actor: format!("actor-{}", i % 40),
            title: format!("Record #{} benchmark entry", i),
            body: format!(
                "Local-first SQLite warehouse record {} mentioning kubernetes rust security finance",
                i
            ),
            amount_cents: ((i % 97) as i64) * 100,
            currency: "USD".into(),
            meta_json: "{}".into(),
            content_hash: String::new(),
        };
        ev.content_hash = compute_event_hash(&ev);
        db.events.push(ev);
    }
    let build_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let t1 = Instant::now();
    db.save(&db_path).map_err(|e| e.to_string())?;
    let write_ms = t1.elapsed().as_secs_f64() * 1000.0;

    let t2 = Instant::now();
    let loaded = LifeDb::load(&db_path).map_err(|e| e.to_string())?;
    let read_ms = t2.elapsed().as_secs_f64() * 1000.0;

    let t3 = Instant::now();
    let hits = bm25_search(&loaded, "kubernetes security", None, None, 10, true);
    let search_ms = t3.elapsed().as_secs_f64() * 1000.0;

    let t4 = Instant::now();
    let _agg = eval_sql(
        &loaded,
        "SELECT source, COUNT(*), SUM(amount_cents) FROM events GROUP BY source",
    )?;
    let sql_ms = t4.elapsed().as_secs_f64() * 1000.0;

    let size_kb = fs::metadata(&db_path).map(|m| m.len() / 1024).unwrap_or(0);
    println!(
        "lifesql benchmark ({} events, {} KB SQLite3 DB):",
        count, size_kb
    );
    println!(
        "  hash+index : {:.2} ms ({:.0} events/sec)",
        build_ms,
        (count as f64) / (build_ms / 1000.0)
    );
    println!(
        "  sqlite write: {:.2} ms ({:.0} rows/sec)",
        write_ms,
        (count as f64) / (write_ms / 1000.0)
    );
    println!(
        "  sqlite read : {:.2} ms ({:.0} rows/sec)",
        read_ms,
        (loaded.events.len() as f64) / (read_ms / 1000.0)
    );
    println!(
        "  bm25 search : {:.2} ms ({} top hits)",
        search_ms,
        hits.len()
    );
    println!("  sql group-by: {:.2} ms", sql_ms);
    Ok(())
}
