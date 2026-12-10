//! Frames for config and markup files: a row per value with its full key path.
//!
//! YAML (block style; flow collections kept as written), TOML, XML and Makefiles, for what the compressor itself reads
//! as one (`structure::kind`). Columns: `path` (`spec.containers[0].image`, `tool.poetry.version`,
//! `project/dependencies/dependency[3]/artifactId`, `@attr` for an attribute), `key` (its last step), `value` (as the
//! file means it: quotes removed, escapes and entities decoded), `number` (the value when it reads as a number),
//! `line`; YAML adds `doc` (1, 2, ... for `---` documents), Makefiles `kind` (target, variable, recipe).

mod makefile;
#[cfg(test)]
mod tests;
mod toml;
mod xml;
mod yaml;

use self::makefile::makefile;
use self::toml::toml;
use self::xml::xml;
use self::yaml::yaml;
use crate::query::frame::{Cell, Column, Frame, Ty};
use regex::Regex;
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

fn frame_noted(
    rows: Vec<Row>,
    source: &'static str,
    with_doc: bool,
    with_kind: bool,
    other: usize,
    notes: Vec<String>,
) -> Option<Frame> {
    if rows.is_empty() {
        return None;
    }
    let col = |n: &str, ty, derived| Column { name: n.into(), ty, derived };
    let mut columns = vec![
        col("path", Ty::Text, true),
        col("key", Ty::Text, true),
        col("value", Ty::Text, false),
        col("number", Ty::Number, true),
        col("line", Ty::Number, true),
    ];
    if with_doc {
        columns.push(col("doc", Ty::Number, true));
    }
    if with_kind {
        columns.push(col("kind", Ty::Text, true));
    }
    let mut out = Vec::with_capacity(rows.len());
    let mut addresses = Vec::with_capacity(rows.len());
    for r in rows {
        let mut cells = vec![
            Cell::Text(r.path.clone()),
            Cell::Text(last_step(&r.path)),
            Cell::Text(r.value.clone()),
            number(&r.value),
            Cell::Int(r.lines.0 as i64),
        ];
        if with_doc {
            cells.push(Cell::Int(r.doc as i64));
        }
        if with_kind {
            cells.push(Cell::Text(r.kind.into()));
        }
        out.push(cells);
        addresses.push(if r.lines.0 == r.lines.1 {
            format!("line {}", r.lines.0)
        } else {
            format!("lines {}-{}", r.lines.0, r.lines.1)
        });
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
            if esc {
                esc = false;
                false
            } else if c == '\\' {
                esc = true;
                false
            } else {
                c == '"'
            }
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
                    None => {
                        out.push_str("\\u");
                        out.push_str(&h);
                    }
                }
            }
            Some(o) => {
                out.push('\\');
                out.push(o);
            }
            None => out.push('\\'),
        }
    }
    out
}

fn key_text(k: &str) -> String {
    let k = k.trim();
    if (k.starts_with('"') && k.ends_with('"') && k.len() >= 2)
        || (k.starts_with('\'') && k.ends_with('\'') && k.len() >= 2)
    {
        return k[1..k.len() - 1].to_string();
    }
    k.to_string()
}

fn join(parent: &str, key: &str) -> String {
    let seg =
        if key.is_empty() || key.contains(['.', '[', ']', ' ', '/']) { format!("\"{key}\"") } else { key.to_string() };
    if parent.is_empty() {
        seg
    } else {
        format!("{parent}.{seg}")
    }
}
