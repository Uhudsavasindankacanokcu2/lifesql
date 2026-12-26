//! Offline self-contained HTML Life Almanac generator (zero external CDN scripts).

use std::collections::BTreeMap;

use crate::redact::redact_pii;
use crate::sqlite3::LifeDb;

pub fn render_almanac_html(db: &LifeDb, redact: bool) -> String {
    let mut by_source: BTreeMap<String, usize> = BTreeMap::new();
    for ev in &db.events {
        *by_source.entry(ev.source.clone()).or_insert(0) += 1;
    }
    let annual_burn_cents: i64 = db.subscriptions.iter().map(|s| s.annual_cents).sum();
    let hikes: usize = db.subscriptions.iter().filter(|s| s.hike_pct > 0).count();

    let mut source_bars = String::new();
    let max_cnt = by_source.values().copied().max().unwrap_or(1).max(1);
    for (src, cnt) in &by_source {
        let pct = (*cnt * 100) / max_cnt;
        source_bars.push_str(&format!(
            "<div class=\"bar-row\"><span class=\"src\">{}</span><div class=\"track\"><div class=\"fill\" style=\"width:{}%\"></div></div><span class=\"cnt\">{}</span></div>\n",
            escape_html(src),
            pct.max(3),
            cnt
        ));
    }

    let mut sub_rows = String::new();
    for s in &db.subscriptions {
        let badge = if s.hike_pct > 0 {
            format!("<span class=\"hike\">+{}% HIKE</span>", s.hike_pct)
        } else {
            "<span class=\"ok\">stable</span>".to_string()
        };
        sub_rows.push_str(&format!(
            "<tr><td>{}</td><td>{}</td><td>{}</td><td>${:.2}</td><td>${:.2}/yr</td><td>{}</td></tr>\n",
            escape_html(&s.merchant),
            escape_html(&s.cadence),
            s.occurrences,
            (s.latest_cents as f64) / 100.0,
            (s.annual_cents as f64) / 100.0,
            badge
        ));
    }
    if sub_rows.is_empty() {
        sub_rows.push_str("<tr><td colspan=\"6\" class=\"muted\">No recurring subscriptions detected yet.</td></tr>");
    }

    let mut timeline_rows = String::new();
    for ev in db.events.iter().rev().take(60) {
        let actor = if redact {
            redact_pii(&ev.actor)
        } else {
            ev.actor.clone()
        };
        let title = if redact {
            redact_pii(&ev.title)
        } else {
            ev.title.clone()
        };
        let body_raw: String = ev.body.chars().take(160).collect();
        let body = if redact {
            redact_pii(&body_raw)
        } else {
            body_raw
        };
        timeline_rows.push_str(&format!(
            "<div class=\"ev\"><span class=\"tag\">{}</span><span class=\"ts\">{}</span><strong>{}</strong> <span class=\"muted\">{}</span><p>{}</p></div>\n",
            escape_html(&ev.source),
            escape_html(&ev.ts),
            escape_html(&title),
            escape_html(&actor),
            escape_html(&body)
        ));
    }

    format!(
        r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width,initial-scale=1" />
<title>LifeSQL — Personal Life Almanac</title>
<style>
  body {{ margin:0; background:#0b0f17; color:#e2e8f0; font:15px/1.55 -apple-system,BlinkMacSystemFont,'Segoe UI',Inter,sans-serif; }}
  .wrap {{ max-width:980px; margin:0 auto; padding:32px 20px 64px; }}
  h1 {{ margin:0 0 6px; font-size:28px; color:#f8fafc; }}
  .sub {{ color:#94a3b8; margin-bottom:24px; }}
  .grid {{ display:grid; grid-template-columns:repeat(auto-fit,minmax(200px,1fr)); gap:14px; margin-bottom:28px; }}
  .card {{ background:#111827; border:1px solid #1f2937; border-radius:10px; padding:16px; }}
  .card .k {{ color:#94a3b8; font-size:12px; text-transform:uppercase; letter-spacing:0.08em; }}
  .card .v {{ font-size:26px; font-weight:700; color:#38bdf8; margin-top:4px; }}
  section {{ background:#111827; border:1px solid #1f2937; border-radius:10px; padding:18px 20px; margin-bottom:20px; }}
  h2 {{ margin:0 0 14px; font-size:17px; color:#f1f5f9; }}
  .bar-row {{ display:grid; grid-template-columns:130px 1fr 64px; gap:10px; align-items:center; margin:8px 0; }}
  .track {{ height:10px; background:#1e293b; border-radius:5px; overflow:hidden; }}
  .fill {{ height:100%; background:linear-gradient(90deg,#38bdf8,#34d399); }}
  table {{ width:100%; border-collapse:collapse; font-size:14px; }}
  th,td {{ text-align:left; padding:8px 10px; border-bottom:1px solid #1f2937; }}
  th {{ color:#94a3b8; font-weight:600; }}
  .hike {{ background:#7f1d1d; color:#fecaca; padding:2px 7px; border-radius:5px; font-size:12px; font-weight:600; }}
  .ok {{ background:#064e3b; color:#a7f3d0; padding:2px 7px; border-radius:5px; font-size:12px; }}
  .ev {{ padding:10px 0; border-bottom:1px solid #1e293b; }}
  .ev p {{ margin:4px 0 0; color:#cbd5e1; font-size:13.5px; }}
  .tag {{ display:inline-block; background:#1e293b; color:#38bdf8; padding:1px 7px; border-radius:4px; font-size:12px; margin-right:8px; }}
  .ts {{ color:#64748b; font-size:12px; margin-right:8px; font-family:ui-monospace,monospace; }}
  .muted {{ color:#94a3b8; }}
</style>
</head>
<body>
<div class="wrap">
  <h1>LifeSQL Personal Almanac</h1>
  <div class="sub">100% offline SQLite3 warehouse · generated locally with zero cloud calls</div>
  <div class="grid">
    <div class="card"><div class="k">Total Events</div><div class="v">{}</div></div>
    <div class="card"><div class="k">Sources Indexed</div><div class="v">{}</div></div>
    <div class="card"><div class="k">Recurring Annual Burn</div><div class="v">${:.2}</div></div>
    <div class="card"><div class="k">Price Hikes Flagged</div><div class="v">{}</div></div>
  </div>
  <section>
    <h2>Events by Source</h2>
    {}
  </section>
  <section>
    <h2>Detected Subscriptions &amp; Price Hikes</h2>
    <table>
      <thead><tr><th>Merchant</th><th>Cadence</th><th>Charges</th><th>Latest</th><th>Annual</th><th>Status</th></tr></thead>
      <tbody>{}</tbody>
    </table>
  </section>
  <section>
    <h2>Recent Timeline</h2>
    {}
  </section>
</div>
</body>
</html>"#,
        db.events.len(),
        by_source.len(),
        (annual_burn_cents as f64) / 100.0,
        hikes,
        source_bars,
        sub_rows,
        timeline_rows
    )
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}
