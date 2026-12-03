//! Frames for config and markup files: a row per value with its full key path.
//!
//! YAML (block style; flow collections kept as written), TOML, XML and Makefiles, for what the compressor itself reads
//! as one (`structure::kind`). Columns: `path` (`spec.containers[0].image`, `tool.poetry.version`,
//! `project/dependencies/dependency[3]/artifactId`, `@attr` for an attribute), `key` (its last step), `value` (as the
//! file means it: quotes removed, escapes and entities decoded), `number` (the value when it reads as a number),
//! `line`; YAML adds `doc` (1, 2, ... for `---` documents), Makefiles `kind` (target, variable, recipe).

use crate::frame::{Cell, Column, Frame, Ty};
use regex::Regex;
use std::collections::HashMap;
use std::sync::OnceLock;

const MAX_LINE: usize = 100_000;

struct Row {
    path: String,
    value: String,
    lines: (usize, usize),
    doc: usize,
    kind: &'static str,
}

fn number(v: &str) -> Cell {
    static N: OnceLock<Regex> = OnceLock::new();
    let n = N.get_or_init(|| Regex::new(r"^[-+]?(\d[\d_]*)(\.\d+)?([eE][-+]?\d+)?$").unwrap());
    let t = v.trim();
    let digits = t.trim_start_matches(['-', '+']);
    if !n.is_match(t) || (digits.len() > 1 && digits.starts_with('0') && !digits.starts_with("0.")) {
        return Cell::Null;
    }
    let plain = t.replace('_', "");
    match plain.parse::<i64>() {
        Ok(i) => Cell::Int(i),
        Err(_) => plain.parse::<f64>().ok().filter(|f| f.is_finite()).map(Cell::Real).unwrap_or(Cell::Null),
    }
}

fn last_step(path: &str) -> String {
    let p = path.trim_end_matches(|c: char| c == ']' || c.is_ascii_digit()).trim_end_matches('[');
    let cut = p.rfind(['.', '/']).map(|i| i + 1).unwrap_or(0);
    p[cut..].trim_matches('"').to_string()
}

fn frame(rows: Vec<Row>, source: &'static str, with_doc: bool, with_kind: bool, other: usize) -> Option<Frame> {
    frame_noted(rows, source, with_doc, with_kind, other, Vec::new())
}

fn frame_noted(rows: Vec<Row>, source: &'static str, with_doc: bool, with_kind: bool, other: usize, notes: Vec<String>) -> Option<Frame> {
    if rows.is_empty() {
        return None;
    }
    let col = |n: &str, ty, derived| Column { name: n.into(), ty, derived };
    let mut columns = vec![col("path", Ty::Text, true), col("key", Ty::Text, true), col("value", Ty::Text, false),
                           col("number", Ty::Number, true), col("line", Ty::Number, true)];
    if with_doc {
        columns.push(col("doc", Ty::Number, true));
    }
    if with_kind {
        columns.push(col("kind", Ty::Text, true));
    }
    let mut out = Vec::with_capacity(rows.len());
    let mut addresses = Vec::with_capacity(rows.len());
    for r in rows {
        let mut cells = vec![Cell::Text(r.path.clone()), Cell::Text(last_step(&r.path)), Cell::Text(r.value.clone()),
                             number(&r.value), Cell::Int(r.lines.0 as i64)];
        if with_doc {
            cells.push(Cell::Int(r.doc as i64));
        }
        if with_kind {
            cells.push(Cell::Text(r.kind.into()));
        }
        out.push(cells);
        addresses.push(if r.lines.0 == r.lines.1 { format!("line {}", r.lines.0) } else { format!("lines {}-{}", r.lines.0, r.lines.1) });
    }
    let mut why = notes;
    if other > 0 {
        why.insert(0, format!("{other} lines not read as keys or values left out"));
    }
    let partial = (!why.is_empty()).then(|| why.join("; "));
    Some(Frame { name: "$".into(), columns, rows: out, addresses, partial, source })
}

pub fn from_config(text: &str, kind: &str) -> Option<Frame> {
    match kind {
        "yaml" => yaml(text),
        "toml" => toml(text),
        "xml" => xml(text),
        "makefile" => makefile(text),
        _ => None,
    }
}


fn scalar(raw: &str, yaml: bool) -> String {
    let t = raw.trim();
    if let Some(x) = t.strip_prefix('"') {
        let mut esc = false;
        let end = x.char_indices().find(|&(_, c)| {
            if esc { esc = false; false } else if c == '\\' { esc = true; false } else { c == '"' }
        });
        if let Some((e, _)) = end {
            return unescape(&x[..e]);
        }
    }
    if let Some(x) = t.strip_prefix('\'') {
        let c: Vec<(usize, char)> = x.char_indices().collect();
        let mut k = 0;
        while k < c.len() {
            if c[k].1 == '\'' {
                if yaml && k + 1 < c.len() && c[k + 1].1 == '\'' {
                    k += 2;
                    continue;
                }
                let inner = &x[..c[k].0];
                return if yaml { inner.replace("''", "'") } else { inner.to_string() };
            }
            k += 1;
        }
    }
    match t.find(" #") {
        Some(i) if !t.starts_with(['[', '{']) => t[..i].trim_end().to_string(),
        _ => t.to_string(),
    }
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('"') => out.push('"'),
            Some('\\') => out.push('\\'),
            Some('/') => out.push('/'),
            Some('0') => out.push('\0'),
            Some('u') => {
                let h: String = it.by_ref().take(4).collect();
                match u32::from_str_radix(&h, 16).ok().and_then(char::from_u32) {
                    Some(ch) => out.push(ch),
                    None => { out.push_str("\\u"); out.push_str(&h); }
                }
            }
            Some(o) => { out.push('\\'); out.push(o); }
            None => out.push('\\'),
        }
    }
    out
}

fn key_text(k: &str) -> String {
    let k = k.trim();
    if (k.starts_with('"') && k.ends_with('"') && k.len() >= 2) || (k.starts_with('\'') && k.ends_with('\'') && k.len() >= 2) {
        return k[1..k.len() - 1].to_string();
    }
    k.to_string()
}

fn join(parent: &str, key: &str) -> String {
    let seg = if key.is_empty() || key.contains(['.', '[', ']', ' ', '/']) { format!("\"{key}\"") } else { key.to_string() };
    if parent.is_empty() { seg } else { format!("{parent}.{seg}") }
}


enum Open {
    Key { indent: usize, path: String },
    Item { dash: usize, content: usize, path: String },
}

fn yaml_kv(s: &str) -> Option<(String, &str)> {
    static KV: OnceLock<Regex> = OnceLock::new();
    let re = KV.get_or_init(|| Regex::new(r#"^("(?:[^"\\]|\\.)*"|'(?:[^']|'')*'|[^\s#'"\[\]{},:](?:[^:#]|:[^\s#])*?|<<)\s*:(?:\s+|$)"#).unwrap());
    let m = re.captures(s)?;
    let whole = m.get(0)?;
    Some((key_text(m.get(1)?.as_str()), &s[whole.end()..]))
}

fn yaml(text: &str) -> Option<Frame> {
    let lines: Vec<&str> = text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect();
    let mut rows = Vec::new();
    let mut stack: Vec<Open> = Vec::new();
    let mut counters: HashMap<String, usize> = HashMap::new();
    let mut anchors: HashMap<String, String> = HashMap::new();
    let mut opened: Vec<(String, usize, usize)> = Vec::new();
    let (mut tagged, mut raw_flow, mut complex) = (0usize, 0usize, 0usize);
    let mut doc = 1usize;
    let mut started = false;
    let mut other = 0usize;
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        let t = line.trim();
        if line.len() > MAX_LINE {
            other += 1;
            i += 1;
            continue;
        }
        if t.is_empty() || t.starts_with('#') {
            i += 1;
            continue;
        }
        if t == "---" || t.starts_with("--- ") || t == "..." {
            if t != "..." && started {
                doc += 1;
            }
            started = started || t != "...";
            stack.clear();
            counters.clear();
            anchors.clear();
            i += 1;
            continue;
        }
        started = true;
        if t == "?" || t.starts_with("? ") {
            complex += 1;
            i += 1;
            continue;
        }
        let ind = line.len() - line.trim_start_matches(' ').len();
        let dash = t == "-" || t.starts_with("- ");
        while let Some(top) = stack.last() {
            let keep = match top {
                Open::Key { indent, .. } => ind > *indent || (ind == *indent && dash),
                Open::Item { dash: d, content, .. } => ind >= *content && !(dash && ind == *d),
            };
            if keep {
                break;
            }
            stack.pop();
        }
        let parent = match stack.last() {
            Some(Open::Key { path, .. }) | Some(Open::Item { path, .. }) => path.clone(),
            None => String::new(),
        };
        let (mut col, mut body, mut base) = (ind, t, parent);
        while body == "-" || body.starts_with("- ") {
            let n = counters.entry(base.clone()).or_insert(0);
            let item = format!("{base}[{n}]");
            *n += 1;
            let rest = body[1..].trim_start();
            let content = col + (body.len() - rest.len());
            stack.push(Open::Item { dash: col, content, path: item.clone() });
            col = content;
            body = rest;
            base = item;
            if body.is_empty() {
                break;
            }
        }
        if body.is_empty() {
            i += 1;
            continue;
        }
        if body.starts_with("!!") {
            if let Some((_, rest)) = body.split_once(' ') {
                if yaml_kv(rest.trim_start()).is_some() {
                    body = rest.trim_start();
                }
            }
        }
        let mut block_base = col;
        let (path, value, key) = match yaml_kv(body) {
            Some((k, v)) => (join(&base, &k), v, k),
            None => {
                if base.is_empty() || !matches!(stack.last(), Some(Open::Item { .. })) {
                    other += 1;
                    i += 1;
                    continue;
                }
                if let Some(Open::Item { dash, .. }) = stack.pop() {
                    block_base = dash;
                }
                (base.clone(), body, String::new())
            }
        };
        let mut v = value.trim();
        if v.starts_with('#') {
            v = "";
        }
        let closed = |s: &str| {
            let q = s.chars().next().unwrap_or(' ');
            let c: Vec<char> = s.chars().collect();
            let mut k = 1;
            while k < c.len() {
                if q == '"' && c[k] == '\\' {
                    k += 2;
                    continue;
                }
                if c[k] == q {
                    if q == '\'' && c.get(k + 1) == Some(&'\'') {
                        k += 2;
                        continue;
                    }
                    return true;
                }
                k += 1;
            }
            false
        };
        if (v.starts_with('"') || v.starts_with('\'')) && !closed(v) {
            let q = v.chars().next().unwrap();
            let mut buf = v.to_string();
            let mut j = i;
            while !closed(&buf) && j + 1 < lines.len() {
                j += 1;
                let next = lines[j].trim();
                if q == '"' && buf.ends_with('\\') && !buf.ends_with("\\\\") {
                    buf.pop();
                    buf.push_str(next);
                } else if next.is_empty() {
                    buf.push('\n');
                } else {
                    if !buf.ends_with('\n') {
                        buf.push(' ');
                    }
                    buf.push_str(next);
                }
            }
            rows.push(Row { path, value: scalar(&buf, true), lines: (i + 1, j + 1), doc, kind: "" });
            i = j + 1;
            continue;
        }
        if let Some(rest) = v.strip_prefix('&') {
            let (name, after) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
            anchors.insert(name.to_string(), path.clone());
            v = after.trim();
        }
        let aliases: Vec<&str> = if key == "<<" {
            v.trim_start_matches('[').trim_end_matches(']').split(',').map(str::trim).filter(|a| a.starts_with('*')).collect()
        } else if v.starts_with('*') && !v.contains(' ') {
            vec![v]
        } else {
            Vec::new()
        };
        if !aliases.is_empty() {
            let target = if key == "<<" { base.clone() } else { path.clone() };
            for a in aliases {
                let Some(src) = anchors.get(&a[1..]).cloned() else { continue };
                let copied: Vec<Row> = rows
                    .iter()
                    .filter(|r: &&Row| r.doc == doc && (r.path == src || r.path.starts_with(&format!("{src}.")) || r.path.starts_with(&format!("{src}["))))
                    .map(|r| {
                        let tail = &r.path[src.len()..];
                        let p = if target.is_empty() { tail.trim_start_matches('.').to_string() } else { format!("{target}{tail}") };
                        Row { path: p, value: r.value.clone(), lines: r.lines, doc, kind: if key == "<<" { "merged" } else { "" } }
                    })
                    .collect();
                rows.extend(copied);
            }
            i += 1;
            continue;
        }
        if v.starts_with('|') || v.starts_with('>') {
            let start = i;
            let mut parts = Vec::new();
            let mut j = i + 1;
            while j < lines.len() {
                let l = lines[j];
                let li = l.len() - l.trim_start_matches(' ').len();
                if !l.trim().is_empty() && li <= block_base {
                    break;
                }
                parts.push(l);
                j += 1;
            }
            while parts.last().is_some_and(|l| l.trim().is_empty()) {
                parts.pop();
                j -= 1;
            }
            let strip = parts.iter().filter(|l| !l.trim().is_empty()).map(|l| l.len() - l.trim_start_matches(' ').len()).min().unwrap_or(0);
            let body_lines: Vec<String> = parts.iter().map(|l| if l.len() >= strip { l[strip..].to_string() } else { String::new() }).collect();
            let mut joined = if v.starts_with('>') {
                let mut s = String::new();
                for (k, l) in body_lines.iter().enumerate() {
                    if l.is_empty() {
                        s.push('\n');
                    } else {
                        if k > 0 && !body_lines[k - 1].is_empty() && !l.starts_with(' ') {
                            s.push(' ');
                        }
                        s.push_str(l);
                    }
                }
                s
            } else {
                body_lines.join("\n")
            };
            let head = v.split_whitespace().next().unwrap_or("");
            if !head.contains('-') && !joined.is_empty() {
                joined.push('\n');
            }
            rows.push(Row { path, value: joined, lines: (start + 1, j.max(start + 1)), doc, kind: "" });
            i = j.max(i + 1);
            continue;
        }
        let continues = |j: usize| -> bool {
            let l = lines[j];
            let t = l.trim();
            let li = l.len() - l.trim_start_matches(' ').len();
            !t.is_empty() && li > block_base && !t.starts_with('#') && t != "-" && !t.starts_with("- ") && yaml_kv(t).is_none()
        };
        let plain = !v.starts_with(['"', '\'', '[', '{', '|', '>', '*', '!', '&']);
        if plain && i + 1 < lines.len() && continues(i + 1) {
            let mut buf = scalar(v, true);
            let mut j = i;
            while j + 1 < lines.len() && continues(j + 1) {
                j += 1;
                if !buf.is_empty() {
                    buf.push(' ');
                }
                let t = lines[j].trim();
                buf.push_str(t.find(" #").map_or(t, |c| t[..c].trim_end()));
            }
            if buf.starts_with('[') || buf.starts_with('{') {
                let mut f = Flow { c: buf.chars().collect(), i: 0 };
                let before = rows.len();
                if f.value(&path, (i + 1, j + 1), doc, &mut rows).is_some() && f.rest_is_comment() {
                    i = j + 1;
                    continue;
                }
                rows.truncate(before);
                raw_flow += 1;
            }
            rows.push(Row { path, value: buf, lines: (i + 1, j + 1), doc, kind: "" });
            i = j + 1;
            continue;
        }
        if v.is_empty() {
            opened.push((path.clone(), i + 1, doc));
            stack.push(Open::Key { indent: col, path });
            i += 1;
            continue;
        }
        if v.starts_with('[') || v.starts_with('{') {
            let mut f = Flow { c: v.chars().collect(), i: 0 };
            let before = rows.len();
            if f.value(&path, (i + 1, i + 1), doc, &mut rows).is_some() && f.rest_is_comment() {
                i += 1;
                continue;
            }
            rows.truncate(before);
            let depth = |s: &str| {
                let (mut d, mut q) = (0i32, None::<char>);
                for c in s.chars() {
                    match q {
                        Some(x) => { if c == x { q = None; } }
                        None => match c { '"' | '\'' => q = Some(c), '[' | '{' => d += 1, ']' | '}' => d -= 1, '#' => break, _ => {} },
                    }
                }
                d
            };
            let mut d = depth(v);
            let mut buf = v.to_string();
            let mut j = i;
            while d > 0 && j + 1 < lines.len() && j - i < 1000 {
                j += 1;
                buf.push(' ');
                buf.push_str(lines[j].trim());
                d += depth(lines[j]);
            }
            if j > i && d == 0 {
                let mut f = Flow { c: buf.chars().collect(), i: 0 };
                if f.value(&path, (i + 1, j + 1), doc, &mut rows).is_some() && f.rest_is_comment() {
                    i = j + 1;
                    continue;
                }
                rows.truncate(before);
            }
            raw_flow += 1;
        }
        if v.starts_with('!') {
            tagged += 1;
        }
        rows.push(Row { path, value: scalar(v, true), lines: (i + 1, i + 1), doc, kind: "" });
        i += 1;
    }
    let mut has: std::collections::HashSet<(usize, String)> = std::collections::HashSet::new();
    for r in &rows {
        let mut q: Option<char> = None;
        for (k, ch) in r.path.char_indices() {
            match q {
                Some(x) if ch == x => q = None,
                Some(_) => {}
                None if ch == '"' => q = Some(ch),
                None if ch == '.' || ch == '[' => { has.insert((r.doc, r.path[..k].to_string())); }
                None => {}
            }
        }
        has.insert((r.doc, r.path.clone()));
    }
    for (p, line, d) in opened {
        if !has.contains(&(d, p.clone())) {
            rows.push(Row { path: p, value: String::new(), lines: (line, line), doc: d, kind: "" });
        }
    }
    rows.sort_by_key(|r| (r.doc, r.lines.0));
    let explicit: std::collections::HashSet<(usize, String)> =
        rows.iter().filter(|r| r.kind != "merged").map(|r| (r.doc, r.path.clone())).collect();
    let mut seen: std::collections::HashSet<(usize, String)> = std::collections::HashSet::new();
    let rows: Vec<Row> = rows
        .into_iter()
        .filter(|r| r.kind != "merged" || (!explicit.contains(&(r.doc, r.path.clone())) && seen.insert((r.doc, r.path.clone()))))
        .map(|r| Row { kind: "", ..r })
        .collect();
    let mut notes = Vec::new();
    if tagged > 0 {
        notes.push(format!("{tagged} values with a tag (`!!binary`, `!Ref`) kept as written"));
    }
    if raw_flow > 0 {
        notes.push(format!("{raw_flow} flow collections not read into values, kept as written"));
    }
    if complex > 0 {
        notes.push(format!("{complex} explicit keys (`? key`) not read"));
    }
    frame_noted(rows, "yaml", doc > 1, false, other, notes)
}

struct Flow {
    c: Vec<char>,
    i: usize,
}

impl Flow {
    fn skip(&mut self) {
        while self.i < self.c.len() && self.c[self.i].is_whitespace() {
            self.i += 1;
        }
    }

    fn rest_is_comment(&mut self) -> bool {
        self.skip();
        self.i >= self.c.len() || self.c[self.i] == '#'
    }

    fn scalar(&mut self, key: bool) -> Option<String> {
        self.skip();
        let q = *self.c.get(self.i)?;
        if q == '"' || q == '\'' {
            let st = self.i;
            self.i += 1;
            while self.i < self.c.len() {
                if q == '"' && self.c[self.i] == '\\' {
                    self.i += 2;
                    continue;
                }
                if self.c[self.i] == q {
                    if q == '\'' && self.c.get(self.i + 1) == Some(&'\'') {
                        self.i += 2;
                        continue;
                    }
                    self.i += 1;
                    let raw: String = self.c[st..self.i].iter().collect();
                    return Some(scalar(&raw, true));
                }
                self.i += 1;
            }
            return None;
        }
        let st = self.i;
        while self.i < self.c.len() {
            let ch = self.c[self.i];
            if matches!(ch, ',' | ']' | '}') || (key && ch == ':' && self.c.get(self.i + 1).is_none_or(|n| n.is_whitespace() || *n == ',')) {
                break;
            }
            self.i += 1;
        }
        Some(self.c[st..self.i].iter().collect::<String>().trim().to_string())
    }

    fn value(&mut self, path: &str, lines: (usize, usize), doc: usize, rows: &mut Vec<Row>) -> Option<()> {
        self.skip();
        let open = *self.c.get(self.i)?;
        if open != '[' && open != '{' {
            let s = self.scalar(false)?;
            rows.push(Row { path: path.to_string(), value: s, lines, doc, kind: "" });
            return Some(());
        }
        self.i += 1;
        let close = if open == '[' { ']' } else { '}' };
        let mut n = 0;
        loop {
            self.skip();
            if self.c.get(self.i) == Some(&close) {
                self.i += 1;
                break;
            }
            if open == '[' {
                self.value(&format!("{path}[{n}]"), lines, doc, rows)?;
            } else {
                let k = self.scalar(true)?;
                self.skip();
                if self.c.get(self.i) != Some(&':') {
                    return None;
                }
                self.i += 1;
                self.value(&join(path, &k), lines, doc, rows)?;
            }
            n += 1;
            self.skip();
            match *self.c.get(self.i)? {
                ',' => self.i += 1,
                c if c == close => { self.i += 1; break; }
                _ => return None,
            }
        }
        if n == 0 {
            rows.push(Row { path: path.to_string(), value: if open == '[' { "[]".into() } else { "{}".into() }, lines, doc, kind: "" });
        }
        Some(())
    }
}


fn toml_key_path(k: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut q: Option<char> = None;
    for c in k.chars() {
        match q {
            Some(x) if c == x => q = None,
            Some(_) => cur.push(c),
            None if c == '"' || c == '\'' => q = Some(c),
            None if c == '.' => { out.push(cur.trim().to_string()); cur.clear(); }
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
                if esc { esc = false; } else if c == '\\' && x == '"' { esc = true; } else if c == x { q = None; }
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

fn toml(text: &str) -> Option<Frame> {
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
                    while self.i < self.c.len() && (self.c[self.i].is_alphanumeric() || matches!(self.c[self.i], '_' | '-')) {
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
                        ']' => { self.i += 1; break; }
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
                        '}' => { self.i += 1; break; }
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


struct Node {
    name: String,
    parent: Option<usize>,
    text: String,
    text_line: usize,
    attrs: Vec<(String, String, (usize, usize))>,
    children: usize,
    line: usize,
}

fn entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let after = &rest[i..];
        let end = after.find(';').filter(|&e| e <= 12);
        let decoded = end.and_then(|e| {
            let ent = &after[1..e];
            match ent {
                "lt" => Some('<'),
                "gt" => Some('>'),
                "amp" => Some('&'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ => ent.strip_prefix("#x").and_then(|h| u32::from_str_radix(h, 16).ok())
                    .or_else(|| ent.strip_prefix('#').and_then(|d| d.parse().ok()))
                    .and_then(char::from_u32),
            }
        });
        match (decoded, end) {
            (Some(c), Some(e)) => { out.push(c); rest = &after[e + 1..]; }
            _ => { out.push('&'); rest = &after[1..]; }
        }
    }
    out.push_str(rest);
    out
}

fn xml(text: &str) -> Option<Frame> {
    static ATTR: OnceLock<Regex> = OnceLock::new();
    let attr = ATTR.get_or_init(|| Regex::new(r#"([^\s=/>]+)\s*=\s*("([^"]*)"|'([^']*)')"#).unwrap());
    let line_at = {
        let starts: Vec<usize> = std::iter::once(0).chain(text.match_indices('\n').map(|(i, _)| i + 1)).collect();
        move |pos: usize| starts.partition_point(|&s| s <= pos)
    };
    let mut nodes: Vec<Node> = Vec::new();
    let mut stack: Vec<usize> = Vec::new();
    let b = text.as_bytes();
    let mut i = 0;
    let mut broken = 0usize;
    while i < b.len() {
        if b[i] != b'<' {
            let end = text[i..].find('<').map(|e| i + e).unwrap_or(b.len());
            let chunk = &text[i..end];
            if let Some(&top) = stack.last() {
                if !chunk.trim().is_empty() {
                    if nodes[top].text.is_empty() {
                        nodes[top].text_line = line_at(i + (chunk.len() - chunk.trim_start().len()));
                    }
                    nodes[top].text.push_str(chunk);
                }
            }
            i = end;
            continue;
        }
        let rest = &text[i..];
        let skip = |open: &str, close: &str| rest.starts_with(open).then(|| rest.find(close).map(|e| e + close.len()).unwrap_or(rest.len()));
        if let Some(n) = skip("<!--", "-->").or_else(|| skip("<?", "?>")).or_else(|| skip("<!DOCTYPE", ">")) {
            i += n;
            continue;
        }
        if rest.starts_with("<![CDATA[") {
            let e = rest.find("]]>").unwrap_or(rest.len());
            if let Some(&top) = stack.last() {
                if nodes[top].text.trim().is_empty() {
                    nodes[top].text_line = line_at(i);
                }
                nodes[top].text.push_str(&rest[9..e]);
            }
            i += (e + 3).min(rest.len());
            continue;
        }
        let close = {
            let mut q: Option<char> = None;
            rest.char_indices().skip(1).find(|&(_, c)| match q {
                Some(x) => { if c == x { q = None; } false }
                None => { if c == '"' || c == '\'' { q = Some(c); } c == '>' }
            }).map(|(k, _)| k)
        };
        let Some(close) = close else { broken += 1; break };
        let tag = &rest[1..close];
        let at = line_at(i);
        if let Some(name) = tag.strip_prefix('/') {
            let name = name.trim();
            match stack.iter().rposition(|&n| nodes[n].name == name) {
                Some(p) => stack.truncate(p),
                None => broken += 1,
            }
        } else {
            let selfclose = tag.ends_with('/');
            let body = tag.trim_end_matches('/');
            let name: String = body.chars().take_while(|c| !c.is_whitespace()).collect();
            if name.is_empty() {
                broken += 1;
                i += close + 1;
                continue;
            }
            let attrs_at = i + 1 + name.len();
            let attrs = attr.captures_iter(&body[name.len()..]).map(|c| {
                let m = c.get(0).unwrap();
                let v = c.get(3).or(c.get(4)).map(|m| m.as_str()).unwrap_or("");
                (c[1].to_string(), entities(v), (line_at(attrs_at + m.start()), line_at(attrs_at + m.end().saturating_sub(1))))
            }).collect();
            let parent = stack.last().copied();
            if let Some(p) = parent {
                nodes[p].children += 1;
            }
            nodes.push(Node { name, parent, text: String::new(), text_line: at, attrs, children: 0, line: at });
            if !selfclose {
                stack.push(nodes.len() - 1);
            }
        }
        i += close + 1;
    }
    if nodes.is_empty() {
        return None;
    }
    let mut count: HashMap<(Option<usize>, String), usize> = HashMap::new();
    for n in &nodes {
        *count.entry((n.parent, n.name.clone())).or_insert(0) += 1;
    }
    let mut seen: HashMap<(Option<usize>, String), usize> = HashMap::new();
    let mut paths: Vec<String> = Vec::with_capacity(nodes.len());
    for n in &nodes {
        let key = (n.parent, n.name.clone());
        let k = seen.entry(key.clone()).or_insert(0);
        *k += 1;
        let step = if count[&key] > 1 { format!("{}[{}]", n.name, k) } else { n.name.clone() };
        let path = match n.parent { Some(p) => format!("{}/{step}", paths[p]), None => step };
        paths.push(path);
    }
    let mut rows = Vec::new();
    for (k, n) in nodes.iter().enumerate() {
        for (a, v, l) in &n.attrs {
            rows.push(Row { path: format!("{}/@{a}", paths[k]), value: v.clone(), lines: *l, doc: 1, kind: "" });
        }
        let t = n.text.trim();
        if !t.is_empty() && n.children == 0 {
            let lines_in = t.matches('\n').count();
            rows.push(Row { path: paths[k].clone(), value: entities(t), lines: (n.text_line, n.text_line + lines_in), doc: 1, kind: "" });
        }
        let _ = n.line;
    }
    frame(rows, "xml", false, false, broken)
}


fn makefile(text: &str) -> Option<Frame> {
    static VAR: OnceLock<Regex> = OnceLock::new();
    let var = VAR.get_or_init(|| Regex::new(r"^(?:export\s+|override\s+)?([A-Za-z_.][A-Za-z0-9_.\-]*)\s*(\?=|:=|::=|\+=|!=|=)\s*(.*)$").unwrap());
    static TARGET: OnceLock<Regex> = OnceLock::new();
    let target = TARGET.get_or_init(|| Regex::new(r"^([^\s:=#][^:=#]*?)\s*::?(?:\s+(.*))?$").unwrap());
    let lines: Vec<&str> = text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect();
    let mut rows = Vec::new();
    let mut current: Option<String> = None;
    let mut other = 0usize;
    let mut i = 0;
    while i < lines.len() {
        let l = lines[i];
        if l.len() > MAX_LINE {
            other += 1;
            i += 1;
            continue;
        }
        let start = i;
        let mut whole = l.to_string();
        while whole.ends_with('\\') && i + 1 < lines.len() {
            whole.pop();
            let kept = whole.trim_end().len();
            whole.truncate(kept);
            i += 1;
            whole.push(' ');
            whole.push_str(lines[i].trim_start());
        }
        let t = whole.trim();
        if t.is_empty() || t.starts_with('#') {
            i += 1;
            continue;
        }
        if l.starts_with('\t') {
            match &current {
                Some(tg) => rows.push(Row { path: tg.clone(), value: t.to_string(), lines: (start + 1, i + 1), doc: 1, kind: "recipe" }),
                None => other += 1,
            }
        } else if let Some(c) = var.captures(&whole) {
            rows.push(Row { path: c[1].to_string(), value: c[3].trim().to_string(), lines: (start + 1, i + 1), doc: 1, kind: "variable" });
            current = None;
        } else if let Some(c) = target.captures(&whole) {
            let deps = c.get(2).map(|m| m.as_str().trim()).unwrap_or("");
            for name in c[1].split_whitespace() {
                rows.push(Row { path: name.to_string(), value: deps.to_string(), lines: (start + 1, i + 1), doc: 1, kind: "target" });
            }
            current = c[1].split_whitespace().next().map(str::to_string);
        } else {
            other += 1;
        }
        i += 1;
    }
    frame(rows, "makefile", false, true, other)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(f: &Frame) -> Vec<(String, String)> {
        f.rows.iter().map(|r| (crate::frame::cell_text(&r[0]), crate::frame::cell_text(&r[2]))).collect()
    }

    #[test]
    fn yaml_paths_lists_block_scalars_and_documents() {
        let y = "apiVersion: v1\nkind: Pod\nmetadata:\n  name: web  # the name\n  labels:\n    app: \"web app\"\nspec:\n  containers:\n  - name: a\n    image: nginx:1.25\n    ports:\n      - 80\n      - 443\n  - name: b\n    args: [\"--x\", \"--y\"]\n  script: |\n    echo one\n    echo two\n---\nkind: Service\n";
        let f = yaml(y).unwrap();
        let r = rows(&f);
        for want in [("metadata.name", "web"), ("metadata.labels.app", "web app"), ("spec.containers[0].image", "nginx:1.25"),
                     ("spec.containers[0].ports[1]", "443"), ("spec.containers[1].name", "b"),
                     ("spec.containers[1].args[0]", "--x"), ("spec.containers[1].args[1]", "--y"), ("spec.script", "echo one\necho two\n"), ("kind", "Service")] {
            assert!(r.contains(&(want.0.to_string(), want.1.to_string())), "{want:?} not in {r:?}");
        }
        assert!(f.columns.iter().any(|c| c.name == "doc"));
    }

    #[test]
    fn what_yaml_reads_only_in_part_is_said() {
        let y = "a: 1\nb: !Ref Other\n? [x, y]\n: z\nc: [unclosed, list\nd: 2\ne: 3\nf: 4\n";
        let f = yaml(y).unwrap();
        let p = f.partial.clone().unwrap_or_default();
        assert!(p.contains("1 values with a tag") && p.contains("explicit keys"), "{p}");
    }

    #[test]
    fn toml_tables_arrays_of_tables_and_multiline_values() {
        let t = "[package]\nname = \"pithio\"\nversion = \"0.2.0\"\n\n[dependencies]\nserde = { version = \"1\", features = [\"derive\"] }\n\n[[bin]]\nname = \"a\"\n\n[[bin]]\nname = \"b\"\npath = 'src/b.rs'\n\n[tool.x]\nlist = [\n  1,\n  2,\n]\ndesc = \"\"\"\nline one\nline two\"\"\"\n";
        let f = toml(t).unwrap();
        let r = rows(&f);
        for want in [("package.name", "pithio"), ("bin[1].name", "b"), ("bin[1].path", "src/b.rs"), ("tool.x.desc", "line one\nline two")] {
            assert!(r.contains(&(want.0.to_string(), want.1.to_string())), "{want:?} not in {r:?}");
        }
        for want in [("tool.x.list[1]", "2"), ("dependencies.serde.version", "1"), ("dependencies.serde.features[0]", "derive")] {
            assert!(r.contains(&(want.0.to_string(), want.1.to_string())), "{want:?} not in {r:?}");
        }
        assert!(f.partial.is_none(), "{:?}", f.partial);
        let nested = toml("[[s]]
name = \"a\"
[[s.check]]
port = 1
[[s.check]]
port = 2
[[s]]
name = \"b\"
[[s.check]]
port = 3
").unwrap();
        let r = rows(&nested);
        for want in [("s[0].check[1].port", "2"), ("s[1].check[0].port", "3")] {
            assert!(r.contains(&(want.0.to_string(), want.1.to_string())), "{want:?} not in {r:?}");
        }
        assert_eq!(number("0444"), Cell::Null);
        assert_eq!(number("0.5"), Cell::Real(0.5));
    }

    #[test]
    fn xml_paths_with_positions_attributes_and_entities() {
        let x = "<?xml version=\"1.0\"?>\n<project xmlns=\"http://x\">\n  <deps>\n    <dep scope=\"test\"><id>a &amp; b</id></dep>\n    <dep>\n      <id>c</id>\n    </dep>\n  </deps>\n  <!-- c -->\n  <name><![CDATA[x < y]]></name>\n</project>\n";
        let f = xml(x).unwrap();
        let r = rows(&f);
        for want in [("project/@xmlns", "http://x"), ("project/deps/dep[1]/@scope", "test"), ("project/deps/dep[1]/id", "a & b"),
                     ("project/deps/dep[2]/id", "c"), ("project/name", "x < y")] {
            assert!(r.contains(&(want.0.to_string(), want.1.to_string())), "{want:?} not in {r:?}");
        }
    }

    #[test]
    fn makefile_targets_variables_and_recipes() {
        let m = "CC ?= gcc\nCFLAGS = -O2 \\\n  -Wall\n\nall: main.o util.o\n\t$(CC) -o app $^\n\nclean:\n\trm -f *.o\n";
        let f = makefile(m).unwrap();
        let r = rows(&f);
        for want in [("CC", "gcc"), ("CFLAGS", "-O2 -Wall"), ("all", "main.o util.o"), ("all", "$(CC) -o app $^"), ("clean", "rm -f *.o")] {
            assert!(r.contains(&(want.0.to_string(), want.1.to_string())), "{want:?} not in {r:?}");
        }
    }
}
