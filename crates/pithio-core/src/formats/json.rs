//! JSON parsing and writing that follow Python's `json` module exactly (number formats, escapes, key order).
//!
//! Parsing follows CPython's C scanner (strict mode): whitespace is ` \t\n\r`; `NaN`, `Infinity`, `-Infinity` are
//! accepted; numbers with a fraction or exponent are IEEE doubles (`1e400` → inf), others are exact integers (more than
//! 4,300 digits is an error, like CPython's `int_max_str_digits`); duplicate keys keep the first position and the last
//! value; control characters inside strings are errors. Known gap: a lone UTF-16 surrogate (`"\ud800"`) is accepted by
//! Python but cannot live in a Rust `String`; it is reported as an error here.
//!
//! Dumping matches `json.dumps(v, ensure_ascii=False)` with default separators (`", "`, `": "`) or compact ones
//! (`","`, `":"`); floats use Python `repr`.

use indexmap::IndexMap;
use std::fmt::Write;

#[derive(Debug, Clone, PartialEq)]
pub enum Val {
    Null,
    Bool(bool),
    Int(String),
    Float(f64),
    Str(String),
    List(Vec<Val>),
    Dict(IndexMap<String, Val>),
}

impl Drop for Val {
    fn drop(&mut self) {
        let mut stack: Vec<Val> = Vec::new();
        take_children(self, &mut stack);
        while let Some(mut v) = stack.pop() {
            take_children(&mut v, &mut stack);
        }
    }
}

fn take_children(v: &mut Val, stack: &mut Vec<Val>) {
    match v {
        Val::List(l) => stack.append(l),
        Val::Dict(d) => stack.extend(d.drain(..).map(|(_, x)| x)),
        _ => {}
    }
}

impl Val {
    pub fn as_str(&self) -> Option<&str> {
        if let Val::Str(s) = self {
            Some(s)
        } else {
            None
        }
    }
    pub fn as_dict(&self) -> Option<&IndexMap<String, Val>> {
        if let Val::Dict(d) = self {
            Some(d)
        } else {
            None
        }
    }
    pub fn as_list(&self) -> Option<&Vec<Val>> {
        if let Val::List(l) = self {
            Some(l)
        } else {
            None
        }
    }
    pub fn is_dict(&self) -> bool {
        matches!(self, Val::Dict(_))
    }
}

const MAX_DEPTH: usize = 2990;
const MAX_INT_DIGITS: usize = 4300;

struct Parser<'a> {
    b: &'a [u8],
    s: &'a str,
    i: usize,
    depth: usize,
}

/// JSON text with the white space outside strings removed (what a compact rendering keeps).
pub fn without_space(s: &str) -> String {
    let (mut quoted, mut escaped) = (false, false);
    s.chars()
        .filter(|&c| {
            if escaped {
                escaped = false;
            } else if quoted && c == '\\' {
                escaped = true;
            } else if c == '"' {
                quoted = !quoted;
            }
            quoted || !matches!(c, ' ' | '\t' | '\r' | '\n')
        })
        .collect()
}

pub fn loads(s: &str) -> Result<Val, String> {
    let mut p = Parser { b: s.as_bytes(), s, i: 0, depth: 0 };
    p.ws();
    let v = p.value()?;
    p.ws();
    if p.i != p.b.len() {
        return Err(format!("Extra data at {}", p.i));
    }
    Ok(v)
}

/// `json.JSONDecoder().raw_decode(s, pos)`: one JSON value starting exactly at byte `pos` (no whitespace skipping),
/// returning the value and the byte position after it.
pub fn raw_decode(s: &str, pos: usize) -> Result<(Val, usize), String> {
    let mut p = Parser { b: s.as_bytes(), s, i: pos, depth: 0 };
    let v = p.value()?;
    Ok((v, p.i))
}

impl<'a> Parser<'a> {
    fn ws(&mut self) {
        while self.i < self.b.len() && matches!(self.b[self.i], b' ' | b'\t' | b'\n' | b'\r') {
            self.i += 1;
        }
    }
    fn starts(&self, lit: &str) -> bool {
        self.b[self.i..].starts_with(lit.as_bytes())
    }
    fn value(&mut self) -> Result<Val, String> {
        stacker::maybe_grow(64 * 1024, 2 * 1024 * 1024, || self.value_inner())
    }
    fn value_inner(&mut self) -> Result<Val, String> {
        if self.i >= self.b.len() {
            return Err("Expecting value".into());
        }
        match self.b[self.i] {
            b'{' => self.object(),
            b'[' => self.array(),
            b'"' => Ok(Val::Str(self.string()?)),
            b'n' if self.starts("null") => {
                self.i += 4;
                Ok(Val::Null)
            }
            b't' if self.starts("true") => {
                self.i += 4;
                Ok(Val::Bool(true))
            }
            b'f' if self.starts("false") => {
                self.i += 5;
                Ok(Val::Bool(false))
            }
            b'N' if self.starts("NaN") => {
                self.i += 3;
                Ok(Val::Float(f64::NAN))
            }
            b'I' if self.starts("Infinity") => {
                self.i += 8;
                Ok(Val::Float(f64::INFINITY))
            }
            b'-' if self.starts("-Infinity") => {
                self.i += 9;
                Ok(Val::Float(f64::NEG_INFINITY))
            }
            b'-' | b'0'..=b'9' => self.number(),
            _ => Err(format!("Expecting value at {}", self.i)),
        }
    }
    fn enter(&mut self) -> Result<(), String> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            Err("maximum recursion depth exceeded".into())
        } else {
            Ok(())
        }
    }
    fn object(&mut self) -> Result<Val, String> {
        self.enter()?;
        self.i += 1;
        let mut m: IndexMap<String, Val> = IndexMap::new();
        self.ws();
        if self.i < self.b.len() && self.b[self.i] == b'}' {
            self.i += 1;
            self.depth -= 1;
            return Ok(Val::Dict(m));
        }
        loop {
            self.ws();
            if self.i >= self.b.len() || self.b[self.i] != b'"' {
                return Err("Expecting property name enclosed in double quotes".into());
            }
            let k = self.string()?;
            self.ws();
            if self.i >= self.b.len() || self.b[self.i] != b':' {
                return Err("Expecting ':' delimiter".into());
            }
            self.i += 1;
            self.ws();
            let v = self.value()?;
            m.insert(k, v);
            self.ws();
            match self.b.get(self.i) {
                Some(b',') => {
                    self.i += 1;
                }
                Some(b'}') => {
                    self.i += 1;
                    break;
                }
                _ => return Err("Expecting ',' delimiter".into()),
            }
        }
        self.depth -= 1;
        Ok(Val::Dict(m))
    }
    fn array(&mut self) -> Result<Val, String> {
        self.enter()?;
        self.i += 1;
        let mut v = Vec::new();
        self.ws();
        if self.i < self.b.len() && self.b[self.i] == b']' {
            self.i += 1;
            self.depth -= 1;
            return Ok(Val::List(v));
        }
        loop {
            self.ws();
            v.push(self.value()?);
            self.ws();
            match self.b.get(self.i) {
                Some(b',') => {
                    self.i += 1;
                }
                Some(b']') => {
                    self.i += 1;
                    break;
                }
                _ => return Err("Expecting ',' delimiter".into()),
            }
        }
        self.depth -= 1;
        Ok(Val::List(v))
    }
    fn number(&mut self) -> Result<Val, String> {
        let start = self.i;
        if self.b[self.i] == b'-' {
            self.i += 1;
        }
        let int_start = self.i;
        match self.b.get(self.i) {
            Some(b'0') => self.i += 1,
            Some(b'1'..=b'9') => {
                while matches!(self.b.get(self.i), Some(b'0'..=b'9')) {
                    self.i += 1;
                }
            }
            _ => return Err("Expecting value".into()),
        }
        let int_end = self.i;
        let mut is_float = false;
        if self.b.get(self.i) == Some(&b'.') && matches!(self.b.get(self.i + 1), Some(b'0'..=b'9')) {
            is_float = true;
            self.i += 1;
            while matches!(self.b.get(self.i), Some(b'0'..=b'9')) {
                self.i += 1;
            }
        }
        if matches!(self.b.get(self.i), Some(b'e' | b'E')) {
            let save = self.i;
            let mut j = self.i + 1;
            if matches!(self.b.get(j), Some(b'+' | b'-')) {
                j += 1;
            }
            if matches!(self.b.get(j), Some(b'0'..=b'9')) {
                while matches!(self.b.get(j), Some(b'0'..=b'9')) {
                    j += 1;
                }
                self.i = j;
                is_float = true;
            } else {
                self.i = save;
            }
        }
        let text = &self.s[start..self.i];
        if is_float {
            let f: f64 = text.parse().map_err(|_| "bad float".to_string())?;
            Ok(Val::Float(f))
        } else {
            let digits = &self.s[int_start..int_end];
            if digits.len() > MAX_INT_DIGITS {
                return Err("Exceeds the limit for integer string conversion".into());
            }
            let neg = start != int_start && digits != "0";
            Ok(Val::Int(if neg { format!("-{digits}") } else { digits.to_string() }))
        }
    }
    fn string(&mut self) -> Result<String, String> {
        self.i += 1;
        let mut out = String::new();
        loop {
            let rest = &self.s[self.i..];
            let mut chars = rest.char_indices();
            let (_, c) = chars.next().ok_or("Unterminated string")?;
            match c {
                '"' => {
                    self.i += 1;
                    return Ok(out);
                }
                '\\' => {
                    let e = *self.b.get(self.i + 1).ok_or("Unterminated string")?;
                    self.i += 2;
                    match e {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let hi = self.hex4()?;
                            if (0xD800..0xDC00).contains(&hi) && self.starts("\\u") {
                                let save = self.i;
                                self.i += 2;
                                let lo = self.hex4()?;
                                if (0xDC00..0xE000).contains(&lo) {
                                    let cp = 0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00);
                                    out.push(char::from_u32(cp).ok_or("bad surrogate pair")?);
                                    continue;
                                }
                                self.i = save;
                            }
                            out.push(char::from_u32(hi).ok_or("lone surrogate (not representable)")?);
                        }
                        _ => return Err("Invalid \\escape".into()),
                    }
                }
                c if (c as u32) < 0x20 => return Err("Invalid control character".into()),
                c => {
                    out.push(c);
                    self.i += c.len_utf8();
                }
            }
        }
    }
    fn hex4(&mut self) -> Result<u32, String> {
        let h = self.s.get(self.i..self.i + 4).ok_or("Invalid \\uXXXX escape")?;
        if !h.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("Invalid \\uXXXX escape".into());
        }
        self.i += 4;
        Ok(u32::from_str_radix(h, 16).unwrap())
    }
}

/// Python `repr(float)`, as `json.dumps` writes it (NaN / Infinity / -Infinity for non-finite values).
pub fn float_repr(f: f64) -> String {
    if f.is_nan() {
        return "NaN".into();
    }
    if f.is_infinite() {
        return if f > 0.0 { "Infinity".into() } else { "-Infinity".into() };
    }
    if f == 0.0 {
        return if f.is_sign_negative() { "-0.0".into() } else { "0.0".into() };
    }
    let shortest = format!("{:e}", f.abs());
    let n = shortest.split('e').next().unwrap().chars().filter(|c| c.is_ascii_digit()).count();
    let e = format!("{:.*e}", n - 1, f.abs());
    let (mant, exp) = e.split_once('e').unwrap();
    let exp: i32 = exp.parse().unwrap();
    let digits: String = mant.chars().filter(|c| *c != '.').collect();
    let decpt = exp + 1;
    let sign = if f < 0.0 { "-" } else { "" };
    if -4 < decpt && decpt <= 16 {
        let n = digits.len() as i32;
        let body = if decpt <= 0 {
            format!("0.{}{}", "0".repeat((-decpt) as usize), digits)
        } else if decpt >= n {
            format!("{}{}.0", digits, "0".repeat((decpt - n) as usize))
        } else {
            format!("{}.{}", &digits[..decpt as usize], &digits[decpt as usize..])
        };
        format!("{sign}{body}")
    } else {
        let m = if digits.len() > 1 { format!("{}.{}", &digits[..1], &digits[1..]) } else { digits.clone() };
        let es = if exp < 0 { format!("-{:02}", -exp) } else { format!("+{:02}", exp) };
        format!("{sign}{m}e{es}")
    }
}

fn dump_str(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn dump_into(v: &Val, compact: bool, out: &mut String) {
    stacker::maybe_grow(64 * 1024, 2 * 1024 * 1024, || dump_inner(v, compact, out))
}

fn dump_inner(v: &Val, compact: bool, out: &mut String) {
    let (item, key) = if compact { (",", ":") } else { (", ", ": ") };
    match v {
        Val::Null => out.push_str("null"),
        Val::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Val::Int(s) => out.push_str(s),
        Val::Float(f) => out.push_str(&float_repr(*f)),
        Val::Str(s) => dump_str(s, out),
        Val::List(l) => {
            out.push('[');
            for (i, x) in l.iter().enumerate() {
                if i > 0 {
                    out.push_str(item);
                }
                dump_into(x, compact, out);
            }
            out.push(']');
        }
        Val::Dict(d) => {
            out.push('{');
            for (i, (k, x)) in d.iter().enumerate() {
                if i > 0 {
                    out.push_str(item);
                }
                dump_str(k, out);
                out.push_str(key);
                dump_into(x, compact, out);
            }
            out.push('}');
        }
    }
}

/// `json.dumps(v, ensure_ascii=False)` (compact = `separators=(",", ":")`).
pub fn dumps(v: &Val, compact: bool) -> String {
    let mut out = String::new();
    dump_into(v, compact, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn float_repr_matches_python() {
        for (f, py) in [
            (1.0, "1.0"),
            (0.1, "0.1"),
            (1e16, "1e+16"),
            (1e15, "1000000000000000.0"),
            (0.0001, "0.0001"),
            (0.00001, "1e-05"),
            (1.5e-7, "1.5e-07"),
            (123456.789, "123456.789"),
            (-2.5, "-2.5"),
            (1e22, "1e+22"),
            (1.7976931348623157e308, "1.7976931348623157e+308"),
            (5e-324, "5e-324"),
            (100000.0, "100000.0"),
            (-0.0, "-0.0"),
            (2.0f64.powi(60), "1.152921504606847e+18"),
            (0.6173477172851562, "0.6173477172851562"),
        ] {
            assert_eq!(float_repr(f), py, "{f}");
        }
    }

    #[test]
    fn roundtrip_python_shapes() {
        let v = loads(r#"{"a": 1, "b": [1.0, 2e3, -0, NaN, "x\nyé🚀"], "a": 2}"#).unwrap();
        assert_eq!(dumps(&v, false), "{\"a\": 2, \"b\": [1.0, 2000.0, 0, NaN, \"x\\nyé🚀\"]}");
        assert_eq!(dumps(&v, true), "{\"a\":2,\"b\":[1.0,2000.0,0,NaN,\"x\\nyé🚀\"]}");
        assert!(loads("[1, 2,]").is_err() && loads("{\"a\":1} x").is_err() && loads("\"a\u{1}\"").is_err());
    }
}
