# Changelog

## v1.0.0 — 2026-12-27

- Initial zero-dependency Rust release (`0` crates, `653 KB` stripped binary).
- Clean-room 4096-byte page SQLite3 B-tree writer & reader (`0x0d` leaf, `0x05` interior, overflow chains) verified with `sqlite3 PRAGMA integrity_check == ok`.
- 8 offline streaming importers (`mbox`, `whatsapp`, `telegram`, `apple-health`, `finance`, `browser`, `imessage`, `notes`/`.ics`) with SHA-256 content-hash deduplication.
- Recurring subscription & silent price-hike detector (`lifesql subscriptions`).
- Pure-Rust BM25 full-text search with deterministic PII redaction (`--redact-pii`), built-in SQL query engine (`lifesql sql`), offline HTML Life Almanac (`lifesql almanac`), and stdio JSON-RPC 2.0 MCP server (`lifesql mcp`).
- 16 built-in end-to-end self-tests (`selftest`) and 5,000-event benchmark (`bench`).
