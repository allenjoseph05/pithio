use super::{frame, Row};
use crate::query::frame::Frame;
use regex::Regex;
use std::collections::HashMap;
use std::sync::OnceLock;

struct Node {
    name: String,
    parent: Option<usize>,
    text: String,
    text_line: usize,
    attrs: Vec<(String, String, (usize, usize))>,
    children: usize,
    line: usize,
}

pub(super) fn entities(s: &str) -> String {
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
                _ => ent
                    .strip_prefix("#x")
                    .and_then(|h| u32::from_str_radix(h, 16).ok())
                    .or_else(|| ent.strip_prefix('#').and_then(|d| d.parse().ok()))
                    .and_then(char::from_u32),
            }
        });
        match (decoded, end) {
            (Some(c), Some(e)) => {
                out.push(c);
                rest = &after[e + 1..];
            }
            _ => {
                out.push('&');
                rest = &after[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

pub(super) fn xml(text: &str) -> Option<Frame> {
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
        let skip = |open: &str, close: &str| {
            rest.starts_with(open).then(|| rest.find(close).map(|e| e + close.len()).unwrap_or(rest.len()))
        };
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
            rest.char_indices()
                .skip(1)
                .find(|&(_, c)| match q {
                    Some(x) => {
                        if c == x {
                            q = None;
                        }
                        false
                    }
                    None => {
                        if c == '"' || c == '\'' {
                            q = Some(c);
                        }
                        c == '>'
                    }
                })
                .map(|(k, _)| k)
        };
        let Some(close) = close else {
            broken += 1;
            break;
        };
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
            let attrs = attr
                .captures_iter(&body[name.len()..])
                .map(|c| {
                    let m = c.get(0).unwrap();
                    let v = c.get(3).or(c.get(4)).map(|m| m.as_str()).unwrap_or("");
                    (
                        c[1].to_string(),
                        entities(v),
                        (line_at(attrs_at + m.start()), line_at(attrs_at + m.end().saturating_sub(1))),
                    )
                })
                .collect();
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
        let path = match n.parent {
            Some(p) => format!("{}/{step}", paths[p]),
            None => step,
        };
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
            rows.push(Row {
                path: paths[k].clone(),
                value: entities(t),
                lines: (n.text_line, n.text_line + lines_in),
                doc: 1,
                kind: "",
            });
        }
        let _ = n.line;
    }
    frame(rows, "xml", false, false, broken)
}
