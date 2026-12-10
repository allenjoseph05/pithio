use super::{frame, Row, MAX_LINE};
use crate::query::frame::Frame;
use regex::Regex;
use std::sync::OnceLock;

pub(super) fn makefile(text: &str) -> Option<Frame> {
    static VAR: OnceLock<Regex> = OnceLock::new();
    let var = VAR.get_or_init(|| {
        Regex::new(r"^(?:export\s+|override\s+)?([A-Za-z_.][A-Za-z0-9_.\-]*)\s*(\?=|:=|::=|\+=|!=|=)\s*(.*)$").unwrap()
    });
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
                Some(tg) => rows.push(Row {
                    path: tg.clone(),
                    value: t.to_string(),
                    lines: (start + 1, i + 1),
                    doc: 1,
                    kind: "recipe",
                }),
                None => other += 1,
            }
        } else if let Some(c) = var.captures(&whole) {
            rows.push(Row {
                path: c[1].to_string(),
                value: c[3].trim().to_string(),
                lines: (start + 1, i + 1),
                doc: 1,
                kind: "variable",
            });
            current = None;
        } else if let Some(c) = target.captures(&whole) {
            let deps = c.get(2).map(|m| m.as_str().trim()).unwrap_or("");
            for name in c[1].split_whitespace() {
                rows.push(Row {
                    path: name.to_string(),
                    value: deps.to_string(),
                    lines: (start + 1, i + 1),
                    doc: 1,
                    kind: "target",
                });
            }
            current = c[1].split_whitespace().next().map(str::to_string);
        } else {
            other += 1;
        }
        i += 1;
    }
    frame(rows, "makefile", false, true, other)
}
