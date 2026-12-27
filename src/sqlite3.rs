//! Clean-room SQLite3 4096-byte page B-Tree Writer & Reader (0 C dependencies).
//! Produces standard SQLite format 3 databases that pass `sqlite3 <db> "PRAGMA integrity_check;"`.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::Path;

const SQLITE_MAGIC: &[u8; 16] = b"SQLite format 3\0";
const PAGE_SIZE: usize = 4096;
const MAX_LOCAL: usize = PAGE_SIZE - 35; // X = U - 35 = 4061
const MIN_LOCAL: usize = ((PAGE_SIZE - 12) * 32 / 255) - 23; // M = 489

#[derive(Debug, Clone, PartialEq)]
pub enum SqlVal {
    Null,
    Int(i64),
    Real(f64),
    Text(String),
    Blob(Vec<u8>),
}

impl SqlVal {
    pub fn as_str(&self) -> String {
        match self {
            SqlVal::Null => String::new(),
            SqlVal::Int(n) => n.to_string(),
            SqlVal::Real(f) => format!("{:.4}", f),
            SqlVal::Text(s) => s.clone(),
            SqlVal::Blob(b) => format!("<blob {}B>", b.len()),
        }
    }

    pub fn as_i64(&self) -> i64 {
        match self {
            SqlVal::Int(n) => *n,
            SqlVal::Real(f) => *f as i64,
            SqlVal::Text(s) => s.parse().unwrap_or(0),
            _ => 0,
        }
    }
}

#[derive(Debug, Clone)]
pub struct EventRow {
    pub id: i64,
    pub source: String,
    pub category: String,
    pub ts: String,
    pub actor: String,
    pub title: String,
    pub body: String,
    pub amount_cents: i64,
    pub currency: String,
    pub meta_json: String,
    pub content_hash: String,
}

#[derive(Debug, Clone)]
pub struct SubscriptionRow {
    pub id: i64,
    pub merchant: String,
    pub cadence: String,
    pub occurrences: i64,
    pub latest_cents: i64,
    pub previous_cents: i64,
    pub hike_pct: i64,
    pub annual_cents: i64,
    pub last_seen: String,
}

#[derive(Debug, Clone)]
pub struct ImportRow {
    pub id: i64,
    pub source: String,
    pub path: String,
    pub imported_at: String,
    pub rows_added: i64,
    pub rows_deduped: i64,
}

#[derive(Debug, Clone, Default)]
pub struct LifeDb {
    pub events: Vec<EventRow>,
    pub subscriptions: Vec<SubscriptionRow>,
    pub imports: Vec<ImportRow>,
    pub search_index: BTreeMap<String, Vec<(usize, u32)>>,
    pub doc_lengths: Vec<u32>,
}

const EVENTS_SQL: &str = "CREATE TABLE events(id INTEGER PRIMARY KEY, source TEXT, category TEXT, ts TEXT, actor TEXT, title TEXT, body TEXT, amount_cents INTEGER, currency TEXT, meta_json TEXT, content_hash TEXT)";
const SUBS_SQL: &str = "CREATE TABLE subscriptions(id INTEGER PRIMARY KEY, merchant TEXT, cadence TEXT, occurrences INTEGER, latest_cents INTEGER, previous_cents INTEGER, hike_pct INTEGER, annual_cents INTEGER, last_seen TEXT)";
const IMPORTS_SQL: &str = "CREATE TABLE imports(id INTEGER PRIMARY KEY, source TEXT, path TEXT, imported_at TEXT, rows_added INTEGER, rows_deduped INTEGER)";
const SEARCH_INDEX_SQL: &str =
    "CREATE TABLE search_index(id INTEGER PRIMARY KEY, term TEXT, doc_freq INTEGER, postings TEXT)";

impl LifeDb {
    pub fn rebuild_index(&mut self) {
        let (idx, lens) = crate::search::build_inverted_index(&self.events);
        self.search_index = idx;
        self.doc_lengths = lens;
    }
    pub fn load(path: &Path) -> io::Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let bytes = fs::read(path)?;
        let mut db = Self::default();

        for (rowid, cols) in read_table_by_name(&bytes, "events") {
            if cols.len() >= 11 {
                db.events.push(EventRow {
                    id: rowid,
                    source: cols[1].as_str(),
                    category: cols[2].as_str(),
                    ts: cols[3].as_str(),
                    actor: cols[4].as_str(),
                    title: cols[5].as_str(),
                    body: cols[6].as_str(),
                    amount_cents: cols[7].as_i64(),
                    currency: cols[8].as_str(),
                    meta_json: cols[9].as_str(),
                    content_hash: cols[10].as_str(),
                });
            }
        }
        for (rowid, cols) in read_table_by_name(&bytes, "subscriptions") {
            if cols.len() >= 9 {
                db.subscriptions.push(SubscriptionRow {
                    id: rowid,
                    merchant: cols[1].as_str(),
                    cadence: cols[2].as_str(),
                    occurrences: cols[3].as_i64(),
                    latest_cents: cols[4].as_i64(),
                    previous_cents: cols[5].as_i64(),
                    hike_pct: cols[6].as_i64(),
                    annual_cents: cols[7].as_i64(),
                    last_seen: cols[8].as_str(),
                });
            }
        }
        for (rowid, cols) in read_table_by_name(&bytes, "imports") {
            if cols.len() >= 6 {
                db.imports.push(ImportRow {
                    id: rowid,
                    source: cols[1].as_str(),
                    path: cols[2].as_str(),
                    imported_at: cols[3].as_str(),
                    rows_added: cols[4].as_i64(),
                    rows_deduped: cols[5].as_i64(),
                });
            }
        }
        for (_rowid, cols) in read_table_by_name(&bytes, "search_index") {
            if cols.len() >= 4 {
                let term = cols[1].as_str();
                let postings_raw = cols[3].as_str();
                if term == "__lifesql_doclen__" {
                    db.doc_lengths = postings_raw
                        .split(',')
                        .filter(|s| !s.is_empty())
                        .filter_map(|s| s.parse::<u32>().ok())
                        .collect();
                } else if !term.is_empty() {
                    let mut list = Vec::new();
                    for pair in postings_raw.split(',') {
                        if let Some((a, b)) = pair.split_once(':') {
                            if let (Ok(doc_idx), Ok(tf)) = (a.parse::<usize>(), b.parse::<u32>()) {
                                list.push((doc_idx, tf));
                            }
                        }
                    }
                    if !list.is_empty() {
                        db.search_index.insert(term, list);
                    }
                }
            }
        }
        Ok(db)
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        let bytes = self.encode_sqlite_bytes();
        if let Some(p) = path.parent() {
            if !p.as_os_str().is_empty() {
                fs::create_dir_all(p)?;
            }
        }
        let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
        {
            let mut f = File::create(&tmp)?;
            f.write_all(&bytes)?;
            f.sync_all()?;
        }
        fs::rename(&tmp, path)?;
        Ok(())
    }

    pub fn encode_sqlite_bytes(&self) -> Vec<u8> {
        let mut pages: Vec<[u8; PAGE_SIZE]> = vec![[0u8; PAGE_SIZE]]; // Page 1 reserved for header + sqlite_master

        let event_records: Vec<(i64, Vec<u8>)> = self
            .events
            .iter()
            .enumerate()
            .map(|(i, e)| {
                let id = if e.id > 0 { e.id } else { (i as i64) + 1 };
                let rec = encode_record(&[
                    SqlVal::Null, // INTEGER PRIMARY KEY aliases rowid
                    SqlVal::Text(e.source.clone()),
                    SqlVal::Text(e.category.clone()),
                    SqlVal::Text(e.ts.clone()),
                    SqlVal::Text(e.actor.clone()),
                    SqlVal::Text(e.title.clone()),
                    SqlVal::Text(e.body.clone()),
                    SqlVal::Int(e.amount_cents),
                    SqlVal::Text(e.currency.clone()),
                    SqlVal::Text(e.meta_json.clone()),
                    SqlVal::Text(e.content_hash.clone()),
                ]);
                (id, rec)
            })
            .collect();

        let sub_records: Vec<(i64, Vec<u8>)> = self
            .subscriptions
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let id = if s.id > 0 { s.id } else { (i as i64) + 1 };
                let rec = encode_record(&[
                    SqlVal::Null,
                    SqlVal::Text(s.merchant.clone()),
                    SqlVal::Text(s.cadence.clone()),
                    SqlVal::Int(s.occurrences),
                    SqlVal::Int(s.latest_cents),
                    SqlVal::Int(s.previous_cents),
                    SqlVal::Int(s.hike_pct),
                    SqlVal::Int(s.annual_cents),
                    SqlVal::Text(s.last_seen.clone()),
                ]);
                (id, rec)
            })
            .collect();

        let imp_records: Vec<(i64, Vec<u8>)> = self
            .imports
            .iter()
            .enumerate()
            .map(|(i, m)| {
                let id = if m.id > 0 { m.id } else { (i as i64) + 1 };
                let rec = encode_record(&[
                    SqlVal::Null,
                    SqlVal::Text(m.source.clone()),
                    SqlVal::Text(m.path.clone()),
                    SqlVal::Text(m.imported_at.clone()),
                    SqlVal::Int(m.rows_added),
                    SqlVal::Int(m.rows_deduped),
                ]);
                (id, rec)
            })
            .collect();

        let (built_index, built_lens) =
            if !self.search_index.is_empty() && self.doc_lengths.len() == self.events.len() {
                (self.search_index.clone(), self.doc_lengths.clone())
            } else {
                crate::search::build_inverted_index(&self.events)
            };

        let mut idx_records: Vec<(i64, Vec<u8>)> = Vec::with_capacity(built_index.len() + 1);
        let mut next_idx_id = 1i64;
        if !built_lens.is_empty() {
            let lens_str = built_lens
                .iter()
                .map(|l| l.to_string())
                .collect::<Vec<_>>()
                .join(",");
            let total_toks: i64 = built_lens.iter().map(|&l| l as i64).sum();
            idx_records.push((
                next_idx_id,
                encode_record(&[
                    SqlVal::Null,
                    SqlVal::Text("__lifesql_doclen__".into()),
                    SqlVal::Int(total_toks),
                    SqlVal::Text(lens_str),
                ]),
            ));
            next_idx_id += 1;
        }
        for (term, postings) in &built_index {
            let p_str = postings
                .iter()
                .map(|(d, tf)| format!("{}:{}", d, tf))
                .collect::<Vec<_>>()
                .join(",");
            idx_records.push((
                next_idx_id,
                encode_record(&[
                    SqlVal::Null,
                    SqlVal::Text(term.clone()),
                    SqlVal::Int(postings.len() as i64),
                    SqlVal::Text(p_str),
                ]),
            ));
            next_idx_id += 1;
        }

        let events_root = build_table_btree(&mut pages, &event_records);
        let subs_root = build_table_btree(&mut pages, &sub_records);
        let imports_root = build_table_btree(&mut pages, &imp_records);
        let index_root = build_table_btree(&mut pages, &idx_records);

        // Populate Page 1: 100-byte SQLite header + sqlite_master leaf B-tree
        let total_pages = pages.len() as u32;
        let master_rows = [
            (
                1i64,
                encode_record(&[
                    SqlVal::Text("table".into()),
                    SqlVal::Text("events".into()),
                    SqlVal::Text("events".into()),
                    SqlVal::Int(events_root as i64),
                    SqlVal::Text(EVENTS_SQL.into()),
                ]),
            ),
            (
                2i64,
                encode_record(&[
                    SqlVal::Text("table".into()),
                    SqlVal::Text("subscriptions".into()),
                    SqlVal::Text("subscriptions".into()),
                    SqlVal::Int(subs_root as i64),
                    SqlVal::Text(SUBS_SQL.into()),
                ]),
            ),
            (
                3i64,
                encode_record(&[
                    SqlVal::Text("table".into()),
                    SqlVal::Text("imports".into()),
                    SqlVal::Text("imports".into()),
                    SqlVal::Int(imports_root as i64),
                    SqlVal::Text(IMPORTS_SQL.into()),
                ]),
            ),
            (
                4i64,
                encode_record(&[
                    SqlVal::Text("table".into()),
                    SqlVal::Text("search_index".into()),
                    SqlVal::Text("search_index".into()),
                    SqlVal::Int(index_root as i64),
                    SqlVal::Text(SEARCH_INDEX_SQL.into()),
                ]),
            ),
        ];

        let p1 = &mut pages[0];
        p1[..16].copy_from_slice(SQLITE_MAGIC);
        p1[16..18].copy_from_slice(&(PAGE_SIZE as u16).to_be_bytes());
        p1[18] = 1; // write version
        p1[19] = 1; // read version
        p1[20] = 0; // reserved bytes
        p1[21] = 64; // max embedded payload fraction
        p1[22] = 32; // min embedded payload fraction
        p1[23] = 32; // leaf payload fraction
        p1[24..28].copy_from_slice(&1u32.to_be_bytes()); // file change counter
        p1[28..32].copy_from_slice(&total_pages.to_be_bytes()); // database size in pages
        p1[40..44].copy_from_slice(&1u32.to_be_bytes()); // schema cookie
        p1[44..48].copy_from_slice(&4u32.to_be_bytes()); // schema format 4
        p1[56..60].copy_from_slice(&1u32.to_be_bytes()); // UTF-8 encoding
        p1[60..64].copy_from_slice(&1u32.to_be_bytes()); // user_version = 1
        p1[92..96].copy_from_slice(&1u32.to_be_bytes()); // version-valid-for
        p1[96..100].copy_from_slice(&3_045_000u32.to_be_bytes()); // SQLite version number

        // Write sqlite_master leaf header at offset 100
        let hdr_off = 100usize;
        p1[hdr_off] = 0x0d;
        p1[hdr_off + 3..hdr_off + 5].copy_from_slice(&(master_rows.len() as u16).to_be_bytes());
        let mut cursor = PAGE_SIZE;
        for (i, (rowid, rec)) in master_rows.iter().enumerate() {
            let mut cell = Vec::new();
            write_varint(&mut cell, rec.len() as u64);
            write_varint(&mut cell, *rowid as u64);
            cell.extend_from_slice(rec);
            cursor -= cell.len();
            p1[cursor..cursor + cell.len()].copy_from_slice(&cell);
            let ptr_off = hdr_off + 8 + i * 2;
            p1[ptr_off..ptr_off + 2].copy_from_slice(&(cursor as u16).to_be_bytes());
        }
        p1[hdr_off + 5..hdr_off + 7].copy_from_slice(&(cursor as u16).to_be_bytes());

        let mut out = Vec::with_capacity(pages.len() * PAGE_SIZE);
        for p in &pages {
            out.extend_from_slice(p);
        }
        out
    }
}

fn alloc_page(pages: &mut Vec<[u8; PAGE_SIZE]>) -> u32 {
    pages.push([0u8; PAGE_SIZE]);
    pages.len() as u32
}

/// Write a payload's overflow chain if `payload.len() > MAX_LOCAL`, returning the leaf cell bytes.
fn build_leaf_cell(pages: &mut Vec<[u8; PAGE_SIZE]>, rowid: i64, payload: &[u8]) -> Vec<u8> {
    let p_len = payload.len();
    let mut cell = Vec::new();
    write_varint(&mut cell, p_len as u64);
    write_varint(&mut cell, rowid as u64);

    if p_len <= MAX_LOCAL {
        cell.extend_from_slice(payload);
        return cell;
    }

    let k = MIN_LOCAL + ((p_len - MIN_LOCAL) % (PAGE_SIZE - 4));
    let local_len = if k <= MAX_LOCAL { k } else { MIN_LOCAL };
    cell.extend_from_slice(&payload[..local_len]);

    let rem = &payload[local_len..];
    let chunk_cap = PAGE_SIZE - 4;
    let chunks: Vec<&[u8]> = rem.chunks(chunk_cap).collect();
    let mut ov_page_nos = Vec::with_capacity(chunks.len());
    for _ in 0..chunks.len() {
        ov_page_nos.push(alloc_page(pages));
    }
    for (idx, chunk) in chunks.iter().enumerate() {
        let next_pg = if idx + 1 < ov_page_nos.len() {
            ov_page_nos[idx + 1]
        } else {
            0u32
        };
        let pg_idx = (ov_page_nos[idx] - 1) as usize;
        pages[pg_idx][0..4].copy_from_slice(&next_pg.to_be_bytes());
        pages[pg_idx][4..4 + chunk.len()].copy_from_slice(chunk);
    }
    cell.extend_from_slice(&ov_page_nos[0].to_be_bytes());
    cell
}

/// Pack sorted `(rowid, record_bytes)` rows into leaf (`0x0d`) and interior (`0x05`) B-tree pages.
/// Returns the 1-based root page number.
fn build_table_btree(pages: &mut Vec<[u8; PAGE_SIZE]>, rows: &[(i64, Vec<u8>)]) -> u32 {
    if rows.is_empty() {
        let pno = alloc_page(pages);
        let p = &mut pages[(pno - 1) as usize];
        p[0] = 0x0d;
        p[3..5].copy_from_slice(&0u16.to_be_bytes());
        p[5..7].copy_from_slice(&(PAGE_SIZE as u16).to_be_bytes());
        return pno;
    }

    // Build leaf cells first (allocating overflow pages as needed)
    let mut leaf_cells: Vec<(i64, Vec<u8>)> = Vec::with_capacity(rows.len());
    for (rowid, rec) in rows {
        let cell = build_leaf_cell(pages, *rowid, rec);
        leaf_cells.push((*rowid, cell));
    }

    // Pack cells into 0x0d leaf pages
    let mut leaves: Vec<(u32, i64)> = Vec::new(); // (page_no, max_rowid_in_leaf)
    let mut cur_cells: Vec<&[u8]> = Vec::new();
    let mut cur_max_rowid = 0i64;
    let mut used = 8usize; // leaf header = 8 bytes

    for (rowid, cell) in &leaf_cells {
        let need = 2 + cell.len();
        if !cur_cells.is_empty() && used + need > PAGE_SIZE {
            let pno = flush_leaf_page(pages, &cur_cells);
            leaves.push((pno, cur_max_rowid));
            cur_cells.clear();
            used = 8;
        }
        cur_cells.push(cell.as_slice());
        cur_max_rowid = *rowid;
        used += need;
    }
    if !cur_cells.is_empty() {
        let pno = flush_leaf_page(pages, &cur_cells);
        leaves.push((pno, cur_max_rowid));
    }

    if leaves.len() == 1 {
        return leaves[0].0;
    }

    // Build recursive 0x05 interior levels until a single root page remains
    let mut level = leaves;
    while level.len() > 1 {
        let mut next_level: Vec<(u32, i64)> = Vec::new();
        let mut group: Vec<(u32, i64)> = Vec::new();
        let mut interior_used = 12usize; // interior header = 12 bytes

        for item in &level {
            // Each non-rightmost child takes 4 bytes + varint(rowid) <= 13 bytes + 2-byte ptr
            let est_cell = 15usize;
            if group.len() >= 2 && interior_used + est_cell > PAGE_SIZE - 32 {
                let max_r = group.last().unwrap().1;
                let pno = flush_interior_page(pages, &group);
                next_level.push((pno, max_r));
                group.clear();
                interior_used = 12;
            }
            group.push(*item);
            interior_used += est_cell;
        }
        if group.len() == 1 && !next_level.is_empty() {
            // Avoid single-child interior page; link directly into next level
            next_level.push(group[0]);
        } else if !group.is_empty() {
            let max_r = group.last().unwrap().1;
            let pno = flush_interior_page(pages, &group);
            next_level.push((pno, max_r));
        }
        level = next_level;
    }
    level[0].0
}

fn flush_leaf_page(pages: &mut Vec<[u8; PAGE_SIZE]>, cells: &[&[u8]]) -> u32 {
    let pno = alloc_page(pages);
    let p = &mut pages[(pno - 1) as usize];
    p[0] = 0x0d;
    p[3..5].copy_from_slice(&(cells.len() as u16).to_be_bytes());
    let mut cursor = PAGE_SIZE;
    for (i, cell) in cells.iter().enumerate() {
        cursor -= cell.len();
        p[cursor..cursor + cell.len()].copy_from_slice(cell);
        let ptr_off = 8 + i * 2;
        p[ptr_off..ptr_off + 2].copy_from_slice(&(cursor as u16).to_be_bytes());
    }
    p[5..7].copy_from_slice(&(cursor as u16).to_be_bytes());
    pno
}

fn flush_interior_page(pages: &mut Vec<[u8; PAGE_SIZE]>, children: &[(u32, i64)]) -> u32 {
    let pno = alloc_page(pages);
    let p = &mut pages[(pno - 1) as usize];
    let right_child = children.last().unwrap().0;
    let left_children = &children[..children.len() - 1];

    p[0] = 0x05;
    p[3..5].copy_from_slice(&(left_children.len() as u16).to_be_bytes());
    p[8..12].copy_from_slice(&right_child.to_be_bytes());

    let mut cursor = PAGE_SIZE;
    for (i, (child_pno, max_rowid)) in left_children.iter().enumerate() {
        let mut cell = Vec::with_capacity(14);
        cell.extend_from_slice(&child_pno.to_be_bytes());
        write_varint(&mut cell, *max_rowid as u64);
        cursor -= cell.len();
        p[cursor..cursor + cell.len()].copy_from_slice(&cell);
        let ptr_off = 12 + i * 2;
        p[ptr_off..ptr_off + 2].copy_from_slice(&(cursor as u16).to_be_bytes());
    }
    p[5..7].copy_from_slice(&(cursor as u16).to_be_bytes());
    pno
}

pub fn encode_record(vals: &[SqlVal]) -> Vec<u8> {
    let mut st = Vec::new();
    let mut body = Vec::new();
    for v in vals {
        match v {
            SqlVal::Null => write_varint(&mut st, 0),
            SqlVal::Int(n) => {
                let n = *n;
                if n == 0 {
                    write_varint(&mut st, 8);
                } else if n == 1 {
                    write_varint(&mut st, 9);
                } else if (-128..=127).contains(&n) {
                    write_varint(&mut st, 1);
                    body.push(n as i8 as u8);
                } else if (-32768..=32767).contains(&n) {
                    write_varint(&mut st, 2);
                    body.extend_from_slice(&(n as i16).to_be_bytes());
                } else if (-8_388_608..=8_388_607).contains(&n) {
                    write_varint(&mut st, 3);
                    let b = (n as i32).to_be_bytes();
                    body.extend_from_slice(&b[1..4]);
                } else if (i32::MIN as i64..=i32::MAX as i64).contains(&n) {
                    write_varint(&mut st, 4);
                    body.extend_from_slice(&(n as i32).to_be_bytes());
                } else if (-140_737_488_355_328..=140_737_488_355_327).contains(&n) {
                    write_varint(&mut st, 5);
                    let b = n.to_be_bytes();
                    body.extend_from_slice(&b[2..8]);
                } else {
                    write_varint(&mut st, 6);
                    body.extend_from_slice(&n.to_be_bytes());
                }
            }
            SqlVal::Real(f) => {
                write_varint(&mut st, 7);
                body.extend_from_slice(&f.to_be_bytes());
            }
            SqlVal::Text(s) => {
                let bytes = s.as_bytes();
                write_varint(&mut st, (bytes.len() as u64) * 2 + 13);
                body.extend_from_slice(bytes);
            }
            SqlVal::Blob(b) => {
                write_varint(&mut st, (b.len() as u64) * 2 + 12);
                body.extend_from_slice(b);
            }
        }
    }

    // Compute exact header size including its own varint length
    let mut hdr_len = st.len() + 1;
    loop {
        let vlen = varint_size(hdr_len as u64);
        if st.len() + vlen == hdr_len {
            break;
        }
        hdr_len = st.len() + vlen;
    }

    let mut out = Vec::with_capacity(hdr_len + body.len());
    write_varint(&mut out, hdr_len as u64);
    out.extend_from_slice(&st);
    out.extend_from_slice(&body);
    out
}

fn varint_size(v: u64) -> usize {
    let mut tmp = Vec::with_capacity(9);
    write_varint(&mut tmp, v);
    tmp.len()
}

fn write_varint(out: &mut Vec<u8>, v: u64) {
    if v < 0x80 {
        out.push(v as u8);
        return;
    }
    if v > 0x00ff_ffff_ffff_ffff {
        // 9-byte SQLite varint (bits 63..8 in first 8 bytes, bits 7..0 in 9th byte)
        for shift in [56, 49, 42, 35, 28, 21, 14, 7] {
            out.push((((v >> shift) & 0x7f) as u8) | 0x80);
        }
        out.push((v & 0xff) as u8);
        return;
    }
    let mut tmp = [0u8; 9];
    let mut n = 0usize;
    let mut x = v;
    tmp[0] = (x & 0x7f) as u8;
    x >>= 7;
    n += 1;
    while x > 0 {
        tmp[n] = ((x & 0x7f) as u8) | 0x80;
        x >>= 7;
        n += 1;
    }
    for i in (0..n).rev() {
        out.push(tmp[i]);
    }
}

// =========================================================================
// Pure-Rust SQLite3 B-Tree Reader (supports any page size & overflow pages)
// =========================================================================

pub fn read_sqlite_tables(bytes: &[u8]) -> BTreeMap<String, u32> {
    let mut map = BTreeMap::new();
    let Some(ps) = parse_page_size(bytes) else {
        return map;
    };
    let rows = read_btree_rows(bytes, ps, 1);
    for (_, cols) in rows {
        if cols.len() >= 4 {
            let kind = cols[0].as_str();
            let name = cols[1].as_str();
            let root = cols[3].as_i64();
            if kind == "table" && root > 0 {
                map.insert(name, root as u32);
            }
        }
    }
    map
}

pub fn read_table_by_name(bytes: &[u8], table: &str) -> Vec<(i64, Vec<SqlVal>)> {
    let Some(ps) = parse_page_size(bytes) else {
        return Vec::new();
    };
    let tables = read_sqlite_tables(bytes);
    let Some(&root) = tables.get(table) else {
        return Vec::new();
    };
    read_btree_rows(bytes, ps, root)
}

fn parse_page_size(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < 100 || &bytes[..16] != SQLITE_MAGIC {
        return None;
    }
    let raw = u16::from_be_bytes([bytes[16], bytes[17]]);
    let ps = if raw == 1 { 65536 } else { raw as usize };
    if ps < 512 || !ps.is_power_of_two() || bytes.len() < ps {
        return None;
    }
    Some(ps)
}

fn page_slice(bytes: &[u8], page_size: usize, page_no: u32) -> Option<&[u8]> {
    if page_no == 0 {
        return None;
    }
    let start = (page_no as usize).checked_sub(1)?.checked_mul(page_size)?;
    let end = start.checked_add(page_size)?;
    bytes.get(start..end)
}

fn read_btree_rows(bytes: &[u8], page_size: usize, root: u32) -> Vec<(i64, Vec<SqlVal>)> {
    let mut out = Vec::new();
    walk_btree(bytes, page_size, root, 0, &mut out);
    out
}

fn walk_btree(
    bytes: &[u8],
    page_size: usize,
    page_no: u32,
    depth: u32,
    out: &mut Vec<(i64, Vec<SqlVal>)>,
) {
    if depth > 24 {
        return;
    }
    let Some(page) = page_slice(bytes, page_size, page_no) else {
        return;
    };
    let hdr_off = if page_no == 1 { 100 } else { 0 };
    if page.len() < hdr_off + 8 {
        return;
    }
    let ptype = page[hdr_off];
    let cell_count = u16::from_be_bytes([page[hdr_off + 3], page[hdr_off + 4]]) as usize;
    let reserved = bytes[20] as usize;
    let usable = page_size.saturating_sub(reserved);
    let max_local = usable.saturating_sub(35);
    let min_local = ((usable.saturating_sub(12)) * 32 / 255).saturating_sub(23);

    match ptype {
        0x0d => {
            let ptr_start = hdr_off + 8;
            for i in 0..cell_count {
                let po = ptr_start + i * 2;
                if po + 2 > page.len() {
                    break;
                }
                let off = u16::from_be_bytes([page[po], page[po + 1]]) as usize;
                if off >= page.len() {
                    continue;
                }
                let Some((plen, n1)) = read_varint(page, off) else {
                    continue;
                };
                let Some((rowid, n2)) = read_varint(page, off + n1) else {
                    continue;
                };
                let p_len = plen as usize;
                let rec_start = off + n1 + n2;
                let payload = if p_len <= max_local {
                    if rec_start + p_len > page.len() {
                        continue;
                    }
                    page[rec_start..rec_start + p_len].to_vec()
                } else {
                    let k = min_local + ((p_len - min_local) % (usable.saturating_sub(4).max(1)));
                    let local_len = if k <= max_local { k } else { min_local };
                    if rec_start + local_len + 4 > page.len() {
                        continue;
                    }
                    let mut full = Vec::with_capacity(p_len);
                    full.extend_from_slice(&page[rec_start..rec_start + local_len]);
                    let mut ov = u32::from_be_bytes([
                        page[rec_start + local_len],
                        page[rec_start + local_len + 1],
                        page[rec_start + local_len + 2],
                        page[rec_start + local_len + 3],
                    ]);
                    let mut hops = 0usize;
                    while ov != 0 && full.len() < p_len && hops < 4096 {
                        hops += 1;
                        let Some(op) = page_slice(bytes, page_size, ov) else {
                            break;
                        };
                        let next_ov = u32::from_be_bytes([op[0], op[1], op[2], op[3]]);
                        let avail = usable.saturating_sub(4).min(p_len - full.len());
                        full.extend_from_slice(&op[4..4 + avail]);
                        ov = next_ov;
                    }
                    full
                };
                if let Some(cols) = decode_record(&payload) {
                    out.push((rowid as i64, cols));
                }
            }
        }
        0x05 => {
            if page.len() < hdr_off + 12 {
                return;
            }
            let right_child = u32::from_be_bytes([
                page[hdr_off + 8],
                page[hdr_off + 9],
                page[hdr_off + 10],
                page[hdr_off + 11],
            ]);
            let ptr_start = hdr_off + 12;
            for i in 0..cell_count {
                let po = ptr_start + i * 2;
                if po + 2 > page.len() {
                    break;
                }
                let off = u16::from_be_bytes([page[po], page[po + 1]]) as usize;
                if off + 4 > page.len() {
                    continue;
                }
                let child =
                    u32::from_be_bytes([page[off], page[off + 1], page[off + 2], page[off + 3]]);
                walk_btree(bytes, page_size, child, depth + 1, out);
            }
            walk_btree(bytes, page_size, right_child, depth + 1, out);
        }
        _ => {}
    }
}

fn read_varint(buf: &[u8], pos: usize) -> Option<(u64, usize)> {
    let mut val: u64 = 0;
    for i in 0..9 {
        let b = *buf.get(pos + i)?;
        if i == 8 {
            val = (val << 8) | (b as u64);
            return Some((val, 9));
        }
        val = (val << 7) | ((b & 0x7f) as u64);
        if (b & 0x80) == 0 {
            return Some((val, i + 1));
        }
    }
    None
}

fn serial_len(st: u64) -> Option<usize> {
    match st {
        0 | 8 | 9 => Some(0),
        1 => Some(1),
        2 => Some(2),
        3 => Some(3),
        4 => Some(4),
        5 => Some(6),
        6 | 7 => Some(8),
        n if n >= 12 && n.is_multiple_of(2) => Some(((n - 12) / 2) as usize),
        n if n >= 13 => Some(((n - 13) / 2) as usize),
        _ => None,
    }
}

fn decode_signed(buf: &[u8]) -> i64 {
    if buf.is_empty() {
        return 0;
    }
    let neg = (buf[0] & 0x80) != 0;
    let mut v = if neg { -1i64 } else { 0i64 };
    for &b in buf {
        v = (v << 8) | (b as i64);
    }
    v
}

fn decode_record(payload: &[u8]) -> Option<Vec<SqlVal>> {
    let (hlen, n) = read_varint(payload, 0)?;
    let hlen = hlen as usize;
    if hlen > payload.len() || hlen < n {
        return None;
    }
    let mut serials = Vec::new();
    let mut hp = n;
    while hp < hlen {
        let (st, used) = read_varint(payload, hp)?;
        hp += used;
        serials.push(st);
    }
    let mut bp = hlen;
    let mut cols = Vec::with_capacity(serials.len());
    for st in serials {
        let len = serial_len(st)?;
        let slice = payload.get(bp..bp + len)?;
        bp += len;
        let val = match st {
            0 => SqlVal::Null,
            1..=6 => SqlVal::Int(decode_signed(slice)),
            7 => {
                let arr: [u8; 8] = slice.try_into().ok()?;
                SqlVal::Real(f64::from_be_bytes(arr))
            }
            8 => SqlVal::Int(0),
            9 => SqlVal::Int(1),
            n if n >= 12 && n.is_multiple_of(2) => SqlVal::Blob(slice.to_vec()),
            n if n >= 13 => SqlVal::Text(String::from_utf8_lossy(slice).into_owned()),
            _ => SqlVal::Null,
        };
        cols.push(val);
    }
    Some(cols)
}
