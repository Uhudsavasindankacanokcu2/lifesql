---
name: lifesql-almanac
description: Generate a self-contained offline HTML Life Almanac summarizing personal event counts, recurring subscription burn, price hikes, and recent timeline from a lifesql SQLite3 database.
---

# lifesql-almanac

Generate a single-file, zero-CDN dark-mode HTML Life Almanac from `life.db`:

```bash
lifesql almanac --db life.db -o almanac.html --redact-pii
```

Open `almanac.html` locally in any browser — no server or external scripts required.
