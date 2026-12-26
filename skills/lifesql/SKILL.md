---
name: lifesql
description: Ingest local personal exports (mbox, WhatsApp, Telegram, Apple Health, bank CSV, Chrome/Firefox/Safari history, iMessage chat.db, Markdown/ICS) into a standard SQLite3 database with BM25 search, SQL queries, subscription hike detection, and PII-redacted MCP.
---

# lifesql

Use `lifesql` to build and query an offline personal data warehouse in a standard SQLite3 file (`life.db`).

## Workflow

1. **Import personal exports (idempotent SHA-256 dedup):**
   ```bash
   lifesql import auto ./exports/statement.csv --db life.db
   lifesql import mbox ./exports/mail.mbox --db life.db
   lifesql import whatsapp ./exports/chat.txt --db life.db
   ```
2. **Search safely with PII redaction:**
   ```bash
   lifesql search "flight receipt" --db life.db --redact-pii
   ```
3. **Run SQL analytics or inspect with standard `sqlite3`:**
   ```bash
   lifesql sql "SELECT source, COUNT(*) FROM events GROUP BY source" --db life.db
   ```
4. **Spot recurring subscriptions and silent price hikes:**
   ```bash
   lifesql subscriptions --db life.db
   ```
