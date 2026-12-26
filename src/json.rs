//! Zero-dependency JSON escaping, lightweight value parser, and JSON-RPC helpers.

use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq)]
pub enum JsonVal {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<JsonVal>),
    Obj(BTreeMap<String, JsonVal>),
}

impl JsonVal {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            JsonVal::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            JsonVal::Num(n) => Some(*n),
            _ => None,
        }
    }

    pub fn as_arr(&self) -> Option<&[JsonVal]> {
        match self {
            JsonVal::Arr(a) => Some(a.as_slice()),
            _ => None,
        }
    }

    pub fn get(&self, key: &str) -> Option<&JsonVal> {
        match self {
            JsonVal::Obj(m) => m.get(key),
            _ => None,
        }
    }
}

pub fn escape_json(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub fn parse_json(src: &str) -> Option<JsonVal> {
    let bytes = src.as_bytes();
    let mut pos = 0;
    let val = parse_val(bytes, &mut pos)?;
    Some(val)
}

fn skip_ws(b: &[u8], pos: &mut usize) {
    while *pos < b.len() && matches!(b[*pos], b' ' | b'\t' | b'\r' | b'\n') {
        *pos += 1;
    }
}

fn parse_val(b: &[u8], pos: &mut usize) -> Option<JsonVal> {
    skip_ws(b, pos);
    let ch = *b.get(*pos)?;
    match ch {
        b'"' => parse_str(b, pos).map(JsonVal::Str),
        b'[' => parse_arr(b, pos),
        b'{' => parse_obj(b, pos),
        b't' if b[*pos..].starts_with(b"true") => {
            *pos += 4;
            Some(JsonVal::Bool(true))
        }
        b'f' if b[*pos..].starts_with(b"false") => {
            *pos += 5;
            Some(JsonVal::Bool(false))
        }
        b'n' if b[*pos..].starts_with(b"null") => {
            *pos += 4;
            Some(JsonVal::Null)
        }
        b'-' | b'0'..=b'9' => parse_num(b, pos),
        _ => None,
    }
}

fn parse_str(b: &[u8], pos: &mut usize) -> Option<String> {
    if *b.get(*pos)? != b'"' {
        return None;
    }
    *pos += 1;
    let mut out = String::new();
    while *pos < b.len() {
        let c = b[*pos];
        if c == b'"' {
            *pos += 1;
            return Some(out);
        }
        if c == b'\\' {
            *pos += 1;
            let esc = *b.get(*pos)?;
            *pos += 1;
            match esc {
                b'"' => out.push('"'),
                b'\\' => out.push('\\'),
                b'/' => out.push('/'),
                b'n' => out.push('\n'),
                b'r' => out.push('\r'),
                b't' => out.push('\t'),
                b'b' => out.push('\u{0008}'),
                b'f' => out.push('\u{000c}'),
                b'u' => {
                    if *pos + 4 > b.len() {
                        return None;
                    }
                    let hex = std::str::from_utf8(&b[*pos..*pos + 4]).ok()?;
                    *pos += 4;
                    if let Ok(cp) = u32::from_str_radix(hex, 16) {
                        if let Some(ch) = char::from_u32(cp) {
                            out.push(ch);
                        }
                    }
                }
                other => out.push(other as char),
            }
        } else {
            let s = std::str::from_utf8(&b[*pos..]).ok()?;
            let ch = s.chars().next()?;
            out.push(ch);
            *pos += ch.len_utf8();
        }
    }
    None
}

fn parse_num(b: &[u8], pos: &mut usize) -> Option<JsonVal> {
    let start = *pos;
    if *pos < b.len() && b[*pos] == b'-' {
        *pos += 1;
    }
    while *pos < b.len()
        && matches!(b[*pos], b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-')
    {
        *pos += 1;
    }
    let s = std::str::from_utf8(&b[start..*pos]).ok()?;
    s.parse::<f64>().ok().map(JsonVal::Num)
}

fn parse_arr(b: &[u8], pos: &mut usize) -> Option<JsonVal> {
    *pos += 1; // '['
    let mut items = Vec::new();
    skip_ws(b, pos);
    if b.get(*pos) == Some(&b']') {
        *pos += 1;
        return Some(JsonVal::Arr(items));
    }
    loop {
        items.push(parse_val(b, pos)?);
        skip_ws(b, pos);
        match b.get(*pos) {
            Some(b',') => *pos += 1,
            Some(b']') => {
                *pos += 1;
                return Some(JsonVal::Arr(items));
            }
            _ => return None,
        }
    }
}

fn parse_obj(b: &[u8], pos: &mut usize) -> Option<JsonVal> {
    *pos += 1; // '{'
    let mut map = BTreeMap::new();
    skip_ws(b, pos);
    if b.get(*pos) == Some(&b'}') {
        *pos += 1;
        return Some(JsonVal::Obj(map));
    }
    loop {
        skip_ws(b, pos);
        let key = parse_str(b, pos)?;
        skip_ws(b, pos);
        if b.get(*pos) != Some(&b':') {
            return None;
        }
        *pos += 1;
        let val = parse_val(b, pos)?;
        map.insert(key, val);
        skip_ws(b, pos);
        match b.get(*pos) {
            Some(b',') => *pos += 1,
            Some(b'}') => {
                *pos += 1;
                return Some(JsonVal::Obj(map));
            }
            _ => return None,
        }
    }
}

pub fn extract_json_id(src: &str) -> Option<String> {
    let val = parse_json(src)?;
    let id = val.get("id")?;
    match id {
        JsonVal::Str(s) => Some(escape_json(s)),
        JsonVal::Num(n) => Some(format!("{}", *n as i64)),
        _ => None,
    }
}
