use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process;

use lifesql::importers::import_into_db;
use lifesql::json::escape_json;
use lifesql::mcp::serve_stdio;
use lifesql::redact::redact_pii;
use lifesql::search::bm25_search;
use lifesql::selftest::{run_bench, run_selftest};
use lifesql::sql::eval_sql;
use lifesql::sqlite3::LifeDb;
use lifesql::timeline::render_almanac_html;

const VERSION: &str = "1.2.0";

fn print_help() {
    println!(
        "lifesql {VERSION} — Local-first personal data warehouse & Life Almanac (pure Rust SQLite3)

USAGE:
  lifesql [GLOBAL FLAGS] <COMMAND> [ARGS]

GLOBAL FLAGS:
  --db <path>           SQLite3 database path (default: ./life.db)
  --json                Machine-readable JSON output
  -h, --help            Print help
  -V, --version         Print version

COMMANDS:
  import <SOURCE|auto> <PATH> [--db <DB>]
                        Ingest mbox, whatsapp, telegram, apple-health, finance, ofx, browser, imessage, or notes
  search <QUERY> [--db <DB>] [--source S] [--category C] [--limit N] [--redact-pii]
                        Rank personal events with pure-Rust BM25 full-text search
  sql <SELECT_QUERY> [--db <DB>]
                        Run SQL SELECT / WHERE / GROUP BY / ORDER BY / LIMIT queries over life.db
  subscriptions [--db <DB>]
                        List recurring subscriptions, annual burn, and detected silent price hikes
  stats [--db <DB>]     Show event counts by source, indexed terms, subscriptions, and import history
  index [--rebuild] [--stats] [--db <DB>]
                        Inspect or rebuild the persisted SQLite3 inverted full-text search_index table
  export [--format jsonl|csv] [-o <FILE>] [--redact-pii] [--db <DB>]
                        Export normalized events as JSONL or CSV
  almanac [--db <DB>] [-o <FILE.html>] [--redact-pii]
                        Generate an offline self-contained dark-mode HTML Life Almanac
  mcp [--db <DB>] [--no-redact]
                        Run stdio JSON-RPC 2.0 MCP server (PII redaction ON by default)
  selftest              Run 21 built-in end-to-end tests (incl. sqlite3 PRAGMA integrity_check)
  bench                 Run 5,000-event SQLite3 B-tree write/read/BM25/SQL benchmark"
    );
}

fn main() {
    let raw: Vec<String> = env::args().skip(1).collect();
    if raw.is_empty() {
        print_help();
        return;
    }

    let mut db_path = PathBuf::from("life.db");
    let mut json_out = false;
    let mut rest = Vec::new();
    let mut i = 0;
    while i < raw.len() {
        match raw[i].as_str() {
            "-h" | "--help" if rest.is_empty() => {
                print_help();
                return;
            }
            "-V" | "--version" if rest.is_empty() => {
                println!("lifesql {}", VERSION);
                return;
            }
            "--db" if i + 1 < raw.len() => {
                db_path = PathBuf::from(&raw[i + 1]);
                i += 2;
            }
            "--json" => {
                json_out = true;
                i += 1;
            }
            _ => {
                rest.push(raw[i].clone());
                i += 1;
            }
        }
    }

    if rest.is_empty() {
        print_help();
        return;
    }
    let cmd = rest[0].as_str();
    let args = &rest[1..];
    if args.iter().any(|a| a == "-h" || a == "--help") {
        print_help();
        return;
    }

    let code = match cmd {
        "import" => cmd_import(&db_path, json_out, args),
        "search" => cmd_search(&db_path, json_out, args),
        "sql" => cmd_sql(&db_path, json_out, args),
        "subscriptions" => cmd_subscriptions(&db_path, json_out),
        "stats" => cmd_stats(&db_path, json_out),
        "index" => cmd_index(&db_path, json_out, args),
        "export" => cmd_export(&db_path, args),
        "almanac" => cmd_almanac(&db_path, args),
        "mcp" => {
            let redact = !args.iter().any(|a| a == "--no-redact");
            match serve_stdio(&db_path, redact) {
                Ok(()) => 0,
                Err(e) => {
                    eprintln!("mcp error: {}", e);
                    1
                }
            }
        }
        "selftest" => {
            println!("Running lifesql {} self-tests...", VERSION);
            match run_selftest() {
                Ok(n) => {
                    println!("All {}/{} self-tests passed.", n, n);
                    0
                }
                Err(e) => {
                    eprintln!("{}", e);
                    1
                }
            }
        }
        "bench" => match run_bench() {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("bench error: {}", e);
                1
            }
        },
        other => {
            eprintln!("unknown command: {} (run `lifesql --help`)", other);
            2
        }
    };
    process::exit(code);
}

fn load_db(path: &Path) -> LifeDb {
    match LifeDb::load(path) {
        Ok(db) => db,
        Err(e) => {
            eprintln!("failed to load {}: {}", path.display(), e);
            process::exit(1);
        }
    }
}

fn cmd_import(db_path: &Path, json_out: bool, args: &[String]) -> i32 {
    if args.len() < 2 {
        eprintln!("usage: lifesql import <source|auto> <path> [--db life.db]");
        return 2;
    }
    let source = &args[0];
    let target = Path::new(&args[1]);
    let mut db = load_db(db_path);
    match import_into_db(&mut db, source, target) {
        Ok(summary) => {
            if let Err(e) = db.save(db_path) {
                eprintln!("save error: {}", e);
                return 1;
            }
            if json_out {
                println!(
                    "{{\"source\":{},\"added\":{},\"deduped\":{},\"total_events\":{},\"subscriptions\":{},\"db\":{}}}",
                    escape_json(&summary.source),
                    summary.added,
                    summary.deduped,
                    db.events.len(),
                    summary.subscriptions_found,
                    escape_json(&db_path.display().to_string())
                );
            } else {
                println!(
                    "Imported {} ({} added, {} deduped) -> {} ({} total events, {} recurring subscriptions)",
                    summary.source,
                    summary.added,
                    summary.deduped,
                    db_path.display(),
                    db.events.len(),
                    summary.subscriptions_found
                );
            }
            0
        }
        Err(e) => {
            eprintln!("import error: {}", e);
            1
        }
    }
}

fn cmd_search(db_path: &Path, json_out: bool, args: &[String]) -> i32 {
    let mut query_parts = Vec::new();
    let mut source: Option<String> = None;
    let mut category: Option<String> = None;
    let mut limit = 15usize;
    let mut redact = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--source" if i + 1 < args.len() => {
                source = Some(args[i + 1].clone());
                i += 2;
            }
            "--category" if i + 1 < args.len() => {
                category = Some(args[i + 1].clone());
                i += 2;
            }
            "--limit" | "-n" if i + 1 < args.len() => {
                limit = args[i + 1].parse().unwrap_or(15);
                i += 2;
            }
            "--redact-pii" => {
                redact = true;
                i += 1;
            }
            other => {
                query_parts.push(other.to_string());
                i += 1;
            }
        }
    }
    let query = query_parts.join(" ");
    if query.is_empty() {
        eprintln!("usage: lifesql search <query> [--db life.db] [--redact-pii]");
        return 2;
    }
    let db = load_db(db_path);
    let hits = bm25_search(
        &db,
        &query,
        source.as_deref(),
        category.as_deref(),
        limit,
        redact,
    );
    if json_out {
        let items: Vec<String> = hits
            .iter()
            .map(|h| {
                format!(
                    "{{\"score\":{:.4},\"id\":{},\"source\":{},\"ts\":{},\"actor\":{},\"title\":{},\"body\":{}}}",
                    h.score,
                    h.event.id,
                    escape_json(&h.event.source),
                    escape_json(&h.event.ts),
                    escape_json(&h.event.actor),
                    escape_json(&h.event.title),
                    escape_json(&h.event.body)
                )
            })
            .collect();
        println!("[{}]", items.join(","));
    } else if hits.is_empty() {
        println!("No matching events for \"{}\".", query);
    } else {
        for h in hits {
            let preview: String = h.event.body.replace('\n', " ").chars().take(120).collect();
            println!(
                "[{:.2}] #{} ({}) {} | {} — {}",
                h.score, h.event.id, h.event.source, h.event.ts, h.event.title, preview
            );
        }
    }
    0
}

fn cmd_sql(db_path: &Path, json_out: bool, args: &[String]) -> i32 {
    let query = args.join(" ");
    if query.trim().is_empty() {
        eprintln!("usage: lifesql sql \"SELECT ... FROM events ...\" [--db life.db]");
        return 2;
    }
    let db = load_db(db_path);
    match eval_sql(&db, &query) {
        Ok(res) => {
            if json_out {
                println!("{}", res.to_json());
            } else {
                println!("{}", res.format_table());
            }
            0
        }
        Err(e) => {
            eprintln!("sql error: {}", e);
            1
        }
    }
}

fn cmd_subscriptions(db_path: &Path, json_out: bool) -> i32 {
    let db = load_db(db_path);
    if json_out {
        let items: Vec<String> = db
            .subscriptions
            .iter()
            .map(|s| {
                format!(
                    "{{\"merchant\":{},\"cadence\":{},\"occurrences\":{},\"latest_cents\":{},\"previous_cents\":{},\"hike_pct\":{},\"annual_cents\":{},\"last_seen\":{}}}",
                    escape_json(&s.merchant),
                    escape_json(&s.cadence),
                    s.occurrences,
                    s.latest_cents,
                    s.previous_cents,
                    s.hike_pct,
                    s.annual_cents,
                    escape_json(&s.last_seen)
                )
            })
            .collect();
        println!("[{}]", items.join(","));
        return 0;
    }
    if db.subscriptions.is_empty() {
        println!("No recurring subscriptions detected yet.");
        return 0;
    }
    let total_annual: i64 = db.subscriptions.iter().map(|s| s.annual_cents).sum();
    for s in &db.subscriptions {
        let hike = if s.hike_pct > 0 {
            format!("  [+{}% PRICE HIKE]", s.hike_pct)
        } else {
            String::new()
        };
        println!(
            "  {:<24} {:<8} {:>2}x  ${:>7.2}  (${:>8.2}/yr){}",
            s.merchant,
            s.cadence,
            s.occurrences,
            (s.latest_cents as f64) / 100.0,
            (s.annual_cents as f64) / 100.0,
            hike
        );
    }
    println!(
        "Total estimated annual burn: ${:.2}",
        (total_annual as f64) / 100.0
    );
    0
}

fn cmd_stats(db_path: &Path, json_out: bool) -> i32 {
    let db = load_db(db_path);
    let mut by_src: BTreeMap<String, usize> = BTreeMap::new();
    for e in &db.events {
        *by_src.entry(e.source.clone()).or_insert(0) += 1;
    }
    if json_out {
        let srcs: Vec<String> = by_src
            .iter()
            .map(|(k, v)| format!("{}:{}", escape_json(k), v))
            .collect();
        println!(
            "{{\"events\":{},\"indexed_terms\":{},\"subscriptions\":{},\"imports\":{},\"by_source\":{{{}}}}}",
            db.events.len(),
            db.search_index.len(),
            db.subscriptions.len(),
            db.imports.len(),
            srcs.join(",")
        );
    } else {
        println!(
            "Database: {} | events: {} | indexed_terms: {} | subscriptions: {} | imports: {}",
            db_path.display(),
            db.events.len(),
            db.search_index.len(),
            db.subscriptions.len(),
            db.imports.len()
        );
        for (k, v) in by_src {
            println!("  {:<16} {}", k, v);
        }
    }
    0
}

fn cmd_index(db_path: &Path, json_out: bool, args: &[String]) -> i32 {
    let rebuild = args.iter().any(|a| a == "--rebuild");
    let mut db = load_db(db_path);
    if rebuild {
        db.rebuild_index();
        if let Err(e) = db.save(db_path) {
            eprintln!("failed to save {}: {}", db_path.display(), e);
            return 1;
        }
    }
    let postings_total: usize = db.search_index.values().map(|v| v.len()).sum();
    if json_out {
        println!(
            "{{\"db\":{},\"events\":{},\"indexed_terms\":{},\"postings\":{},\"rebuilt\":{}}}",
            escape_json(&db_path.display().to_string()),
            db.events.len(),
            db.search_index.len(),
            postings_total,
            rebuild
        );
    } else {
        println!(
            "lifesql index :: {} | events={} | terms={} | postings={} | rebuilt={}",
            db_path.display(),
            db.events.len(),
            db.search_index.len(),
            postings_total,
            rebuild
        );
    }
    0
}

fn cmd_export(db_path: &Path, args: &[String]) -> i32 {
    let mut format = String::from("jsonl");
    let mut out_path: Option<PathBuf> = None;
    let mut redact = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--format" | "-f" if i + 1 < args.len() => {
                format = args[i + 1].to_lowercase();
                i += 2;
            }
            "-o" | "--out" if i + 1 < args.len() => {
                out_path = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--redact-pii" => {
                redact = true;
                i += 1;
            }
            _ => i += 1,
        }
    }
    let db = load_db(db_path);
    let mut out = String::new();
    if format == "csv" {
        out.push_str("id,source,category,ts,actor,title,body,amount_cents,currency\n");
        for e in &db.events {
            let actor = if redact {
                redact_pii(&e.actor)
            } else {
                e.actor.clone()
            };
            let title = if redact {
                redact_pii(&e.title)
            } else {
                e.title.clone()
            };
            let body = if redact {
                redact_pii(&e.body)
            } else {
                e.body.clone()
            };
            out.push_str(&format!(
                "{},{},{},{},{},{},{},{},{}\n",
                e.id,
                csv_esc(&e.source),
                csv_esc(&e.category),
                csv_esc(&e.ts),
                csv_esc(&actor),
                csv_esc(&title),
                csv_esc(&body),
                e.amount_cents,
                csv_esc(&e.currency)
            ));
        }
    } else {
        for e in &db.events {
            let actor = if redact {
                redact_pii(&e.actor)
            } else {
                e.actor.clone()
            };
            let title = if redact {
                redact_pii(&e.title)
            } else {
                e.title.clone()
            };
            let body = if redact {
                redact_pii(&e.body)
            } else {
                e.body.clone()
            };
            out.push_str(&format!(
                "{{\"id\":{},\"source\":{},\"category\":{},\"ts\":{},\"actor\":{},\"title\":{},\"body\":{},\"amount_cents\":{},\"currency\":{}}}\n",
                e.id,
                escape_json(&e.source),
                escape_json(&e.category),
                escape_json(&e.ts),
                escape_json(&actor),
                escape_json(&title),
                escape_json(&body),
                e.amount_cents,
                escape_json(&e.currency)
            ));
        }
    }
    if let Some(p) = out_path {
        if let Err(e) = fs::write(&p, out) {
            eprintln!("export error: {}", e);
            return 1;
        }
        println!("Exported {} events to {}", db.events.len(), p.display());
    } else {
        print!("{}", out);
    }
    0
}

fn csv_esc(s: &str) -> String {
    let clean = s.replace(['\n', '\r'], " ");
    if clean.contains(',') || clean.contains('"') {
        format!("\"{}\"", clean.replace('"', "\"\""))
    } else {
        clean
    }
}

fn cmd_almanac(db_path: &Path, args: &[String]) -> i32 {
    let mut out_path = PathBuf::from("almanac.html");
    let mut redact = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-o" | "--out" if i + 1 < args.len() => {
                out_path = PathBuf::from(&args[i + 1]);
                i += 2;
            }
            "--redact-pii" => {
                redact = true;
                i += 1;
            }
            _ => i += 1,
        }
    }
    let db = load_db(db_path);
    let html = render_almanac_html(&db, redact);
    if let Err(e) = fs::write(&out_path, html) {
        eprintln!("failed to write {}: {}", out_path.display(), e);
        return 1;
    }
    println!(
        "Generated offline Life Almanac at {} ({} events)",
        out_path.display(),
        db.events.len()
    );
    0
}
