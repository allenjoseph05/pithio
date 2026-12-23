use super::{psql_count_re, tree_re};
use crate::formats::text;
use regex::Regex;
use std::sync::OnceLock;

re!(pw_node_re, r"^\s*- [a-z]+\b.*\[ref=[^\]]+\]");

re!(pw_wrap_re, r"^\s*- (generic|rowgroup|cell|group|none|presentation) \[ref=[^\]]+\]:?$");

re!(pw_punct_re, r#"^\s*- text: "[^A-Za-z0-9]*"$"#);

re!(
    pw_cursor_re,
    r"^(\s*- (link|button|checkbox|radio|tab|menuitem|option|combobox|textbox|switch|searchbox)\b.*?) \[cursor=pointer\]"
);

re!(dt_node_re, r"^\s*uid=\S+ ");

re!(dt_punct_re, r#"^\s*uid=\S+ "[^A-Za-z0-9]*"$"#);

/// Playwright `browser_snapshot` / DevTools `take_snapshot`. Removed: nameless layout wrappers (generic, rowgroup,
/// cell, group with only a ref; their children move up one level), punctuation-only text nodes, and
/// `[cursor=pointer]` on roles that are clickable by definition (link, button, ...). Every named node, its ref, every
/// URL, and every wrapper with a name or another attribute stay; rows, lists and tables keep their structure.
pub fn a11y(text: &str) -> Option<(String, String)> {
    let lines: Vec<&str> = text.split('\n').collect();
    let pw = lines.iter().filter(|l| pw_node_re().is_match(l)).count() >= 20;
    let dt = !pw && lines.iter().filter(|l| dt_node_re().is_match(l)).count() >= 20;
    if !pw && !dt {
        return None;
    }
    let (mut out, mut wraps, mut puncts, mut cursors): (Vec<String>, usize, usize, usize) = (Vec::new(), 0, 0, 0);
    let mut dropped: Vec<usize> = Vec::new();
    for &l in &lines {
        let ind = l.len() - l.trim_start().len();
        if pw {
            while dropped.last().is_some_and(|&d| ind <= d && !l.trim().is_empty()) {
                dropped.pop();
            }
            if pw_wrap_re().is_match(l) {
                dropped.push(ind);
                wraps += 1;
                continue;
            }
            if pw_punct_re().is_match(l) {
                puncts += 1;
                continue;
            }
            let mut s = l.to_string();
            if pw_cursor_re().is_match(&s) {
                s = pw_cursor_re().replace(&s, "$1").into_owned();
                cursors += 1;
            }
            let shift = 2 * dropped.len();
            out.push(if s.trim().is_empty() || ind < shift {
                s
            } else {
                format!("{}{}", " ".repeat(ind - shift), s.trim_start())
            });
        } else if dt_punct_re().is_match(l) {
            puncts += 1;
        } else {
            out.push(l.to_string());
        }
    }
    if wraps + puncts + cursors == 0 {
        return None;
    }
    let mut parts = Vec::new();
    if wraps > 0 {
        parts.push(format!("{wraps} nameless layout wrappers (generic / rowgroup / cell / group with only a ref) removed, their children moved up one level"));
    }
    if puncts > 0 {
        parts.push(format!("{puncts} punctuation-only text nodes removed"));
    }
    if cursors > 0 {
        parts.push(format!(
            "'[cursor=pointer]' dropped on {} (clickable by role)",
            text::count(cursors, "link / button")
        ));
    }
    Some((out.join("\n"), format!("{}; every named node, its ref and every URL kept", parts.join("; "))))
}

re!(psql_rule_re, r"^-+(\+-+)*$");

/// psql's aligned output pads every cell to its column's width. Each table (header, ----+---- rule, rows, "(N
/// rows)") is written with its cells trimmed and ` | ` between them: every row and value stays, only the padding
/// goes. Other lines (notices, errors, \d footers) stay as they are.
pub fn psql(text: &str) -> Option<(String, String)> {
    let lines: Vec<&str> = text.split('\n').collect();
    let mut out: Vec<String> = Vec::new();
    let (mut rows, mut tables) = (0usize, 0usize);
    let mut i = 0;
    while i < lines.len() {
        if i + 1 < lines.len()
            && psql_rule_re().is_match(lines[i + 1].trim())
            && lines[i].contains(" | ") == lines[i + 1].contains('+')
            && lines[i].matches(" | ").count() == lines[i + 1].matches('+').count()
            && !lines[i].trim().is_empty()
        {
            let cols = lines[i].matches(" | ").count() + 1;
            let trim = |l: &str| l.split(" | ").map(|c| c.trim()).collect::<Vec<_>>().join(" | ");
            out.push(trim(lines[i]));
            out.push("-".repeat(3));
            let mut j = i + 2;
            while j < lines.len()
                && !psql_count_re().is_match(lines[j].trim())
                && !lines[j].trim().is_empty()
                && lines[j].matches(" | ").count() + 1 >= cols.min(1)
            {
                out.push(trim(lines[j]));
                rows += 1;
                j += 1;
            }
            tables += 1;
            i = j;
            continue;
        }
        out.push(lines[i].to_string());
        i += 1;
    }
    if tables == 0 || rows == 0 {
        return None;
    }
    Some((
        out.join("\n"),
        format!(
            "psql table{}: alignment padding removed ({rows} rows, every row and value kept)",
            if tables > 1 { "s" } else { "" }
        ),
    ))
}

re!(bare_file_re, r"^\.?[\w@+~-][\w.@+~-]*$");

re!(
    path_line_re,
    concat!(
        r"^(?:(?:[A-Za-z]:|\.{1,2})?[\\/](?:[\w.@+~()\[\]{}$#=%,&'! -]+[\\/])*|(?:[\w.@+~()\[\]{}$#=%,&'!-]+[\\/])+)",
        r"[\w.@+~()\[\]{}$#=%,&'! -]*[\w.@+~()\[\]{}$#=%,&'!-][\\/]?$"
    )
);

const PATHS_AT_LEAST: usize = 12;

/// A list of paths, one per line (12+ of them, 80 % of the non-blank lines): the folder shared by all is written once,
/// and each run of entries in one folder becomes the folder followed by its entries, indented. The few other lines
/// (a heading, an error, an exit code) stay as they are. Lossless: every path is the root + its folder + its entry;
/// order is kept, and the view is decoded and compared before it is used.
pub fn paths(text: &str) -> Option<(String, String)> {
    let body = text.trim_end_matches('\n');
    let lines: Vec<&str> = body.split('\n').collect();
    let is_path = |l: &str| path_line_re().is_match(l);
    let hits: Vec<&str> = lines.iter().copied().filter(|l| is_path(l)).collect();
    let filled = lines.iter().filter(|l| !l.trim().is_empty()).count();
    if hits.len() < PATHS_AT_LEAST || hits.len() * 10 < filled * 8 {
        return None;
    }
    let sep = if hits.iter().filter(|l| l.contains('\\')).count() > hits.len() / 2 { '\\' } else { '/' };
    let split = |p: &str| -> usize { p.strip_suffix(sep).unwrap_or(p).rfind(sep).map_or(0, |i| i + 1) };
    let top = format!("{}{sep}", hits[0].strip_suffix(sep).unwrap_or(hits[0]));
    let top = hits[1..].iter().all(|p| p.starts_with(&top)).then_some(top);
    let bare = |l: &str| !is_path(l) && bare_file_re().is_match(l);
    let mut root = match &top {
        Some(t) => t.clone(),
        None if lines.iter().any(|l| bare(l)) => String::new(),
        None => hits[0][..split(hits[0])].to_string(),
    };
    for p in &hits[top.is_some() as usize..] {
        while !p[..split(p)].starts_with(&root) {
            root.pop();
            root.truncate(split(&root));
        }
    }
    let mut out: Vec<String> = Vec::with_capacity(lines.len() + 8);
    if !root.is_empty() {
        out.push(format!("{root}  (every path below starts here)"));
    }
    let mut cur: Option<&str> = None;
    let mut others = 0usize;
    for &l in &lines {
        let (folder, entry) = if l == root && l.ends_with(sep) {
            ("", ".")
        } else if bare(l) && root.is_empty() {
            ("", l)
        } else if is_path(l) && l.starts_with(&root) {
            l[root.len()..].split_at(split(l) - root.len())
        } else {
            out.push(l.to_string());
            others += !l.trim().is_empty() as usize;
            cur = None;
            continue;
        };
        if cur != Some(folder) {
            out.push(if folder.is_empty() { "./".to_string() } else { folder.to_string() });
            cur = Some(folder);
        }
        out.push(format!("  {entry}"));
    }
    let view = out.join("\n");
    if crate::audit::contract::ungroup_paths(&view).as_deref() != Some(body) {
        return None;
    }
    let note = format!(
        "{} paths grouped by folder{}; every path = {}folder + entry, order kept{}{}",
        filled - others,
        if root.is_empty() { "" } else { " under one shared root" },
        if root.is_empty() { "" } else { "root + " },
        if others > 0 { "; other lines as they were" } else { "" },
        if text.ends_with('\n') { "; trailing line ending omitted" } else { "" }
    );
    Some((view, note))
}

/// Replace the drawing in front of each item by indentation (two columns = one space); items verbatim.
pub fn tree(text: &str) -> Option<(String, String)> {
    let mut out: Vec<String> = Vec::new();
    let mut n = 0usize;
    for l in text.split('\n') {
        match tree_re().captures(l) {
            Some(m) if !m[3].is_empty() => {
                out.push(format!("{}- {}", " ".repeat(m[1].chars().count() / 2), &m[3]));
                n += 1;
            }
            _ => out.push(l.to_string()),
        }
    }
    if n == 0 {
        return None;
    }
    Some((out.join("\n"), format!("tree drawing replaced by indentation on {n} lines (depth kept: one space per level of the original drawing); every item kept verbatim")))
}

/// A tree too long to show in full: every top-level item verbatim, each followed by the line range of the items nested
/// under it; lines outside the drawing are kept. Returns the body, the items shown and the nested items left out.
pub fn tree_outline(text: &str) -> Option<(String, usize, usize)> {
    let depth = |l: &str| tree_re().captures(l).filter(|m| !m[3].is_empty()).map(|m| m[1].chars().count());
    let top = text.split('\n').filter_map(depth).min()?;
    let mut out: Vec<String> = Vec::new();
    let (mut shown, mut hidden) = (0usize, 0usize);
    let mut open: Option<(usize, usize, usize, usize)> = None;
    let close = |out: &mut Vec<String>, open: Option<(usize, usize, usize, usize)>| {
        if let Some((at, first, last, n)) = open.filter(|o| o.3 > 0) {
            let at_lines = if first == last { format!("line {first}") } else { format!("lines {first}-{last}") };
            out[at].push_str(&format!("  ({at_lines}: {n} nested)"));
        }
    };
    for (i, l) in text.split('\n').enumerate() {
        match (tree_re().captures(l).filter(|m| !m[3].is_empty()), depth(l)) {
            (Some(m), Some(d)) if d == top => {
                close(&mut out, open);
                out.push(format!("- {}", &m[3]));
                open = Some((out.len() - 1, i + 2, i + 1, 0));
                shown += 1;
            }
            (Some(_), Some(_)) => {
                hidden += 1;
                if let Some(o) = open.as_mut() {
                    o.2 = i + 1;
                    o.3 += 1;
                }
            }
            _ if open.is_some() && !l.trim().is_empty() && l.trim().chars().all(|c| "│|`".contains(c)) => {}
            _ => {
                close(&mut out, open.take());
                out.push(l.to_string());
            }
        }
    }
    close(&mut out, open);
    (hidden > 0).then(|| (out.join("\n"), shown, hidden))
}

pub(super) fn common_dir(paths: &[&str]) -> String {
    if paths.len() < 2 {
        return String::new();
    }
    let sep = if paths[0].contains('\\') { "\\" } else { "/" };
    let parts: Vec<Vec<&str>> = paths
        .iter()
        .map(|p| {
            let mut v: Vec<&str> = p.split(sep).collect();
            v.pop();
            v
        })
        .collect();
    let width = parts.iter().map(Vec::len).min().unwrap_or(0);
    let mut common = Vec::new();
    for c in 0..width {
        if parts.iter().all(|p| p[c] == parts[0][c]) {
            common.push(parts[0][c]);
        } else {
            break;
        }
    }
    if common.is_empty() {
        String::new()
    } else {
        common.join(sep) + sep
    }
}
