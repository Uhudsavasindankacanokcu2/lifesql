<p align="center">
  <img src="./assets/banner.svg" alt="lifesql — Local-First Personal Data Warehouse and Life Almanac" width="100%" />
</p>

<p align="center">
  <a href="https://github.com/Uhudsavasindankacanokcu2/lifesql/actions/workflows/ci.yml"><img src="https://github.com/Uhudsavasindankacanokcu2/lifesql/actions/workflows/ci.yml/badge.svg" alt="CI" /></a>
  <a href="https://github.com/Uhudsavasindankacanokcu2/lifesql/releases"><img src="https://img.shields.io/github/v/release/Uhudsavasindankacanokcu2/lifesql" alt="Release" /></a>
  <a href="https://github.com/Uhudsavasindankacanokcu2/lifesql/blob/main/LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue.svg" alt="MIT License" /></a>
  <a href="https://github.com/sponsors/Uhudsavasindankacanokcu2"><img src="https://img.shields.io/badge/sponsor-GitHub%20Sponsors-ea4aaa.svg" alt="Sponsor" /></a>
</p>

`lifesql` is a standalone Rust binary (~653 KB, 0 external crates, 0 `libsqlite3` linkage) that imports personal data exports into a standard **SQLite3 database (`life.db`)**.

Emails sit in `.mbox` archives, chats in WhatsApp `.txt` or Telegram `result.json`, health data in Apple Health `export.xml`, spending in bank CSV or OFX/QFX statements, browsing history in Chrome/Firefox/Safari SQLite files, and notes in Markdown & `.ics` calendars. `lifesql` ingests all 9 sources locally, deduplicates via SHA-256, writes a spec-compliant SQLite3 B-tree verified by `sqlite3 PRAGMA integrity_check`, flags recurring subscription price hikes, builds an offline HTML Life Almanac, and runs a PII-redacted stdio MCP server.

## Why `lifesql`?

- **Clean-room SQLite3 B-tree writer & reader (`src/sqlite3.rs`):** Produces genuine `SQLite format 3` 4096-byte page databases (`0x0d` leaves, `0x05` interior pages, and overflow page chains) that open cleanly in `sqlite3`, Datasette, DuckDB, Python, and DB Browser with zero C dependencies.
- **9 offline importers + `auto` detection:** `mbox`, `whatsapp`, `telegram`, `apple-health`, `finance` CSV, `ofx` (OFX/QFX SGML & XML), `browser` (Chrome `History`, Firefox `places.sqlite`, Safari `History.db`, Google Takeout JSON), `imessage` (`chat.db`), and `notes` (Markdown + `.ics`).
- **Recurring subscription & silent price-hike radar:** Automatically groups normalized bank statement merchants, infers weekly/monthly/yearly cadence, calculates annual burn, and flags quiet price increases (`+33% PRICE HIKE`).
- **Persistent SQLite3 inverted full-text index (`search_index`):** Writes a native 4096-byte page SQLite3 B-tree posting table inside `life.db` (verified by `sqlite3 PRAGMA integrity_check`) so `lifesql search` evaluates BM25 via `O(|Q|)` posting lookups instead of re-tokenizing every row.
- **BM25 search + deterministic PII redaction (`--redact-pii`):** Masks emails, phone numbers, Luhn-valid credit cards, IBANs, and SSNs before results reach an LLM or MCP client (enabled by default in `lifesql mcp`).
- **Built-in SQL engine & offline HTML Life Almanac:** Run `SELECT ... WHERE ... GROUP BY ... ORDER BY ... LIMIT` directly from the CLI, or export a zero-CDN dark-mode `almanac.html`.

## Quick Start

```bash
# 1. Ingest personal exports into a standard SQLite3 database (idempotent SHA-256 dedup)
lifesql import auto ./exports/bank-2026.csv --db life.db
lifesql import mbox ./exports/mail.mbox --db life.db
lifesql import whatsapp ./exports/chat.txt --db life.db
lifesql import notes ./notes/ --db life.db

# 2. Check recurring subscriptions and silent price hikes
lifesql subscriptions --db life.db

# 3. Search across your entire archive with PII masking
lifesql search "flight confirmation" --db life.db --redact-pii

# 4. Run SQL analytics (or open life.db directly in sqlite3 / DuckDB / Datasette)
lifesql sql "SELECT source, COUNT(*), SUM(amount_cents) FROM events GROUP BY source" --db life.db

# 5. Generate a self-contained offline HTML Life Almanac
lifesql almanac --db life.db -o almanac.html --redact-pii
```

## Benchmarks

Measured on Apple M2 via `lifesql bench` (5,000 events compiled into a 1,200 KB standard SQLite3 database):

| Operation | Measured Latency | Throughput |
| :--- | ---: | ---: |
| SHA-256 hash & normalize (5,000 events) | **10.86 ms** | `460,227 events/sec` |
| Pure-Rust SQLite3 B-tree write | **18.43 ms** | `271,289 rows/sec` |
| Pure-Rust SQLite3 B-tree read | **4.14 ms** | `1,206,989 rows/sec` |
| BM25 full-text search + PII redaction | **26.58 ms** | Top-10 ranked hits |
| Built-in SQL `GROUP BY` aggregation | **3.27 ms** | 5,000 rows aggregated |

## Installation

### Prebuilt Binaries

Download the latest archive for macOS (`arm64`, `amd64`) or Linux (`amd64`, `arm64`) from [GitHub Releases](https://github.com/Uhudsavasindankacanokcu2/lifesql/releases) and verify against `SHA256SUMS`.

### Homebrew

```bash
brew install Uhudsavasindankacanokcu2/tap/lifesql
```

### Build from Source

```bash
git clone https://github.com/Uhudsavasindankacanokcu2/lifesql.git
cd lifesql
make install
```

### Agent Plugin & MCP Server

`lifesql` includes `plugin.json`, `mcp_config.json`, `.claude-plugin/plugin.json`, `.cursor-plugin/plugin.json`, `rules/AGENTS.md`, and two skills (`skills/lifesql/SKILL.md`, `skills/lifesql-almanac/SKILL.md`).

Start the PII-redacted stdio MCP server manually:

```bash
lifesql mcp --db ./life.db
```

## CLI Reference

| Command | Description |
| :--- | :--- |
| `lifesql import <SOURCE\|auto> <PATH>` | Ingest `mbox`, `whatsapp`, `telegram`, `apple-health`, `finance`, `ofx`, `browser`, `imessage`, or `notes` |
| `lifesql search <QUERY> [--source S] [--category C] [--limit N] [--redact-pii]` | BM25 full-text search across events |
| `lifesql sql <SELECT_QUERY>` | Run `SELECT` / `WHERE` / `GROUP BY` / `ORDER BY` / `LIMIT` over `events`, `subscriptions`, `imports` |
| `lifesql subscriptions` | List recurring subscriptions, annual burn, and price hikes |
| `lifesql stats` | Show event counts by source, indexed terms, and import totals |
| `lifesql index [--rebuild] [--stats]` | Inspect or rebuild the persisted SQLite3 inverted full-text `search_index` table |
| `lifesql export [--format jsonl\|csv] [-o FILE] [--redact-pii]` | Export normalized events as JSONL or CSV |
| `lifesql almanac [-o FILE.html] [--redact-pii]` | Render offline dark-mode HTML Life Almanac |
| `lifesql mcp [--no-redact]` | Run stdio JSON-RPC 2.0 MCP server (PII redaction ON by default) |
| `lifesql selftest` | Run 21 built-in tests (including `sqlite3 PRAGMA integrity_check`) |
| `lifesql bench` | Run 5,000-event SQLite3 B-tree write/read/BM25/SQL benchmark |

Global flags: `--db <path>`, `--json`, `-h` / `--help`, `-V` / `--version`.

## Verification

```bash
cargo clippy --all-targets -- -D warnings
cargo test
lifesql selftest
```

## License

MIT — see [LICENSE](./LICENSE).
