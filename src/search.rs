//! Pure-Rust BM25 full-text search across LifeDb events with optional PII redaction.

use std::collections::{BTreeMap, BTreeSet};

use crate::redact::redact_pii;
use crate::sqlite3::{EventRow, LifeDb};

#[derive(Debug, Clone)]
pub struct SearchHit {
    pub score: f64,
    pub event: EventRow,
}

pub fn bm25_search(
    db: &LifeDb,
    query: &str,
    source_filter: Option<&str>,
    category_filter: Option<&str>,
    limit: usize,
    redact: bool,
) -> Vec<SearchHit> {
    let q_terms = tokenize(query);
    if q_terms.is_empty() || db.events.is_empty() {
        return Vec::new();
    }

    // Fast path: O(|Q|) inverted posting lookup using the persisted SQLite search_index B-tree
    if source_filter.is_none()
        && category_filter.is_none()
        && !db.search_index.is_empty()
        && db.doc_lengths.len() == db.events.len()
    {
        return bm25_search_indexed(db, &q_terms, limit, redact);
    }

    let docs: Vec<&EventRow> = db
        .events
        .iter()
        .filter(|e| {
            source_filter
                .map(|s| e.source.eq_ignore_ascii_case(s))
                .unwrap_or(true)
                && category_filter
                    .map(|c| e.category.eq_ignore_ascii_case(c))
                    .unwrap_or(true)
        })
        .collect();

    if docs.is_empty() {
        return Vec::new();
    }

    let n_docs = docs.len() as f64;
    let mut doc_tokens: Vec<Vec<String>> = Vec::with_capacity(docs.len());
    let mut df: BTreeMap<String, usize> = BTreeMap::new();
    let mut total_len = 0usize;

    for d in &docs {
        let combined = format!("{} {} {} {}", d.title, d.actor, d.body, d.source);
        let toks = tokenize(&combined);
        total_len += toks.len();
        let uniq: BTreeSet<&str> = toks.iter().map(|s| s.as_str()).collect();
        for t in uniq {
            *df.entry(t.to_string()).or_insert(0) += 1;
        }
        doc_tokens.push(toks);
    }

    let avgdl = (total_len as f64 / n_docs).max(1.0);
    let k1 = 1.5;
    let b = 0.75;

    let mut hits = Vec::new();
    for (idx, d) in docs.iter().enumerate() {
        let toks = &doc_tokens[idx];
        let dl = toks.len() as f64;
        let mut tf_map: BTreeMap<&str, usize> = BTreeMap::new();
        for t in toks {
            *tf_map.entry(t.as_str()).or_insert(0) += 1;
        }
        let mut score = 0.0;
        for qt in &q_terms {
            let tf = *tf_map.get(qt.as_str()).unwrap_or(&0) as f64;
            if tf <= 0.0 {
                continue;
            }
            let n_qi = *df.get(qt.as_str()).unwrap_or(&0) as f64;
            let idf = ((n_docs - n_qi + 0.5) / (n_qi + 0.5) + 1.0).ln();
            score += idf * ((tf * (k1 + 1.0)) / (tf + k1 * (1.0 - b + b * (dl / avgdl))));
        }
        if score > 0.0 {
            let mut ev = (*d).clone();
            if redact {
                ev.actor = redact_pii(&ev.actor);
                ev.title = redact_pii(&ev.title);
                ev.body = redact_pii(&ev.body);
            }
            hits.push(SearchHit { score, event: ev });
        }
    }

    hits.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    hits.truncate(limit.max(1));
    hits
}

pub type PostingMap = BTreeMap<String, Vec<(usize, u32)>>;

pub fn build_inverted_index(events: &[EventRow]) -> (PostingMap, Vec<u32>) {
    let mut index: BTreeMap<String, Vec<(usize, u32)>> = BTreeMap::new();
    let mut doc_lengths = Vec::with_capacity(events.len());
    for (idx, ev) in events.iter().enumerate() {
        let combined = format!("{} {} {} {}", ev.title, ev.actor, ev.body, ev.source);
        let toks = tokenize(&combined);
        doc_lengths.push(toks.len() as u32);
        let mut tf_map: BTreeMap<String, u32> = BTreeMap::new();
        for t in toks {
            *tf_map.entry(t).or_insert(0) += 1;
        }
        for (term, tf) in tf_map {
            index.entry(term).or_default().push((idx, tf));
        }
    }
    (index, doc_lengths)
}

fn bm25_search_indexed(
    db: &LifeDb,
    q_terms: &[String],
    limit: usize,
    redact: bool,
) -> Vec<SearchHit> {
    let n_docs = db.events.len() as f64;
    let total_len: u64 = db.doc_lengths.iter().map(|&l| l as u64).sum();
    let avgdl = (total_len as f64 / n_docs).max(1.0);
    let k1 = 1.5;
    let b = 0.75;

    let mut scores: BTreeMap<usize, f64> = BTreeMap::new();
    for qt in q_terms {
        let Some(postings) = db.search_index.get(qt) else {
            continue;
        };
        let n_qi = postings.len() as f64;
        let idf = ((n_docs - n_qi + 0.5) / (n_qi + 0.5) + 1.0).ln();
        for &(doc_idx, tf_u32) in postings {
            if doc_idx >= db.events.len() {
                continue;
            }
            let tf = tf_u32 as f64;
            let dl = db.doc_lengths[doc_idx] as f64;
            let contrib = idf * ((tf * (k1 + 1.0)) / (tf + k1 * (1.0 - b + b * (dl / avgdl))));
            *scores.entry(doc_idx).or_insert(0.0) += contrib;
        }
    }

    let mut hits: Vec<SearchHit> = scores
        .into_iter()
        .filter(|(_, s)| *s > 0.0)
        .map(|(idx, score)| {
            let mut ev = db.events[idx].clone();
            if redact {
                ev.actor = redact_pii(&ev.actor);
                ev.title = redact_pii(&ev.title);
                ev.body = redact_pii(&ev.body);
            }
            SearchHit { score, event: ev }
        })
        .collect();

    hits.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    hits.truncate(limit.max(1));
    hits
}

pub fn tokenize(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for ch in s.chars() {
        if ch.is_alphanumeric() {
            for lc in ch.to_lowercase() {
                cur.push(lc);
            }
        } else if !cur.is_empty() {
            if cur.len() >= 2 {
                out.push(cur.clone());
            }
            cur.clear();
        }
    }
    if cur.len() >= 2 {
        out.push(cur);
    }
    out
}
