use super::{frame_noted, join, key_text, scalar, Row, MAX_LINE};
use crate::query::frame::Frame;
use regex::Regex;
use std::collections::HashMap;
use std::sync::OnceLock;

enum Open {
    Key { indent: usize, path: String },
    Item { dash: usize, content: usize, path: String },
}

fn yaml_kv(s: &str) -> Option<(String, &str)> {
    static KV: OnceLock<Regex> = OnceLock::new();
    let re = KV.get_or_init(|| {
        Regex::new(r#"^("(?:[^"\\]|\\.)*"|'(?:[^']|'')*'|[^\s#'"\[\]{},:](?:[^:#]|:[^\s#])*?|<<)\s*:(?:\s+|$)"#)
            .unwrap()
    });
    let m = re.captures(s)?;
    let whole = m.get(0)?;
    Some((key_text(m.get(1)?.as_str()), &s[whole.end()..]))
}

pub(super) fn yaml(text: &str) -> Option<Frame> {
    let lines: Vec<&str> = text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect();
    let mut reader = YamlReader {
        lines: &lines,
        rows: Vec::new(),
        stack: Vec::new(),
        counters: HashMap::new(),
        anchors: HashMap::new(),
        opened: Vec::new(),
        tagged: 0,
        raw_flow: 0,
        complex: 0,
        doc: 1,
        started: false,
        other: 0,
        i: 0,
    };
    while reader.i < lines.len() {
        reader.line();
    }
    reader.finish()
}

struct YamlReader<'a> {
    lines: &'a [&'a str],
    rows: Vec<Row>,
    stack: Vec<Open>,
    counters: HashMap<String, usize>,
    anchors: HashMap<String, String>,
    opened: Vec<(String, usize, usize)>,
    tagged: usize,
    raw_flow: usize,
    complex: usize,
    doc: usize,
    started: bool,
    other: usize,
    i: usize,
}

fn quote_closed(s: &str) -> bool {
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
}

fn flow_depth(s: &str) -> i32 {
    let (mut d, mut q) = (0i32, None::<char>);
    for c in s.chars() {
        match q {
            Some(x) => {
                if c == x {
                    q = None;
                }
            }
            None => match c {
                '"' | '\'' => q = Some(c),
                '[' | '{' => d += 1,
                ']' | '}' => d -= 1,
                '#' => break,
                _ => {}
            },
        }
    }
    d
}

impl<'a> YamlReader<'a> {
    fn line(&mut self) {
        let line = self.lines[self.i];
        let t = line.trim();
        if line.len() > MAX_LINE {
            self.other += 1;
            self.i += 1;
            return;
        }
        if t.is_empty() || t.starts_with('#') {
            self.i += 1;
            return;
        }
        if t == "---" || t.starts_with("--- ") || t == "..." {
            if t != "..." && self.started {
                self.doc += 1;
            }
            self.started = self.started || t != "...";
            self.stack.clear();
            self.counters.clear();
            self.anchors.clear();
            self.i += 1;
            return;
        }
        self.started = true;
        if t == "?" || t.starts_with("? ") {
            self.complex += 1;
            self.i += 1;
            return;
        }
        let ind = line.len() - line.trim_start_matches(' ').len();
        let dash = t == "-" || t.starts_with("- ");
        self.close_to(ind, dash);
        let (col, mut body, base) = self.open_items(ind, t);
        if body.is_empty() {
            self.i += 1;
            return;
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
                if base.is_empty() || !matches!(self.stack.last(), Some(Open::Item { .. })) {
                    self.other += 1;
                    self.i += 1;
                    return;
                }
                if let Some(Open::Item { dash, .. }) = self.stack.pop() {
                    block_base = dash;
                }
                (base.clone(), body, String::new())
            }
        };
        let mut v = value.trim();
        if v.starts_with('#') {
            v = "";
        }
        if (v.starts_with('"') || v.starts_with('\'')) && !quote_closed(v) {
            self.quoted(path, v);
            return;
        }
        if let Some(rest) = v.strip_prefix('&') {
            let (name, after) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
            self.anchors.insert(name.to_string(), path.clone());
            v = after.trim();
        }
        if self.aliases(&key, &base, &path, v) {
            self.i += 1;
            return;
        }
        if v.starts_with('|') || v.starts_with('>') {
            self.block_scalar(path, v, block_base);
            return;
        }
        let plain = !v.starts_with(['"', '\'', '[', '{', '|', '>', '*', '!', '&']);
        if plain && self.i + 1 < self.lines.len() && self.continues(self.i + 1, block_base) {
            self.plain_lines(path, v, block_base);
            return;
        }
        if v.is_empty() {
            self.opened.push((path.clone(), self.i + 1, self.doc));
            self.stack.push(Open::Key { indent: col, path });
            self.i += 1;
            return;
        }
        if (v.starts_with('[') || v.starts_with('{')) && self.flow(&path, v) {
            return;
        }
        if v.starts_with('!') {
            self.tagged += 1;
        }
        self.rows.push(Row { path, value: scalar(v, true), lines: (self.i + 1, self.i + 1), doc: self.doc, kind: "" });
        self.i += 1;
    }

    fn close_to(&mut self, ind: usize, dash: bool) {
        while let Some(top) = self.stack.last() {
            let keep = match top {
                Open::Key { indent, .. } => ind > *indent || (ind == *indent && dash),
                Open::Item { dash: d, content, .. } => ind >= *content && !(dash && ind == *d),
            };
            if keep {
                break;
            }
            self.stack.pop();
        }
    }

    fn open_items(&mut self, ind: usize, t: &'a str) -> (usize, &'a str, String) {
        let parent = match self.stack.last() {
            Some(Open::Key { path, .. }) | Some(Open::Item { path, .. }) => path.clone(),
            None => String::new(),
        };
        let (mut col, mut body, mut base) = (ind, t, parent);
        while body == "-" || body.starts_with("- ") {
            let n = self.counters.entry(base.clone()).or_insert(0);
            let item = format!("{base}[{n}]");
            *n += 1;
            let rest = body[1..].trim_start();
            let content = col + (body.len() - rest.len());
            self.stack.push(Open::Item { dash: col, content, path: item.clone() });
            col = content;
            body = rest;
            base = item;
            if body.is_empty() {
                break;
            }
        }
        (col, body, base)
    }

    fn quoted(&mut self, path: String, v: &str) {
        let q = v.chars().next().unwrap();
        let mut buf = v.to_string();
        let mut j = self.i;
        while !quote_closed(&buf) && j + 1 < self.lines.len() {
            j += 1;
            let next = self.lines[j].trim();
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
        self.rows.push(Row { path, value: scalar(&buf, true), lines: (self.i + 1, j + 1), doc: self.doc, kind: "" });
        self.i = j + 1;
    }

    fn aliases(&mut self, key: &str, base: &str, path: &str, v: &str) -> bool {
        let aliases: Vec<&str> = if key == "<<" {
            v.trim_start_matches('[')
                .trim_end_matches(']')
                .split(',')
                .map(str::trim)
                .filter(|a| a.starts_with('*'))
                .collect()
        } else if v.starts_with('*') && !v.contains(' ') {
            vec![v]
        } else {
            Vec::new()
        };
        if aliases.is_empty() {
            return false;
        }
        let target = if key == "<<" { base.to_string() } else { path.to_string() };
        let doc = self.doc;
        for a in aliases {
            let Some(src) = self.anchors.get(&a[1..]).cloned() else { continue };
            let copied: Vec<Row> = self
                .rows
                .iter()
                .filter(|r: &&Row| {
                    r.doc == doc
                        && (r.path == src
                            || r.path.starts_with(&format!("{src}."))
                            || r.path.starts_with(&format!("{src}[")))
                })
                .map(|r| {
                    let tail = &r.path[src.len()..];
                    let p = if target.is_empty() {
                        tail.trim_start_matches('.').to_string()
                    } else {
                        format!("{target}{tail}")
                    };
                    Row {
                        path: p,
                        value: r.value.clone(),
                        lines: r.lines,
                        doc,
                        kind: if key == "<<" { "merged" } else { "" },
                    }
                })
                .collect();
            self.rows.extend(copied);
        }
        true
    }

    fn block_scalar(&mut self, path: String, v: &str, block_base: usize) {
        let start = self.i;
        let mut parts = Vec::new();
        let mut j = self.i + 1;
        while j < self.lines.len() {
            let l = self.lines[j];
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
        let strip = parts
            .iter()
            .filter(|l| !l.trim().is_empty())
            .map(|l| l.len() - l.trim_start_matches(' ').len())
            .min()
            .unwrap_or(0);
        let body_lines: Vec<String> =
            parts.iter().map(|l| if l.len() >= strip { l[strip..].to_string() } else { String::new() }).collect();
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
        self.rows.push(Row { path, value: joined, lines: (start + 1, j.max(start + 1)), doc: self.doc, kind: "" });
        self.i = j.max(self.i + 1);
    }

    fn continues(&self, j: usize, block_base: usize) -> bool {
        let l = self.lines[j];
        let t = l.trim();
        let li = l.len() - l.trim_start_matches(' ').len();
        !t.is_empty()
            && li > block_base
            && !t.starts_with('#')
            && t != "-"
            && !t.starts_with("- ")
            && yaml_kv(t).is_none()
    }

    fn plain_lines(&mut self, path: String, v: &str, block_base: usize) {
        let i = self.i;
        let mut buf = scalar(v, true);
        let mut j = i;
        while j + 1 < self.lines.len() && self.continues(j + 1, block_base) {
            j += 1;
            if !buf.is_empty() {
                buf.push(' ');
            }
            let t = self.lines[j].trim();
            buf.push_str(t.find(" #").map_or(t, |c| t[..c].trim_end()));
        }
        if buf.starts_with('[') || buf.starts_with('{') {
            let mut f = Flow { c: buf.chars().collect(), i: 0 };
            let before = self.rows.len();
            if f.value(&path, (i + 1, j + 1), self.doc, &mut self.rows).is_some() && f.rest_is_comment() {
                self.i = j + 1;
                return;
            }
            self.rows.truncate(before);
            self.raw_flow += 1;
        }
        self.rows.push(Row { path, value: buf, lines: (i + 1, j + 1), doc: self.doc, kind: "" });
        self.i = j + 1;
    }

    fn flow(&mut self, path: &str, v: &str) -> bool {
        let i = self.i;
        let mut f = Flow { c: v.chars().collect(), i: 0 };
        let before = self.rows.len();
        if f.value(path, (i + 1, i + 1), self.doc, &mut self.rows).is_some() && f.rest_is_comment() {
            self.i += 1;
            return true;
        }
        self.rows.truncate(before);
        let mut d = flow_depth(v);
        let mut buf = v.to_string();
        let mut j = i;
        while d > 0 && j + 1 < self.lines.len() && j - i < 1000 {
            j += 1;
            buf.push(' ');
            buf.push_str(self.lines[j].trim());
            d += flow_depth(self.lines[j]);
        }
        if j > i && d == 0 {
            let mut f = Flow { c: buf.chars().collect(), i: 0 };
            if f.value(path, (i + 1, j + 1), self.doc, &mut self.rows).is_some() && f.rest_is_comment() {
                self.i = j + 1;
                return true;
            }
            self.rows.truncate(before);
        }
        self.raw_flow += 1;
        false
    }

    fn finish(self) -> Option<Frame> {
        let YamlReader { mut rows, opened, tagged, raw_flow, complex, doc, other, .. } = self;
        let mut has: std::collections::HashSet<(usize, String)> = std::collections::HashSet::new();
        for r in &rows {
            let mut q: Option<char> = None;
            for (k, ch) in r.path.char_indices() {
                match q {
                    Some(x) if ch == x => q = None,
                    Some(_) => {}
                    None if ch == '"' => q = Some(ch),
                    None if ch == '.' || ch == '[' => {
                        has.insert((r.doc, r.path[..k].to_string()));
                    }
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
            .filter(|r| {
                r.kind != "merged"
                    || (!explicit.contains(&(r.doc, r.path.clone())) && seen.insert((r.doc, r.path.clone())))
            })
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
            if matches!(ch, ',' | ']' | '}')
                || (key && ch == ':' && self.c.get(self.i + 1).is_none_or(|n| n.is_whitespace() || *n == ','))
            {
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
                c if c == close => {
                    self.i += 1;
                    break;
                }
                _ => return None,
            }
        }
        if n == 0 {
            rows.push(Row {
                path: path.to_string(),
                value: if open == '[' { "[]".into() } else { "{}".into() },
                lines,
                doc,
                kind: "",
            });
        }
        Some(())
    }
}
