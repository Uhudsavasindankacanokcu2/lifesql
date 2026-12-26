//! Deterministic PII redactor for safe search output and MCP responses (`--redact-pii`).

pub fn redact_pii(input: &str) -> String {
    let mut out = redact_emails(input);
    out = redact_ssn(&out);
    out = redact_iban(&out);
    out = redact_cards_and_phones(&out);
    out
}

fn redact_emails(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut word = String::new();
    for ch in s.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '%' | '+' | '-' | '@') {
            word.push(ch);
        } else {
            flush_email(&mut out, &mut word);
            out.push(ch);
        }
    }
    flush_email(&mut out, &mut word);
    out
}

fn flush_email(out: &mut String, word: &mut String) {
    if word.is_empty() {
        return;
    }
    if let Some((local, domain)) = word.split_once('@') {
        if !local.is_empty() && domain.contains('.') && domain.len() >= 3 && !domain.contains('@') {
            out.push_str("[REDACTED_EMAIL]");
            word.clear();
            return;
        }
    }
    out.push_str(word);
    word.clear();
}

fn redact_ssn(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < b.len() {
        if i + 11 <= b.len()
            && b[i].is_ascii_digit()
            && b[i + 1].is_ascii_digit()
            && b[i + 2].is_ascii_digit()
            && b[i + 3] == b'-'
            && b[i + 4].is_ascii_digit()
            && b[i + 5].is_ascii_digit()
            && b[i + 6] == b'-'
            && b[i + 7].is_ascii_digit()
            && b[i + 8].is_ascii_digit()
            && b[i + 9].is_ascii_digit()
            && b[i + 10].is_ascii_digit()
        {
            out.push_str("[REDACTED_SSN]");
            i += 11;
        } else {
            let ch = s[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn redact_iban(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut tok = String::new();
    for ch in s.chars() {
        if ch.is_ascii_alphanumeric() {
            tok.push(ch);
        } else {
            flush_iban(&mut out, &mut tok);
            out.push(ch);
        }
    }
    flush_iban(&mut out, &mut tok);
    out
}

fn flush_iban(out: &mut String, tok: &mut String) {
    if tok.len() >= 15 && tok.len() <= 34 {
        let b = tok.as_bytes();
        if b[0].is_ascii_uppercase()
            && b[1].is_ascii_uppercase()
            && b[2].is_ascii_digit()
            && b[3].is_ascii_digit()
        {
            out.push_str("[REDACTED_IBAN]");
            tok.clear();
            return;
        }
    }
    out.push_str(tok);
    tok.clear();
}

fn redact_cards_and_phones(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < b.len() {
        if b[i].is_ascii_digit() || b[i] == b'+' {
            let start = i;
            let mut j = i;
            let mut digits = Vec::new();
            let mut seps = 0usize;
            while j < b.len()
                && (b[j].is_ascii_digit() || matches!(b[j], b'-' | b' ' | b'(' | b')' | b'+'))
            {
                if b[j].is_ascii_digit() {
                    digits.push(b[j] - b'0');
                } else {
                    seps += 1;
                }
                j += 1;
            }
            if (13..=19).contains(&digits.len()) && luhn_valid(&digits) {
                out.push_str("[REDACTED_CARD]");
                i = j;
                continue;
            }
            if (10..=15).contains(&digits.len()) && seps >= 1 && (b[start] == b'+' || seps >= 2) {
                out.push_str("[REDACTED_PHONE]");
                i = j;
                continue;
            }
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn luhn_valid(digits: &[u8]) -> bool {
    let mut sum = 0u32;
    let mut dbl = false;
    for &d in digits.iter().rev() {
        let mut v = d as u32;
        if dbl {
            v *= 2;
            if v > 9 {
                v -= 9;
            }
        }
        sum += v;
        dbl = !dbl;
    }
    sum.is_multiple_of(10)
}
