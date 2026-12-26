# lifesql local-first personal warehouse workflow

When querying or organizing personal exports (email, chat, bank statements, browser history, health records, or Markdown notes):

1. **Ingest locally into standard SQLite3:** run `lifesql import auto <path> --db life.db` to deduplicate via SHA-256 and normalize into `events`, `subscriptions`, and `imports`.
2. **Search with PII protection:** always pass `--redact-pii` (enabled by default in `lifesql mcp`) when feeding search results into an LLM context so emails, phone numbers, SSNs, IBANs, and card numbers are masked deterministically.
3. **Audit recurring spend:** run `lifesql subscriptions --db life.db` to flag monthly/yearly subscriptions and silent price hikes.
4. **Generate offline reports:** run `lifesql almanac --db life.db -o almanac.html` for a zero-CDN local HTML timeline.
