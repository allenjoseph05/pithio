use super::{frame, join, scalar, unescape, Row, MAX_LINE};
use crate::query::frame::Frame;
use regex::Regex;
use std::collections::HashMap;
use std::sync::OnceLock;

fn toml_key_path(k: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut q: Option<char> = None;
    for c in k.chars() {
        match q {
            Some(x) if c == x => q = None,
            Some(_) => cur.push(c),
            None if c == '"' || c == '\'' => q = Some(c),
            None if c == '.' => {
                out.push(cur.trim().to_string());
                cur.clear();
            }
            None => cur.push(c),
        }
    }
    out.push(cur.trim().to_string());
    out
}

fn toml_value_end(lines: &[&str], i: usize, start: &str) -> (usize, String) {
    let mut text = start.to_string();
    let mut j = i;
    for delim in ["\"\"\"", "'''"] {
        if let Some(rest) = text.trim_start().strip_prefix(delim) {
            if rest.contains(delim) {
                return (j, text);
            }
            while j + 1 < lines.len() {
                j += 1;
                text.push('\n');
                text.push_str(lines[j]);
                if lines[j].contains(delim) {
                    break;
                }
            }
            return (j, text);
        }
    }
    let (mut d, mut q, mut esc) = (0i32, None::<char>, false);
    let mut feed = |s: &str| {
        let mut comment = false;
        for c in s.chars() {
            if comment {
                continue;
            }
            if let Some(x) = q {
                if esc {
                    esc = false;
                } else if c == '\\' && x == '"' {
                    esc = true;
                } else if c == x {
                    q = None;
                }
                continue;
            }
            match c {
                '"' | '\'' => q = Some(c),
                '[' | '{' => d += 1,
                ']' | '}' => d -= 1,
                '#' => comment = true,
                _ => {}
            }
        }
        d
    };
    let mut depth = feed(&text);
    while depth > 0 && j + 1 < lines.len() {
        j += 1;
        text.push('\n');
        text.push_str(lines[j]);
        depth = feed(lines[j]);
    }
    (j, text)
}

pub(super) fn toml(text: &str) -> Option<Frame> {
    static SECTION: OnceLock<Regex> = OnceLock::new();
    let sec = SECTION.get_or_init(|| Regex::new(r"^\s*(\[\[?)\s*(.+?)\s*\]\]?\s*(#.*)?$").unwrap());
    static KV: OnceLock<Regex> = OnceLock::new();
    let kv = KV.get_or_init(|| Regex::new(r#"^\s*((?:"(?:[^"\\]|\\.)*"|'[^']*'|[A-Za-z0-9_\-]+)(?:\s*\.\s*(?:"(?:[^"\\]|\\.)*"|'[^']*'|[A-Za-z0-9_\-]+))*)\s*=\s*(.*)$"#).unwrap());
    let lines: Vec<&str> = text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect();
    let mut rows = Vec::new();
    let mut arrays: HashMap<String, usize> = HashMap::new();
    let mut prefix = String::new();
    let mut other = 0usize;
    let mut headers: Vec<(String, usize)> = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let t = lines[i].trim();
        if lines[i].len() > MAX_LINE {
            other += 1;
            i += 1;
            continue;
        }
        if t.is_empty() || t.starts_with('#') {
            i += 1;
            continue;
        }
        if let Some(c) = t.starts_with('[').then_some(()).and_then(|_| sec.captures(lines[i])) {
            let parts = toml_key_path(&c[2]);
            let table = parts.clone();
            if &c[1] == "[[" {
                let mut parent = String::new();
                for k in &parts[..parts.len().saturating_sub(1)] {
                    parent = join(&parent, k);
                    if let Some(n) = arrays.get(&parent) {
                        parent = format!("{parent}[{}]", n - 1);
                    }
                }
                let base = join(&parent, parts.last().map(String::as_str).unwrap_or(""));
                let n = arrays.entry(base.clone()).or_insert(0);
                prefix = format!("{base}[{n}]");
                *n += 1;
                headers.push((prefix.clone(), i + 1));
            } else {
                prefix = String::new();
                for k in &table {
                    prefix = join(&prefix, k);
                    if let Some(n) = arrays.get(&prefix) {
                        prefix = format!("{prefix}[{}]", n - 1);
                    }
                }
                headers.push((prefix.clone(), i + 1));
            }
            i += 1;
            continue;
        }
        if let Some(c) = kv.captures(lines[i]) {
            let keys = toml_key_path(&c[1]);
            let path = keys.iter().fold(prefix.clone(), |a, k| join(&a, k));
            let (end, raw) = toml_value_end(&lines, i, c.get(2).unwrap().as_str());
            let v = raw.trim();
            let value = if let Some(inner) = v.strip_prefix("\"\"\"").and_then(|x| x.rfind("\"\"\"").map(|e| &x[..e])) {
                unescape(&ml_basic(inner.strip_prefix('\n').unwrap_or(inner)))
            } else if let Some(inner) = v.strip_prefix("'''").and_then(|x| x.rfind("'''").map(|e| &x[..e])) {
                inner.strip_prefix('\n').unwrap_or(inner).to_string()
            } else if v.starts_with('[') || v.starts_with('{') {
                let mut p = Inline { c: v.chars().collect(), i: 0 };
                let before = rows.len();
                if p.value(&path, (i + 1, end + 1), &mut rows).is_some() {
                    i = end + 1;
                    continue;
                }
                rows.truncate(before);
                v.to_string()
            } else {
                scalar(v, false)
            };
            rows.push(Row { path, value, lines: (i + 1, end + 1), doc: 1, kind: "" });
            i = end + 1;
            continue;
        }
        other += 1;
        i += 1;
    }
    let mut has: std::collections::HashSet<String> = std::collections::HashSet::new();
    for r in &rows {
        for (k, ch) in r.path.char_indices() {
            if ch == '.' || ch == '[' {
                has.insert(r.path[..k].to_string());
            }
        }
        has.insert(r.path.clone());
    }
    for (p, line) in headers {
        if !p.is_empty() && !has.contains(&p) {
            rows.push(Row { path: p, value: "{}".into(), lines: (line, line), doc: 1, kind: "" });
        }
    }
    rows.sort_by_key(|r| r.lines.0);
    frame(rows, "toml", false, false, other)
}

fn ml_basic(s: &str) -> String {
    let c: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut k = 0;
    while k < c.len() {
        if c[k] == '\\' && k + 1 < c.len() {
            if c[k + 1] == '\\' {
                out.push_str("\\\\");
                k += 2;
                continue;
            }
            let mut j = k + 1;
            while j < c.len() && (c[j] == ' ' || c[j] == '\t') {
                j += 1;
            }
            if j < c.len() && (c[j] == '\n' || c[j] == '\r') {
                while j < c.len() && c[j].is_whitespace() {
                    j += 1;
                }
                k = j;
                continue;
            }
        }
        out.push(c[k]);
        k += 1;
    }
    out
}

struct Inline {
    c: Vec<char>,
    i: usize,
}

impl Inline {
    fn skip(&mut self) {
        while self.i < self.c.len() {
            match self.c[self.i] {
                ' ' | '\t' | '\n' | '\r' => self.i += 1,
                '#' => {
                    while self.i < self.c.len() && self.c[self.i] != '\n' {
                        self.i += 1;
                    }
                }
                _ => break,
            }
        }
    }

    fn string(&mut self) -> Option<String> {
        let q = self.c[self.i];
        if self.c.get(self.i + 1) == Some(&q) && self.c.get(self.i + 2) == Some(&q) {
            let start = self.i + 3;
            let mut k = start;
            while k + 2 < self.c.len() && !(self.c[k] == q && self.c[k + 1] == q && self.c[k + 2] == q) {
                k += 1;
            }
            if k + 2 >= self.c.len() {
                return None;
            }
            let mut end = k + 3;
            while end < self.c.len() && self.c[end] == q && end - k < 5 {
                end += 1;
            }
            let raw: String = self.c[start..end - 3].iter().collect();
            self.i = end;
            let raw = raw.strip_prefix('\n').map(str::to_string).unwrap_or(raw);
            return Some(if q == '"' { unescape(&ml_basic(&raw)) } else { raw });
        }
        self.i += 1;
        let mut out = String::new();
        while self.i < self.c.len() {
            let ch = self.c[self.i];
            self.i += 1;
            if ch == q {
                return Some(if q == '"' { unescape(&out) } else { out });
            }
            if ch == '\\' && q == '"' && self.i < self.c.len() {
                out.push(ch);
                out.push(self.c[self.i]);
                self.i += 1;
                continue;
            }
            out.push(ch);
        }
        None
    }

    fn key(&mut self) -> Option<Vec<String>> {
        let mut parts = Vec::new();
        loop {
            self.skip();
            let k = match self.c.get(self.i)? {
                '"' | '\'' => self.string()?,
                _ => {
                    let st = self.i;
                    while self.i < self.c.len()
                        && (self.c[self.i].is_alphanumeric() || matches!(self.c[self.i], '_' | '-'))
                    {
                        self.i += 1;
                    }
                    if st == self.i {
                        return None;
                    }
                    self.c[st..self.i].iter().collect()
                }
            };
            parts.push(k);
            self.skip();
            if self.c.get(self.i) == Some(&'.') {
                self.i += 1;
                continue;
            }
            return Some(parts);
        }
    }

    fn value(&mut self, path: &str, lines: (usize, usize), rows: &mut Vec<Row>) -> Option<()> {
        self.skip();
        match *self.c.get(self.i)? {
            '[' => {
                self.i += 1;
                let mut n = 0;
                loop {
                    self.skip();
                    if self.c.get(self.i) == Some(&']') {
                        self.i += 1;
                        break;
                    }
                    self.value(&format!("{path}[{n}]"), lines, rows)?;
                    n += 1;
                    self.skip();
                    match self.c.get(self.i)? {
                        ',' => self.i += 1,
                        ']' => {
                            self.i += 1;
                            break;
                        }
                        _ => return None,
                    }
                }
                if n == 0 {
                    rows.push(Row { path: path.to_string(), value: "[]".into(), lines, doc: 1, kind: "" });
                }
            }
            '{' => {
                self.i += 1;
                let mut n = 0;
                loop {
                    self.skip();
                    if self.c.get(self.i) == Some(&'}') {
                        self.i += 1;
                        break;
                    }
                    let keys = self.key()?;
                    self.skip();
                    if self.c.get(self.i) != Some(&'=') {
                        return None;
                    }
                    self.i += 1;
                    let p = keys.iter().fold(path.to_string(), |a, k| join(&a, k));
                    self.value(&p, lines, rows)?;
                    n += 1;
                    self.skip();
                    match self.c.get(self.i)? {
                        ',' => self.i += 1,
                        '}' => {
                            self.i += 1;
                            break;
                        }
                        _ => return None,
                    }
                }
                if n == 0 {
                    rows.push(Row { path: path.to_string(), value: "{}".into(), lines, doc: 1, kind: "" });
                }
            }
            '"' | '\'' => {
                let s = self.string()?;
                rows.push(Row { path: path.to_string(), value: s, lines, doc: 1, kind: "" });
            }
            _ => {
                let st = self.i;
                while self.i < self.c.len() && !matches!(self.c[self.i], ',' | ']' | '}' | '\n' | '#') {
                    self.i += 1;
                }
                let raw: String = self.c[st..self.i].iter().collect();
                let raw = raw.trim();
                if raw.is_empty() {
                    return None;
                }
                rows.push(Row { path: path.to_string(), value: raw.to_string(), lines, doc: 1, kind: "" });
            }
        }
        Some(())
    }
}
