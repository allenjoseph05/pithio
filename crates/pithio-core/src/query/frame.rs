//! Frames: tables built from a tool output, every row with its address in the original.
//!
//! JSON (lists of records or values, lists nested in records, keyed collections), JSON Lines, and delimited tables
//! (comma, tab, semicolon, pipe; psql and Markdown tables included). A frame is `exact` when every value in it is the
//! value at its address; otherwise it says why not, and every answer from it repeats that.

use crate::formats::json::{self, Val};
use indexmap::IndexMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ty {
    Number,
    Bool,
    Text,
}

impl Ty {
    pub fn word(self) -> &'static str {
        match self {
            Ty::Number => "number",
            Ty::Bool => "bool",
            Ty::Text => "text",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Cell {
    Null,
    Int(i64),
    Real(f64),
    Bool(bool),
    Text(String),
}

#[derive(Debug, Clone)]
pub struct Column {
    pub name: String,
    pub ty: Ty,
    /// Computed from the row (a log line's kind, level, problem), not text of the original: not round-trip checked.
    pub derived: bool,
}

#[derive(Debug, Clone)]
pub struct Frame {
    pub name: String,
    pub columns: Vec<Column>,
    pub rows: Vec<Vec<Cell>>,
    pub addresses: Vec<String>,
    /// None when exact; otherwise what was not kept exactly.
    pub partial: Option<String>,
    /// The builder: json, json-lines, delimited, aligned, field-lines (or test).
    pub source: &'static str,
}

const MAX_DEPTH: usize = 8;
const MAX_COLUMNS: usize = 1000;
/// Tables are built from outputs up to this size (memory: a parse and the table, a few times the text).
pub const MAX_BYTES: usize = 16_000_000;
/// The hook's note offers a query only for outputs up to this size (building the table costs time on every output).
pub const HINT_MAX_BYTES: usize = 4_000_000;

/// The frames of an output, the main one first; Err with the reason when the output has no table form.
pub fn frames_for(text: &str) -> Result<Vec<Frame>, String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if text.len() > MAX_BYTES {
        return Err(format!(
            "this output is {} MB, over the {} MB tables are built from; use pithio more --grep",
            text.len() / 1_000_000,
            MAX_BYTES / 1_000_000
        ));
    }
    let mut frames = build(text)?;
    let lines: Vec<&str> = text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect();
    let json_root = frames.iter().any(|f| f.addresses.first().is_some_and(|a| a.starts_with('$')));
    let root = if json_root { json::loads(text.trim()).ok() } else { None };
    for f in &mut frames {
        mark(f, check(f, &lines, root.as_ref(), usize::MAX));
    }
    Ok(frames)
}

fn build(text: &str) -> Result<Vec<Frame>, String> {
    let t = text.trim();
    if t.starts_with('{') || t.starts_with('[') {
        if let Ok(v) = json::loads(t) {
            let f = from_json(&v);
            return if f.is_empty() { Err("the JSON holds no list of records or values".into()) } else { Ok(f) };
        }
        if let Some(f) = from_json_lines(t) {
            return Ok(f);
        }
    }
    if let Some(f) = from_ci_log(text) {
        return Ok(vec![f]);
    }
    if crate::detect::search::is_search(text) {
        if let Some(f) = from_search(text) {
            return Ok(vec![f]);
        }
    }
    let shape = crate::detect::detect(text);
    if shape == "config" {
        if let Some(k) = crate::detect::structure::kind(text).filter(|k| *k != "markdown") {
            if let Some(f) = crate::query::cfgframe::from_config(text, k) {
                return Ok(vec![f]);
            }
        }
    }
    if let Some(f) = from_aligned(text) {
        return Ok(vec![f]);
    }
    if let Some(f) = from_field_lines(text) {
        return Ok(vec![f]);
    }
    let piped =
        text.lines().take(5).any(|l| is_rule(l) && l.contains(['-', '=']) && (l.contains('+') || l.contains('|')));
    if shape == "table" || piped {
        if let Some(f) = from_delimited(text) {
            return Ok(vec![f]);
        }
    }
    if shape == "prose" {
        if let Some(f) = from_document(text) {
            return Ok(vec![f]);
        }
    }
    if shape == "logs" {
        if let Some(f) = from_log(text) {
            return Ok(vec![f]);
        }
    }
    Err("this output has no table form (JSON, JSON Lines, a delimited or aligned table, field lines, a log); use pithio more --grep".into())
}

#[derive(Default)]
struct Builder {
    names: IndexMap<String, usize>,
    rows: Vec<IndexMap<String, Val>>,
    addresses: Vec<String>,
    problems: Vec<String>,
}

fn add_list(
    out: &mut IndexMap<String, Builder>,
    pattern: &str,
    items: &[Val],
    addr: &dyn Fn(usize) -> String,
    depth: usize,
) {
    if depth > MAX_DEPTH || items.is_empty() {
        return;
    }
    for (i, item) in items.iter().enumerate() {
        let a = addr(i);
        let mut row = IndexMap::new();
        let mut problems = Vec::new();
        match item {
            Val::Dict(d) => flatten(d, "", &a, pattern, &mut row, &mut problems, out, depth),
            other => {
                row.insert("value".to_string(), other.clone());
                if let Val::List(inner) = other {
                    let p = format!("{pattern}[*]");
                    let a2 = a.clone();
                    add_list(out, &p, inner, &move |k| step(&a2, &format!("[{k}]")), depth + 1);
                }
            }
        }
        let b = out.entry(pattern.to_string()).or_default();
        for k in row.keys() {
            let n = b.names.len();
            b.names.entry(k.clone()).or_insert(n);
        }
        b.rows.push(row);
        b.addresses.push(a);
        b.problems.extend(problems);
    }
}

#[allow(clippy::too_many_arguments)]
fn flatten(
    d: &IndexMap<String, Val>,
    prefix: &str,
    addr: &str,
    pattern: &str,
    row: &mut IndexMap<String, Val>,
    problems: &mut Vec<String>,
    out: &mut IndexMap<String, Builder>,
    depth: usize,
) {
    for (k, v) in d {
        let name = join_name(prefix, k);
        match v {
            Val::Dict(inner) if !inner.is_empty() && depth < MAX_DEPTH => {
                flatten(inner, &name, addr, pattern, row, problems, out, depth + 1)
            }
            _ => {
                if let Val::List(items) = v {
                    let p = format!("{pattern}[*]{}", dotted(&name));
                    let a = step(addr, &dotted(&name));
                    add_list(out, &p, items, &move |i| format!("{a}[{i}]"), depth + 1);
                }
                if row.contains_key(&name) {
                    problems.push(format!("two fields named {name} at {addr}"));
                } else {
                    row.insert(name, v.clone());
                }
            }
        }
    }
}

fn step(addr: &str, s: &str) -> String {
    if addr.starts_with("line ") && addr.contains(' ') && !addr.contains(" $") {
        format!("{addr} ${s}")
    } else {
        format!("{addr}{s}")
    }
}

fn find_lists(v: &Val, path: &str, out: &mut IndexMap<String, Builder>, depth: usize) {
    if depth > 3 {
        return;
    }
    match v {
        Val::List(items) => {
            let p = path.to_string();
            add_list(out, path, items, &move |i| format!("{p}[{i}]"), depth);
        }
        Val::Dict(d) => {
            if d.len() >= 3 && d.values().all(|x| matches!(x, Val::Dict(_))) {
                let items: Vec<Val> = d
                    .iter()
                    .map(|(k, x)| {
                        let mut m = IndexMap::new();
                        m.insert("key".to_string(), Val::Str(k.clone()));
                        if let Val::Dict(inner) = x {
                            for (a, b) in inner {
                                if a != "key" {
                                    m.insert(a.clone(), b.clone());
                                }
                            }
                        }
                        Val::Dict(m)
                    })
                    .collect();
                let keys: Vec<String> = d.keys().cloned().collect();
                let p = path.to_string();
                add_list(out, &format!("{path}.*"), &items, &move |i| format!("{p}{}", key_path(&keys[i])), depth);
                return;
            }
            for (k, x) in d {
                if matches!(x, Val::List(_) | Val::Dict(_)) {
                    find_lists(x, &format!("{path}{}", key_path(k)), out, depth + 1);
                }
            }
        }
        _ => {}
    }
}

fn key_path(k: &str) -> String {
    if !k.is_empty() && k.chars().all(|c| c.is_alphanumeric() || c == '_') {
        format!(".{k}")
    } else {
        format!("[{}]", json::dumps(&Val::Str(k.to_string()), true))
    }
}

pub fn from_json(v: &Val) -> Vec<Frame> {
    let mut out = IndexMap::new();
    find_lists(v, "$", &mut out, 0);
    let mut frames: Vec<Frame> = out.into_iter().filter_map(|(name, b)| finish(name, b)).collect();
    if let Some(i) = frames
        .iter()
        .enumerate()
        .filter(|(_, f)| !f.name.contains("[*]"))
        .max_by_key(|(i, f)| (f.name == "$", f.rows.len(), std::cmp::Reverse(*i)))
        .map(|(i, _)| i)
    {
        let main = frames.remove(i);
        frames.insert(0, main);
    }
    frames
}

fn from_json_lines(t: &str) -> Option<Vec<Frame>> {
    let lines: Vec<(usize, &str)> = t.lines().enumerate().filter(|(_, l)| !l.trim().is_empty()).collect();
    if lines.len() < 2 {
        return None;
    }
    let mut items = Vec::with_capacity(lines.len());
    for (_, l) in &lines {
        match json::loads(l.trim()) {
            Ok(v @ Val::Dict(_)) => items.push(v),
            _ => return None,
        }
    }
    let nums: Vec<usize> = lines.iter().map(|(i, _)| i + 1).collect();
    let mut out = IndexMap::new();
    add_list(&mut out, "$", &items, &move |i| format!("line {}", nums[i]), 0);
    let frames: Vec<Frame> =
        out.into_iter().filter_map(|(name, b)| finish(name, b)).map(|f| Frame { source: "json-lines", ..f }).collect();
    (!frames.is_empty()).then_some(frames)
}

fn finish(name: String, b: Builder) -> Option<Frame> {
    if b.rows.is_empty() || b.names.is_empty() {
        return None;
    }
    let mut problems = b.problems;
    let mut names: Vec<String> = b.names.keys().cloned().collect();
    if names.len() > MAX_COLUMNS {
        problems.push(format!("{} fields; the first {MAX_COLUMNS} kept", names.len()));
        names.truncate(MAX_COLUMNS);
    }
    let mut columns = Vec::with_capacity(names.len());
    let mut cols: Vec<Vec<Cell>> = Vec::with_capacity(names.len());
    let sorted: Vec<Vec<&str>> = b
        .rows
        .iter()
        .map(|r| {
            let mut k: Vec<&str> = r.keys().map(String::as_str).collect();
            k.sort_unstable();
            k
        })
        .collect();
    for n in &names {
        let prefix = n.as_str();
        let (dot, bracket) = (format!("{n}."), format!("{n}["));
        let rebuilt: Vec<Option<Val>> = b
            .rows
            .iter()
            .zip(&sorted)
            .map(|(r, keys)| {
                let has = |p: &str| keys.get(keys.partition_point(|k| *k < p)).is_some_and(|k| k.starts_with(p));
                if r.contains_key(n) || !(has(&dot) || has(&bracket)) {
                    None
                } else {
                    unflatten(r, prefix)
                }
            })
            .collect();
        let vals: Vec<Option<&Val>> = b.rows.iter().zip(&rebuilt).map(|(r, x)| r.get(n).or(x.as_ref())).collect();
        let present = vals.iter().flatten().filter(|v| !matches!(v, Val::Null));
        let mut all_bool = true;
        let mut all_num = true;
        let mut any = false;
        for v in present {
            any = true;
            all_bool &= matches!(v, Val::Bool(_));
            all_num &= match v {
                Val::Int(s) => s.parse::<i64>().is_ok(),
                Val::Float(f) => f.is_finite(),
                _ => false,
            };
        }
        let ty = if any && all_bool {
            Ty::Bool
        } else if any && all_num {
            Ty::Number
        } else {
            Ty::Text
        };
        let cells = vals.into_iter().map(|v| val_cell(v, ty)).collect();
        columns.push(Column { name: n.clone(), ty, derived: false });
        cols.push(cells);
    }
    let rows = (0..b.rows.len()).map(|i| cols.iter().map(|c| c[i].clone()).collect()).collect();
    Some(Frame { name, columns, rows, addresses: b.addresses, partial: summarise(problems), source: "json" })
}

fn unflatten(r: &IndexMap<String, Val>, prefix: &str) -> Option<Val> {
    let mut root: IndexMap<String, Val> = IndexMap::new();
    let mut any = false;
    for (k, v) in r {
        let Some(rest) = k.strip_prefix(prefix).filter(|x| x.starts_with('.') || x.starts_with('[')) else { continue };
        let parts = name_steps(rest.strip_prefix('.').unwrap_or(rest))?;
        any = true;
        let mut d = &mut root;
        for p in &parts[..parts.len() - 1] {
            let e = d.entry(p.clone()).or_insert_with(|| Val::Dict(IndexMap::new()));
            let Val::Dict(inner) = e else { return None };
            d = inner;
        }
        d.insert(parts[parts.len() - 1].clone(), v.clone());
    }
    any.then_some(Val::Dict(root))
}

fn key_segment(k: &str) -> String {
    if k.is_empty() || k.contains(['.', '[', ']', '"']) {
        format!("[{}]", json::dumps(&Val::Str(k.to_string()), true))
    } else {
        k.to_string()
    }
}

fn join_name(prefix: &str, k: &str) -> String {
    let seg = key_segment(k);
    if prefix.is_empty() {
        seg
    } else if seg.starts_with('[') {
        format!("{prefix}{seg}")
    } else {
        format!("{prefix}.{seg}")
    }
}

fn dotted(name: &str) -> String {
    if name.starts_with('[') {
        name.to_string()
    } else {
        format!(".{name}")
    }
}

fn name_steps(name: &str) -> Option<Vec<String>> {
    path_steps(&format!("${}", dotted(name)))?.into_iter().map(|s| s.ok()).collect()
}

fn val_cell(v: Option<&Val>, ty: Ty) -> Cell {
    match v {
        None | Some(Val::Null) => Cell::Null,
        Some(Val::Bool(x)) if ty == Ty::Bool => Cell::Bool(*x),
        Some(Val::Int(s)) if ty == Ty::Number => Cell::Int(s.parse().unwrap_or(0)),
        Some(Val::Float(f)) if ty == Ty::Number => Cell::Real(*f),
        Some(Val::Str(s)) => Cell::Text(s.clone()),
        Some(other) => Cell::Text(json::dumps(other, true)),
    }
}

fn summarise(problems: Vec<String>) -> Option<String> {
    if problems.is_empty() {
        return None;
    }
    let n = problems.len();
    let mut s = problems.into_iter().take(3).collect::<Vec<_>>().join("; ");
    if n > 3 {
        s += &format!("; and {} more", n - 3);
    }
    Some(s)
}

fn is_rule(line: &str) -> bool {
    let t = line.trim();
    !t.is_empty() && t.chars().all(|c| matches!(c, '-' | '+' | '|' | '=' | ':' | ' '))
}

fn is_row_count(line: &str) -> bool {
    let t = line.trim();
    t.starts_with('(') && t.ends_with(')') && t.contains("row")
}

/// A delimited table: the first record names the columns.
pub fn from_delimited(text: &str) -> Option<Frame> {
    let lines: Vec<&str> = text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect();
    let body: Vec<&str> =
        lines.iter().copied().filter(|l| !l.trim().is_empty() && !is_rule(l) && !is_row_count(l)).collect();
    if body.len() < 2 {
        return None;
    }
    let mut best: Option<(char, usize, usize)> = None;
    for d in [',', '\t', ';', '|'] {
        let (count, n) = crate::formats::csv::usual_count(&body, d);
        if count >= 1 && n * 10 >= body.len() * 9 && best.is_none_or(|(_, c, m)| (n, count) > (m, c)) {
            best = Some((d, count, n));
        }
    }
    let delim = match best {
        Some((d, _, _)) => d,
        None => crate::detect::quoted_records(&lines)?,
    };
    let pipe = delim == '|';
    let mut records: Vec<(usize, usize, Vec<String>)> = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let l = lines[i];
        if l.trim().is_empty() || is_rule(l) || is_row_count(l) {
            i += 1;
            continue;
        }
        let start = i;
        let mut chunk = l.to_string();
        while !pipe && crate::formats::csv::raw_fields(&chunk, delim).is_none() && i + 1 < lines.len() {
            i += 1;
            chunk.push('\n');
            chunk.push_str(lines[i]);
        }
        let fields = if pipe {
            let t = chunk.trim();
            let t = t.strip_prefix('|').unwrap_or(t);
            let t = t.strip_suffix('|').unwrap_or(t);
            t.split('|').map(|f| f.trim().to_string()).collect()
        } else {
            match crate::formats::csv::read(&chunk, delim) {
                Ok(mut r) if r.len() == 1 => r.remove(0),
                _ => return None,
            }
        };
        records.push((start + 1, i + 1, fields));
        i += 1;
    }
    let (_, _, header) = records.first()?.clone();
    if header.iter().all(|h| h.trim().is_empty()) {
        return None;
    }
    if header.len() > MAX_COLUMNS {
        return None;
    }
    let headed = has_header(&header, &records[1..]);
    let names = if headed { unique_names(&header) } else { (1..=header.len()).map(|k| format!("f{k}")).collect() };
    let mut problems = Vec::new();
    let mut raw: Vec<Vec<String>> = Vec::new();
    let mut addresses = Vec::new();
    let mut bad = Vec::new();
    for (a, b, f) in records.into_iter().skip(if headed { 1 } else { 0 }) {
        if f.len() != names.len() {
            bad.push(a);
            continue;
        }
        raw.push(f);
        addresses.push(if a == b { format!("line {a}") } else { format!("lines {a}-{b}") });
    }
    if raw.is_empty() {
        return None;
    }
    if !bad.is_empty() {
        let shown: Vec<String> = bad.iter().take(5).map(|n| n.to_string()).collect();
        problems.push(format!(
            "{} lines with another number of fields left out (line {})",
            bad.len(),
            shown.join(", ")
        ));
    }
    Some(typed(names, raw, addresses, problems))
}

fn typed(names: Vec<String>, raw: Vec<Vec<String>>, addresses: Vec<String>, problems: Vec<String>) -> Frame {
    let int = crate::formats::patterns::json_integer();
    let real = crate::formats::patterns::json_number();
    let mut columns = Vec::new();
    let mut cols: Vec<Vec<Cell>> = Vec::new();
    for k in 0..names.len() {
        let vals: Vec<&str> = raw.iter().map(|r| r[k].as_str()).collect();
        let present: Vec<&str> = vals.iter().copied().filter(|v| !v.is_empty()).collect();
        let numeric = !present.is_empty()
            && present.iter().all(|v| {
                (int.is_match(v) && v.parse::<i64>().is_ok())
                    || (real.is_match(v) && v.parse::<f64>().is_ok_and(f64::is_finite))
            });
        let ty = if numeric { Ty::Number } else { Ty::Text };
        cols.push(
            vals.iter()
                .map(|v| {
                    if v.is_empty() {
                        Cell::Null
                    } else if numeric {
                        v.parse::<i64>().map(Cell::Int).unwrap_or_else(|_| Cell::Real(v.parse().unwrap_or(0.0)))
                    } else {
                        Cell::Text(v.to_string())
                    }
                })
                .collect(),
        );
        columns.push(Column { name: names[k].clone(), ty, derived: false });
    }
    let rows = (0..raw.len()).map(|i| cols.iter().map(|c| c[i].clone()).collect()).collect();
    Frame { name: "$".into(), columns, rows, addresses, partial: summarise(problems), source: "delimited" }
}

fn plain_number(v: &str) -> bool {
    let real = crate::formats::patterns::json_number();
    real.is_match(v) && v.parse::<f64>().is_ok_and(f64::is_finite)
}

fn has_header(first: &[String], rest: &[(usize, usize, Vec<String>)]) -> bool {
    let body: Vec<&Vec<String>> = rest.iter().map(|(_, _, f)| f).filter(|f| f.len() == first.len()).collect();
    if body.is_empty() {
        return true;
    }
    let col = |k: usize| body.iter().map(move |r| r[k].as_str()).filter(|v| !v.is_empty());
    let numeric_word = (0..first.len()).any(|k| {
        let h = first[k].trim();
        !h.is_empty() && !plain_number(h) && col(k).count() > 0 && col(k).all(plain_number)
    });
    if numeric_word {
        return true;
    }
    let distinct: std::collections::HashSet<&str> = first.iter().map(|h| h.trim()).collect();
    distinct.len() == first.len()
        && first.iter().enumerate().all(|(k, h)| {
            let h = h.trim();
            !h.is_empty() && !plain_number(h) && !col(k).any(|v| v.trim() == h)
        })
}

fn unique_names(header: &[String]) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for (k, h) in header.iter().enumerate() {
        let base = if h.trim().is_empty() { format!("column{}", k + 1) } else { h.trim().to_string() };
        let mut name = base.clone();
        let mut n = 2;
        while names.contains(&name) {
            name = format!("{base}_{n}");
            n += 1;
        }
        names.push(name);
    }
    names
}

/// A space-aligned table (`kubectl get`, `docker ps`, `ps`, PowerShell tables): the parser the compressor uses,
/// which splits every line at the same edges with nothing but padding lost.
pub fn from_aligned(text: &str) -> Option<Frame> {
    let (_, _, header, rows) = crate::pipeline::aligned_rows(text)?;
    let names = unique_names(&header);
    let addresses = rows.iter().map(|(i, _)| format!("line {}", i + 1)).collect();
    let raw = rows.into_iter().map(|(_, r)| r).collect();
    Some(Frame { source: "aligned", ..typed(names, raw, addresses, Vec::new()) })
}

/// Search results (`grep -rn`, `git grep -n`, `rg -n`), with the compressor's parser: a row per result line, `file`,
/// `line` (in that file), `match` (false for a context line), `text`. `--` separators are not rows.
pub fn from_search(text: &str) -> Option<Frame> {
    let lines: Vec<&str> = text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect();
    let mut rows = Vec::new();
    let mut addresses = Vec::new();
    let mut other = 0usize;
    for (i, l) in lines.iter().enumerate() {
        if l.trim().is_empty() || *l == "--" {
            continue;
        }
        static BARE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        let bare = BARE.get_or_init(|| regex::Regex::new(r"^([\w.+-]+)([:-])(\d+)([:-])(.*)$").unwrap());
        let parsed = crate::detect::search::parse(l).or_else(|| {
            bare.captures(l).filter(|c| c[2] == c[4]).map(|c| {
                let (p, n, r) = (c.get(1).unwrap(), c.get(3).unwrap(), c.get(5).unwrap());
                (&l[p.range()], &l[n.range()], if &c[2] == ":" { ':' } else { '-' }, &l[r.range()])
            })
        });
        match parsed {
            Some((path, num, sep, rest)) => {
                rows.push(vec![
                    Cell::Text(path.to_string()),
                    num.parse::<i64>().map(Cell::Int).unwrap_or(Cell::Null),
                    Cell::Bool(sep == ':'),
                    Cell::Text(rest.to_string()),
                ]);
                addresses.push(format!("line {}", i + 1));
            }
            None => other += 1,
        }
    }
    if rows.is_empty() {
        return None;
    }
    let col = |n: &str, ty, derived| Column { name: n.into(), ty, derived };
    let columns = vec![
        col("file", Ty::Text, false),
        col("line", Ty::Number, false),
        col("match", Ty::Bool, true),
        col("text", Ty::Text, false),
    ];
    let partial = (other > 0).then(|| format!("{other} lines that are not results left out"));
    Some(Frame { name: "$".into(), columns, rows, addresses, partial, source: "search" })
}

/// A document (what the compressor reads as prose: Markdown, plain text): a row per block, with the compressor's
/// block splitter: `section` (the heading path, `Install > Linux`), `kind` (heading, paragraph, list, code, table),
/// `line` and `last` (its lines), `words`, `text`. `text` is checked against the original; the rest is derived.
pub fn from_document(text: &str) -> Option<Frame> {
    let blocks = crate::select::prose::blocks(text);
    if blocks.len() < 3 {
        return None;
    }
    let mut path: Vec<(usize, String)> = Vec::new();
    let mut rows = Vec::with_capacity(blocks.len());
    let mut addresses = Vec::with_capacity(blocks.len());
    for b in &blocks {
        let first = b.lines[0].trim();
        let kind = if crate::select::prose::is_heading(b) {
            let (level, title) = if first.starts_with('#') {
                (first.chars().take_while(|c| *c == '#').count(), first.trim_start_matches('#').trim().to_string())
            } else if first.starts_with('=') {
                (1, first.trim_matches('=').trim().to_string())
            } else {
                let mark = b.lines.get(1).and_then(|l| l.trim().chars().next()).unwrap_or('-');
                (
                    match mark {
                        '=' => 1,
                        '-' => 2,
                        _ => 3,
                    },
                    first.to_string(),
                )
            };
            while path.last().is_some_and(|(l, _)| *l >= level) {
                path.pop();
            }
            path.push((level, title));
            "heading"
        } else if first.starts_with("```") || first.starts_with("~~~") {
            "code"
        } else if first.starts_with('|') {
            "table"
        } else if first.starts_with(['-', '*', '+']) && first.chars().nth(1) == Some(' ')
            || first.split_once(". ").is_some_and(|(n, _)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
        {
            "list"
        } else {
            "paragraph"
        };
        let section = path.iter().map(|(_, t)| t.as_str()).collect::<Vec<_>>().join(" > ");
        let body = b.lines.join("\n");
        rows.push(vec![
            if section.is_empty() { Cell::Null } else { Cell::Text(section) },
            Cell::Text(kind.into()),
            Cell::Int(b.first as i64),
            Cell::Int(b.last() as i64),
            Cell::Int(crate::formats::text::split_ws(&body).len() as i64),
            Cell::Text(body),
        ]);
        addresses.push(if b.first == b.last() {
            format!("line {}", b.first)
        } else {
            format!("lines {}-{}", b.first, b.last())
        });
    }
    let col = |n: &str, ty, derived| Column { name: n.into(), ty, derived };
    let columns = vec![
        col("section", Ty::Text, true),
        col("kind", Ty::Text, true),
        col("line", Ty::Number, true),
        col("last", Ty::Number, true),
        col("words", Ty::Number, true),
        col("text", Ty::Text, false),
    ];
    Some(Frame { name: "$".into(), columns, rows, addresses, partial: None, source: "document" })
}

/// A GitHub Actions log (`gh run view --log-failed`: `job<TAB>step<TAB>time text`), as the compressor's CI view reads
/// it: a row per non-blank line, `line`, `job`, `step`, `time`, `level`, `kind`, `problem`, `text` (the line's text
/// after the prefix). `job`, `step` and `text` are checked against the line.
pub fn from_ci_log(text: &str) -> Option<Frame> {
    if !crate::pipeline::ci_detect(text) {
        return None;
    }
    let gh = crate::pipeline::ci_re();
    let mut rows = Vec::new();
    let mut addresses = Vec::new();
    let (mut job, mut step) = (Cell::Null, Cell::Null);
    for (i, l) in text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).enumerate() {
        if l.trim().is_empty() {
            continue;
        }
        let Some(c) = gh.captures(l) else { continue };
        if let (Some(j), Some(s)) = (c.get(1), c.get(2)) {
            job = Cell::Text(j.as_str().to_string());
            step = Cell::Text(s.as_str().to_string());
        }
        let time = match (c.get(3), c.get(5)) {
            (Some(d), Some(m)) => Cell::Text(l[d.start()..m.start()].trim_end().to_string()),
            _ => Cell::Null,
        };
        let msg = c.get(5).map(|m| m.as_str()).unwrap_or("");
        let (_, level) = log_time_level(msg);
        rows.push(vec![
            Cell::Int(i as i64 + 1),
            job.clone(),
            step.clone(),
            time,
            level,
            Cell::Text(crate::pipeline::line_kind(msg)),
            Cell::Bool(crate::formats::patterns::problem_words().is_match(msg)),
            Cell::Text(msg.to_string()),
        ]);
        addresses.push(format!("line {}", i + 1));
    }
    if rows.len() < 20 {
        return None;
    }
    let col = |n: &str, ty, derived| Column { name: n.into(), ty, derived };
    let columns = vec![
        col("line", Ty::Number, true),
        col("job", Ty::Text, true),
        col("step", Ty::Text, true),
        col("time", Ty::Text, false),
        col("level", Ty::Text, true),
        col("kind", Ty::Text, true),
        col("problem", Ty::Bool, true),
        col("text", Ty::Text, false),
    ];
    Some(Frame { name: "$".into(), columns, rows, addresses, partial: None, source: "log" })
}

pub(crate) fn log_time_level(l: &str) -> (Cell, Cell) {
    static TIME: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let time = TIME.get_or_init(|| {
        regex::Regex::new(concat!(
            r"^[\s\[(<-]{0,3}(",
            r"\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2}:\d{2}(?:[.,]\d+)?(?:Z|[+-]\d{2}:?\d{2})?",
            r"|\d{4}/\d{2}/\d{2}[ -]\d{2}:\d{2}:\d{2}(?:[.,]\d+)?",
            r"|[A-Z][a-z]{2} +\d{1,2} \d{2}:\d{2}:\d{2}(?:[.,]\d+)?",
            r"|\d{2}/[A-Z][a-z]{2}/\d{4}:\d{2}:\d{2}:\d{2}(?: [+-]\d{4})?",
            r"|\d{8}[- ]\d{2}:\d{2}:\d{2}(?:[:.,]\d+)?",
            r"|\d{2}-\d{2} \d{2}:\d{2}:\d{2}(?:[.,]\d+)?",
            r"|\d{2}:\d{2}:\d{2}(?:[.,]\d+)?)"
        ))
        .unwrap()
    });
    const WORDS: [&str; 16] = [
        "trace", "debug", "dbg", "info", "notice", "warn", "warning", "error", "err", "fatal", "critical", "crit",
        "severe", "panic", "emerg", "alert",
    ];
    static LEVEL: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let level =
        LEVEL.get_or_init(|| {
            regex::Regex::new(concat!(
        r"\b(TRACE|DEBUG|DBG|INFO|NOTICE|WARN|WARNING|ERROR|ERR|FATAL|CRITICAL|CRIT|SEVERE|PANIC|EMERG|ALERT)\b",
        r"|(?i)[\[<(](trace|debug|dbg|info|notice|warn|warning|error|err|fatal|critical|crit|severe|panic)[\]>):]",
        r"|(?i)\blevel[=:]\s*\x22?(trace|debug|info|notice|warn|warning|error|err|fatal|critical|panic)\b")).unwrap()
        });
    let norm = |w: &str| match w.to_ascii_uppercase().as_str() {
        "TRACE" => "TRACE",
        "DEBUG" | "DBG" => "DEBUG",
        "INFO" | "NOTICE" => "INFO",
        "WARN" | "WARNING" => "WARN",
        "ERROR" | "ERR" => "ERROR",
        _ => "FATAL",
    };
    let head: String = l.chars().take(120).collect();
    let tm = time.captures(l).and_then(|c| c.get(1));
    let t = tm.map(|m| Cell::Text(m.as_str().to_string())).unwrap_or(Cell::Null);
    let after = tm.and_then(|m| {
        let rest = &l[m.end()..];
        let mut toks = rest
            .split(|c: char| c.is_whitespace() || matches!(c, ',' | '|' | '[' | ']' | '-'))
            .filter(|t| !t.is_empty());
        let first = toks.clone().next().map(|w| w.trim_end_matches(':').to_ascii_lowercase());
        if let Some(w) = first.filter(|w| WORDS.contains(&w.as_str())) {
            return Some(norm(&w));
        }
        let mut rest_toks = toks.by_ref().skip_while(|t| t.chars().all(|c| c.is_ascii_digit()));
        match (rest_toks.next(), rest_toks.next()) {
            (Some(one), Some(tag)) if one.len() == 1 && tag.ends_with(':') => match one {
                "V" => Some("TRACE"),
                "D" => Some("DEBUG"),
                "I" => Some("INFO"),
                "W" => Some("WARN"),
                "E" => Some("ERROR"),
                "F" => Some("FATAL"),
                _ => None,
            },
            _ => None,
        }
    });
    let lv = after
        .or_else(|| level.captures(&head).and_then(|c| c.get(1).or(c.get(2)).or(c.get(3))).map(|m| norm(m.as_str())))
        .map(|w| Cell::Text(w.into()))
        .unwrap_or(Cell::Null);
    (t, lv)
}

pub fn from_log(text: &str) -> Option<Frame> {
    let lines: Vec<&str> = text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect();
    let idx: Vec<usize> = (0..lines.len()).filter(|&i| !lines[i].trim().is_empty()).collect();
    if idx.len() < 20 {
        return None;
    }
    let mut rows = Vec::with_capacity(idx.len());
    let mut addresses = Vec::with_capacity(idx.len());
    for &i in &idx {
        let l = lines[i];
        let (t, lv) = log_time_level(l);
        rows.push(vec![
            Cell::Int(i as i64 + 1),
            t,
            lv,
            Cell::Text(crate::pipeline::line_kind(l)),
            Cell::Bool(crate::formats::patterns::problem_words().is_match(l)),
            Cell::Text(l.to_string()),
        ]);
        addresses.push(format!("line {}", i + 1));
    }
    let col = |n: &str, ty, derived| Column { name: n.into(), ty, derived };
    let columns = vec![
        col("line", Ty::Number, true),
        col("time", Ty::Text, false),
        col("level", Ty::Text, true),
        col("kind", Ty::Text, true),
        col("problem", Ty::Bool, true),
        col("text", Ty::Text, false),
    ];
    Some(Frame { name: "$".into(), columns, rows, addresses, partial: None, source: "log" })
}

/// Field lines (access logs, `ls -l`): the compressor's field splitter (quoted and bracketed fields kept whole). They
/// have no header, so columns are named by position (`f1`, `f2`, ...); lines with another number of fields are left
/// out and the frame says so.
pub fn from_field_lines(text: &str) -> Option<Frame> {
    let lines: Vec<&str> = text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect();
    let rows = crate::detect::fields::structured(&lines)?;
    let mut freq: IndexMap<usize, usize> = IndexMap::new();
    for r in rows.iter().flatten() {
        *freq.entry(r.len()).or_insert(0) += 1;
    }
    let (&width, _) = freq.iter().max_by_key(|(w, c)| (**c, **w))?;
    let mut raw = Vec::new();
    let mut addresses = Vec::new();
    let mut bad = Vec::new();
    for (i, r) in rows.iter().enumerate() {
        match r {
            Some(f) if f.len() == width => {
                raw.push(f.iter().map(|s| s.to_string()).collect());
                addresses.push(format!("line {}", i + 1));
            }
            Some(_) => bad.push(i + 1),
            None => {}
        }
    }
    let mut problems = Vec::new();
    if !bad.is_empty() {
        let shown: Vec<String> = bad.iter().take(5).map(|n| n.to_string()).collect();
        problems.push(format!(
            "{} lines with another number of fields left out (line {})",
            bad.len(),
            shown.join(", ")
        ));
    }
    let names = (1..=width).map(|k| format!("f{k}")).collect();
    Some(Frame { source: "field-lines", ..typed(names, raw, addresses, problems) })
}

#[cfg(test)]
fn verify(f: &mut Frame, text: &str) {
    let bad = mismatches(f, text, usize::MAX);
    mark(f, bad);
}

fn mark(f: &mut Frame, bad: Vec<(String, String, String, String)>) {
    if !bad.is_empty() {
        let why = format!("{} values not found again at their address (first at {})", bad.len(), bad[0].0);
        f.partial = Some(match f.partial.take() {
            Some(p) => format!("{p}; {why}"),
            None => why,
        });
    }
}

/// Up to `limit` values not found again: (address, column, the frame's value, what the original holds there).
pub fn mismatches(f: &Frame, text: &str, limit: usize) -> Vec<(String, String, String, String)> {
    let lines: Vec<&str> = text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect();
    let root =
        if f.addresses.first().is_some_and(|a| a.starts_with('$')) { json::loads(text.trim()).ok() } else { None };
    check(f, &lines, root.as_ref(), limit)
}

fn check(f: &Frame, lines: &[&str], root: Option<&Val>, limit: usize) -> Vec<(String, String, String, String)> {
    let mut out = Vec::new();
    let mut parsed: std::collections::HashMap<usize, Option<Val>> = std::collections::HashMap::new();
    for (r, addr) in f.rows.iter().zip(&f.addresses) {
        if out.len() >= limit {
            break;
        }
        let (line_no, path): (Option<usize>, Option<String>) = if addr.starts_with('$') {
            (None, Some(addr.clone()))
        } else if let Some(rest) = addr.strip_prefix("line ").filter(|_| f.source == "json-lines") {
            let (n, p) = rest.split_once(' ').map_or((rest, None), |(n, p)| (n, Some(p.to_string())));
            match n.parse::<usize>().ok().filter(|&n| n >= 1 && n <= lines.len()) {
                Some(n) => (Some(n), Some(p.unwrap_or_else(|| "$".into()))),
                None => (None, Some(String::new())),
            }
        } else {
            (None, None)
        };
        if let Some(n) = line_no {
            parsed.entry(n).or_insert_with(|| json::loads(lines[n - 1].trim()).ok());
        }
        if let Some(p) = path {
            let item_root = line_no.and_then(|n| parsed.get(&n)).and_then(|v| v.as_ref());
            let base = if line_no.is_some() { item_root } else { root };
            let at = base.and_then(|b| resolve_path(b, &p));
            for (c, cell) in f.columns.iter().zip(r) {
                let got = at.and_then(|item| {
                    if c.name == "key" && f.name.ends_with(".*") {
                        Some(Val::Str(last_key(&p)))
                    } else if c.name == "value" && !matches!(item, Val::Dict(_)) {
                        Some(item.clone())
                    } else {
                        field(item, &c.name).cloned()
                    }
                });
                let expect = val_cell(got.as_ref(), c.ty);
                if !same_cell(&expect, cell) {
                    let want = if at.is_none() { "(no such address)".to_string() } else { cell_text(&expect) };
                    out.push((addr.clone(), c.name.clone(), cell_text(cell), want));
                }
            }
            continue;
        }
        let Some((a, b)) = line_range(addr).filter(|&(a, b)| a >= 1 && a <= b && b <= lines.len()) else {
            out.push((addr.clone(), String::new(), String::new(), "(no such address)".into()));
            continue;
        };
        let block = lines[a - 1..b].join("\n");
        let mut flat_block: Option<String> = None;
        for (c, cell) in f.columns.iter().zip(r) {
            if !c.derived && !in_text(cell, &block, &mut flat_block) {
                out.push((addr.clone(), c.name.clone(), cell_text(cell), "(not in the line)".into()));
            }
        }
    }
    out
}

fn same_cell(a: &Cell, b: &Cell) -> bool {
    match (a, b) {
        (Cell::Real(x), Cell::Real(y)) => x == y || (x.is_nan() && y.is_nan()),
        _ => a == b,
    }
}

fn in_text(cell: &Cell, block: &str, flat_block: &mut Option<String>) -> bool {
    match cell {
        Cell::Null => true,
        Cell::Text(s) => {
            if block.contains(s.as_str()) || block.contains(&s.replace('"', "\"\"")) {
                return true;
            }
            let flat = |x: &str| x.replace("\\\n", " ").split_whitespace().collect::<Vec<_>>().join(" ");
            let enc = s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
            let esc = crate::formats::json::dumps(&crate::formats::json::Val::Str(s.clone()), true);
            let esc = &esc[1..esc.len() - 1];
            let fb = flat_block.get_or_insert_with(|| flat(block));
            block.contains(&enc)
                || block.contains(&enc.replace('"', "&quot;"))
                || block.contains(esc)
                || fb.contains(&flat(s))
                || fb.contains(&flat(&enc))
        }
        Cell::Bool(b) => block.contains(if *b { "true" } else { "false" }),
        Cell::Int(i) => block.contains(&i.to_string()),
        Cell::Real(x) => block
            .split(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | '-' | '+' | 'e' | 'E')))
            .any(|t| t.parse::<f64>().is_ok_and(|v| v == *x)),
    }
}

fn line_range(addr: &str) -> Option<(usize, usize)> {
    if let Some(n) = addr.strip_prefix("line ") {
        let n = n.parse().ok()?;
        return Some((n, n));
    }
    let (a, b) = addr.strip_prefix("lines ")?.split_once('-')?;
    Some((a.parse().ok()?, b.parse().ok()?))
}

fn path_steps(addr: &str) -> Option<Vec<Result<String, usize>>> {
    let b = addr.strip_prefix('$')?;
    let c: Vec<char> = b.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < c.len() {
        if c[i] == '.' {
            let st = i + 1;
            i = st;
            while i < c.len() && c[i] != '.' && c[i] != '[' {
                i += 1;
            }
            out.push(Ok(c[st..i].iter().collect()));
        } else if c[i] == '[' {
            let rest: String = c[i + 1..].iter().collect();
            if rest.starts_with('"') {
                let (v, used) = json::raw_decode(&rest, 0).ok()?;
                let Val::Str(k) = &v else { return None };
                out.push(Ok(k.clone()));
                i += 1 + rest[..used].chars().count() + 1;
            } else {
                let end = rest.find(']')?;
                out.push(Err(rest[..end].parse().ok()?));
                i += 1 + rest[..end].chars().count() + 1;
            }
        } else {
            return None;
        }
    }
    Some(out)
}

fn resolve_path<'a>(root: &'a Val, addr: &str) -> Option<&'a Val> {
    let mut v = root;
    for s in path_steps(addr)? {
        v = match (s, v) {
            (Ok(k), Val::Dict(d)) => d.get(&k)?,
            (Err(i), Val::List(l)) => l.get(i)?,
            _ => return None,
        };
    }
    Some(v)
}

fn last_key(addr: &str) -> String {
    match path_steps(addr).and_then(|s| s.last().cloned()) {
        Some(Ok(k)) => k,
        Some(Err(i)) => i.to_string(),
        None => String::new(),
    }
}

fn field<'a>(v: &'a Val, name: &str) -> Option<&'a Val> {
    let mut x = v;
    for k in name_steps(name)? {
        let Val::Dict(d) = x else { return None };
        x = d.get(&k)?;
    }
    Some(x)
}

/// Distinct non-null values in a column and one example.
pub fn column_stats(f: &Frame, k: usize) -> (usize, Option<String>) {
    let mut seen = std::collections::HashSet::new();
    let mut example = None;
    for r in &f.rows {
        let v = &r[k];
        if *v == Cell::Null {
            continue;
        }
        let s = cell_text(v);
        if example.is_none() {
            example = Some(s.clone());
        }
        seen.insert(s);
    }
    (seen.len(), example)
}

pub fn cell_text(c: &Cell) -> String {
    match c {
        Cell::Null => "NULL".into(),
        Cell::Int(i) => i.to_string(),
        Cell::Real(f) => json::float_repr(*f),
        Cell::Bool(b) => (if *b { "true" } else { "false" }).into(),
        Cell::Text(s) => s.clone(),
    }
}

/// A column name as a query writes it: bare when it is a plain word, else double-quoted.
pub fn ident(name: &str) -> String {
    let plain = name.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
        && !crate::query::is_keyword(name);
    if plain {
        name.to_string()
    } else {
        format!("\"{}\"", name.replace('"', "\"\""))
    }
}

fn short(s: &str, n: usize) -> String {
    let one: String = s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    if one.chars().count() <= n {
        one
    } else {
        one.chars().take(n).collect::<String>() + "…"
    }
}

/// Two example queries for a frame, by a fixed rule: a grouping by the text (or bool) column with the fewest distinct
/// values (at least two), and the rows with the largest value of the first number column (else a lookup).
pub fn examples(f: &Frame) -> Vec<String> {
    if let Some(ex) = shape_examples(f) {
        return ex;
    }
    let from = if f.name == "$" { String::new() } else { format!(" FROM {}", ident(&f.name)) };
    let mut out = Vec::new();
    let mut group: Option<(usize, usize)> = None;
    for (k, c) in f.columns.iter().enumerate() {
        if c.ty == Ty::Number {
            continue;
        }
        let (n, _) = column_stats(f, k);
        if n >= 2 && n < f.rows.len() && group.is_none_or(|(_, m)| n < m) {
            group = Some((k, n));
        }
    }
    if let Some((k, _)) = group {
        let c = ident(&f.columns[k].name);
        out.push(format!("SELECT {c}, COUNT(*){from} GROUP BY {c}"));
    }
    if let Some(c) = f.columns.iter().find(|c| c.ty == Ty::Number) {
        let c = ident(&c.name);
        out.push(format!("SELECT *{from} ORDER BY {c} DESC LIMIT 5"));
    } else if let Some((k, c)) = f.columns.iter().enumerate().find(|(_, c)| c.ty == Ty::Text) {
        if let (_, Some(ex)) = column_stats(f, k) {
            let q = |s: &str| s.replace('\'', "''");
            if ex.chars().count() <= 30 && !ex.contains(['%', '_']) && !ex.chars().any(char::is_control) {
                out.push(format!("SELECT *{from} WHERE {} = '{}'", ident(&c.name), q(&ex)));
            } else {
                let start: String =
                    ex.chars().take_while(|c| !matches!(c, '%' | '_') && !c.is_control()).take(12).collect();
                out.push(format!("SELECT *{from} WHERE {} LIKE '{}%'", ident(&c.name), q(&start)));
            }
        }
    }
    out
}

fn shape_examples(f: &Frame) -> Option<Vec<String>> {
    let col = |n: &str| f.columns.iter().position(|c| c.name == n);
    let q = |s: &str| s.replace('\'', "''");
    let first_text = |k: usize| {
        f.rows.iter().find_map(|r| match &r[k] {
            Cell::Text(s) if !s.is_empty() => Some(s.clone()),
            _ => None,
        })
    };
    match f.source {
        "log" => {
            let mut v =
                vec!["SELECT kind, COUNT(*) WHERE problem GROUP BY kind ORDER BY COUNT(*) DESC LIMIT 5".to_string()];
            let lc = col("level")?;
            if f.rows.iter().any(|r| r[lc] != Cell::Null) {
                v.push("SELECT level, COUNT(*) GROUP BY level".into());
            }
            Some(v)
        }
        "search" => {
            let mut v =
                vec!["SELECT file, COUNT(*) WHERE match GROUP BY file ORDER BY COUNT(*) DESC LIMIT 5".to_string()];
            if let Some(dir) = first_text(col("file")?).and_then(|p| p.split_once('/').map(|(d, _)| d.to_string())) {
                v.push(format!("count match AND file LIKE '{}/%'", q(&dir)));
            }
            Some(v)
        }
        "yaml" | "toml" | "xml" | "makefile" => {
            let (pc, kc) = (col("path")?, col("key")?);
            let mut v = Vec::new();
            if let Some(p) = first_text(pc) {
                v.push(format!("SELECT value, line WHERE path = '{}'", q(&p)));
            }
            let mut counts: IndexMap<String, usize> = IndexMap::new();
            for r in &f.rows {
                if let Cell::Text(k) = &r[kc] {
                    *counts.entry(k.clone()).or_insert(0) += 1;
                }
            }
            if let Some((k, _)) = counts.iter().filter(|(_, n)| **n >= 2).max_by_key(|(_, n)| **n) {
                v.push(format!("SELECT path, value WHERE key = '{}'", q(k)));
            }
            Some(v)
        }
        "document" => {
            let (kc, tc) = (col("kind")?, col("text")?);
            let heading = f.rows.iter().find(|r| r[kc] == Cell::Text("heading".into())).map(|r| cell_text(&r[tc]));
            let mut v = Vec::new();
            if let Some(h) = heading {
                let words: Vec<&str> =
                    h.split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() >= 3).take(3).collect();
                if !words.is_empty() {
                    v.push(format!("search {}", words.join(" ")));
                }
            }
            v.push("SELECT line, text WHERE kind = 'heading'".into());
            Some(v)
        }
        _ => None,
    }
}

/// For a recovery note: the main table's rows and the first example query that runs and returns rows; None when
/// the output has no table form or a table of fewer than two rows.
pub fn hint(text: &str) -> Option<(usize, String)> {
    if text.len() > HINT_MAX_BYTES {
        return None;
    }
    let frames = frames_for(text).ok()?;
    let main = frames.first()?;
    if main.rows.len() < 2 {
        return None;
    }
    let ex = examples(main).into_iter().find(|e| crate::query::run(&frames, e).is_ok_and(|a| !a.rows.is_empty()))?;
    Some((main.rows.len(), ex))
}

/// The map of an output's frames: rows, columns with type, distinct values and an example; example queries.
pub fn describe(frames: &[Frame], handle: &str, max_chars: usize) -> String {
    let mut out = Vec::new();
    let mut size = 0;
    for (i, f) in frames.iter().enumerate() {
        let mut part = Vec::new();
        let state = match &f.partial {
            None => "exact".to_string(),
            Some(why) => format!("partial: {why}"),
        };
        part.push(format!(
            "{} {}: {} rows ({state})",
            if i == 0 { "table" } else { "nested table" },
            ident(&f.name),
            f.rows.len()
        ));
        let cols: Vec<String> = f
            .columns
            .iter()
            .enumerate()
            .map(|(k, c)| {
                let (n, ex) = column_stats(f, k);
                let vals = if n == 1 { "1 value".to_string() } else { format!("{n} values") };
                match ex {
                    Some(ex) if c.ty == Ty::Text => format!(
                        "{} {} {vals}, e.g. {}",
                        ident(&c.name),
                        c.ty.word(),
                        json::dumps(&Val::Str(short(&ex, 24)), true)
                    ),
                    Some(ex) => format!("{} {} {vals}, e.g. {ex}", ident(&c.name), c.ty.word()),
                    None => format!("{} (always empty)", ident(&c.name)),
                }
            })
            .collect();
        part.push(format!("  columns: {}", cols.join("; ")));
        if i == 0 {
            for e in examples(f).into_iter().filter(|e| crate::query::run(frames, e).is_ok_and(|a| !a.rows.is_empty()))
            {
                part.push(format!("  e.g. pithio q {handle} \"{}\"", e.replace('"', "\\\"")));
            }
        }
        let block = part.join("\n");
        if size + block.len() > max_chars && i > 0 {
            out.push(format!("[{} more nested tables; pithio q {handle} lists them all]", frames.len() - i));
            break;
        }
        size += block.len() + 1;
        out.push(block);
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_lists_nested_lists_and_keyed_collections_become_frames_with_addresses() {
        let v = json::loads(
            r#"{"total": 2, "items": [{"id": 1, "user": {"login": "ann"}, "labels": [{"name": "bug"}], "ok": true},
            {"id": 2, "user": {"login": "bob"}, "labels": [], "ok": false, "extra": 2.5}]}"#,
        )
        .unwrap();
        let f = from_json(&v);
        assert_eq!(f[0].name, "$.items");
        let names: Vec<&str> = f[0].columns.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["id", "user.login", "labels", "ok", "extra"]);
        assert_eq!(f[0].columns[3].ty, Ty::Bool);
        assert_eq!(f[0].addresses, ["$.items[0]", "$.items[1]"]);
        assert_eq!(f[0].rows[1][4], Cell::Real(2.5));
        assert!(f[0].partial.is_none());
        let n = f.iter().find(|x| x.name == "$.items[*].labels").unwrap();
        assert_eq!(n.addresses, ["$.items[0].labels[0]"]);
        let k = from_json(&json::loads(r#"{"a": {"v": 1}, "b": {"v": 2}, "c d": {"v": 3}}"#).unwrap());
        assert_eq!(k[0].name, "$.*");
        assert_eq!(k[0].addresses[2], "$[\"c d\"]");
        assert_eq!(k[0].rows[0][0], Cell::Text("a".into()));
    }

    #[test]
    fn keys_with_dots_get_names_of_their_own_and_mixed_objects_keep_null_meaning_null() {
        let text = r#"[{"a.b": 1, "a": {"b": 2}, "who": null}, {"a.b": 3, "who": {"login": "ann"}}, {"who": {"login": "bob"}}]"#;
        let f = frames_for(text).unwrap();
        let names: Vec<&str> = f[0].columns.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["[\"a.b\"]", "a.b", "who", "who.login"]);
        assert!(f[0].partial.is_none(), "{:?}", f[0].partial);
        let a = crate::query::run(&f, "count who IS NULL").unwrap();
        assert_eq!(a.rows, vec![vec![Cell::Int(1)]]);
        assert_eq!(f[0].rows[1][2], Cell::Text("{\"login\":\"ann\"}".into()));
        let a = crate::query::run(&f, "SELECT \"[\"\"a.b\"\"]\" WHERE who.login = 'ann'").unwrap();
        assert_eq!(a.rows, vec![vec![Cell::Int(3)]]);
    }

    #[test]
    fn csv_records_with_quoted_line_breaks_are_tables_not_logs() {
        let mut text = String::from("id,author,text,retweets\n");
        for i in 0..60 {
            let body = if i % 3 == 0 {
                format!("\"first line {i}\nsecond line, with a comma\n\nafter a blank line\"")
            } else {
                format!("plain text {i}")
            };
            text.push_str(&format!("{i},user{},{body},{}\n", i % 7, i * 3));
        }
        assert_eq!(crate::detect::detect(&text), "table");
        let f = &frames_for(&text).unwrap()[0];
        assert_eq!(f.source, "delimited");
        assert_eq!(f.rows.len(), 60);
        let a = crate::query::run(&frames_for(&text).unwrap(), "SELECT SUM(retweets) WHERE author = 'user0'").unwrap();
        assert_eq!(cell_text(&a.rows[0][0]), (0..60).filter(|i| i % 7 == 0).map(|i| i * 3).sum::<i64>().to_string());
        let dir = tempfile::tempdir().unwrap();
        let store = crate::store::Store::new(dir.path()).unwrap();
        let o = crate::pipeline::process(
            &text,
            &store,
            &crate::pipeline::Settings { full_view_tokens: 300, ..Default::default() },
            None,
        )
        .unwrap();
        assert_eq!(o.method, "table-capped", "{}", o.text);
        assert!(o.text.contains("60 rows in total"));
    }

    #[test]
    fn delimited_tables_keep_text_that_is_not_a_plain_number_and_mark_bad_lines() {
        let more: String = (4..=24).map(|i| format!("{i},{i}0,{i}.5,n{i}\n")).collect();
        let f = from_delimited(&format!(
            "id,zip,amount,name\n1,007,2.50,\"Smith, J\"\n2,10,3,\"multi\nline\"\nbroken\n3,11,,x\n{more}"
        ))
        .unwrap();
        assert_eq!(f.columns.iter().map(|c| c.ty).collect::<Vec<_>>(), [Ty::Number, Ty::Text, Ty::Number, Ty::Text]);
        assert_eq!(f.addresses[..3], ["line 2", "lines 3-4", "line 6"]);
        assert_eq!(f.rows[0][3], Cell::Text("Smith, J".into()));
        assert_eq!(f.rows[2][2], Cell::Null);
        assert!(f.partial.as_deref().unwrap().contains("line 5"));
        let p = from_delimited(" id | name \n----+------\n  1 | a\n  2 | b c\n(2 rows)\n").unwrap();
        assert_eq!(
            p.rows,
            vec![vec![Cell::Int(1), Cell::Text("a".into())], vec![Cell::Int(2), Cell::Text("b c".into())]]
        );
        assert!(p.partial.is_none());
    }

    #[test]
    fn aligned_tables_and_field_lines_become_frames() {
        let pods: String = (0..8)
            .map(|i| format!("{:<17}{:<8}{:<10}{:<11}{}d\n", format!("web-{i}"), "1/1", "Running", i, i + 2))
            .collect();
        let f = frames_for(&format!("NAME             READY   STATUS    RESTARTS   AGE\n{pods}")).unwrap();
        let names: Vec<&str> = f[0].columns.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["NAME", "READY", "STATUS", "RESTARTS", "AGE"]);
        assert_eq!(f[0].columns[3].ty, Ty::Number);
        assert_eq!(f[0].rows[2][0], Cell::Text("web-2".into()));
        assert_eq!(f[0].addresses[0], "line 2");
        let log: String = (0..25)
            .map(|i| format!("10.0.0.{} - - [01/Dec/2026:10:00:{i:02} +0000] \"GET /p/{i} HTTP/1.1\" {} {} \"-\" \"Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko)\"\n",
                         i % 4, if i % 5 == 0 { 500 } else { 200 }, 100 + i))
            .collect();
        let f = frames_for(&log).unwrap();
        assert_eq!(f[0].columns.len(), 9, "{:?}", f[0].columns);
        let a = crate::query::run(&f, "count f6 = 500").unwrap();
        assert_eq!(a.rows, vec![vec![Cell::Int(5)]]);
        assert_eq!(f[0].rows[0][4], Cell::Text("\"GET /p/0 HTTP/1.1\"".into()));
    }

    #[test]
    fn a_first_row_is_a_header_only_when_it_reads_like_one() {
        let rows: String = (0..30)
            .map(|i| format!("2017122{}-22:15:29:{i:03}|Step_LSC|{}|onStandStepChanged {i}\n", i % 10, 30002312 + i))
            .collect();
        let f = from_delimited(&rows).unwrap();
        assert_eq!(f.columns[0].name, "f1");
        assert_eq!(f.rows.len(), 30);
        assert_eq!(f.columns[2].ty, Ty::Number);
        let f = from_delimited("city,pop\nParis,2100000\nRome,2800000\n").unwrap();
        assert_eq!(f.columns[0].name, "city");
        assert_eq!(f.rows.len(), 2);
    }

    #[test]
    fn the_round_trip_check_catches_a_wrong_value_or_address() {
        let text = r#"{"items": [{"id": 1, "user": {"login": "ann"}}, {"id": 2, "user": {"login": "bob"}}], "x": {"a b": {"v": 1}, "c": {"v": 2}, "d": {"v": 3}}}"#;
        let good = frames_for(text).unwrap();
        assert!(good.iter().all(|f| f.partial.is_none()), "{:?}", good.iter().map(|f| &f.partial).collect::<Vec<_>>());
        let pick = |fs: Vec<Frame>, n: &str| fs.into_iter().find(|f| f.name == n).unwrap();
        let mut bad = pick(build(text).unwrap(), "$.items");
        bad.rows[1][1] = Cell::Text("eve".into());
        verify(&mut bad, text);
        assert_eq!(bad.partial.as_deref(), Some("1 values not found again at their address (first at $.items[1])"));
        let mut moved = pick(build(text).unwrap(), "$.items");
        moved.addresses.swap(0, 1);
        verify(&mut moved, text);
        assert!(moved.partial.as_deref().unwrap().starts_with("4 values"));
        let mut keyed = pick(build(text).unwrap(), "$.x.*");
        keyed.rows[0][0] = Cell::Text("zz".into());
        verify(&mut keyed, text);
        assert!(keyed.partial.is_some());
        let csv: String = std::iter::once(
            "id,name
"
            .to_string(),
        )
        .chain((1..30).map(|i| {
            format!(
                "{i},\"n, {i}\"
"
            )
        }))
        .collect();
        let mut t = build(&csv).unwrap();
        assert!(t[0].partial.is_none());
        t[0].rows[3][1] = Cell::Text("n, 99".into());
        verify(&mut t[0], &csv);
        assert!(t[0].partial.is_some());
    }

    #[test]
    fn logs_become_rows_with_time_level_kind_and_problem() {
        let mut log = String::new();
        for i in 0..30 {
            let lv = if i % 10 == 3 { "ERROR" } else { "INFO" };
            log += &format!(
                "2026-12-01 10:00:{i:02},123 {lv} worker-{} took {} ms
",
                i % 3,
                100 + i
            );
            if i == 7 {
                log += "  at com.example.Worker.run(Worker.java:42)
";
            }
        }
        log += "[warn] disk 91% full
";
        let f = frames_for(&log).unwrap();
        assert_eq!(f[0].source, "log");
        assert!(f[0].partial.is_none(), "{:?}", f[0].partial);
        let a = crate::query::run(&f, "SELECT level, COUNT(*) GROUP BY level").unwrap();
        assert_eq!(
            a.rows,
            vec![
                vec![Cell::Text("INFO".into()), Cell::Int(27)],
                vec![Cell::Text("ERROR".into()), Cell::Int(3)],
                vec![Cell::Null, Cell::Int(1)],
                vec![Cell::Text("WARN".into()), Cell::Int(1)]
            ]
        );
        let a = crate::query::run(&f, "SELECT line WHERE text LIKE '%Worker.java%'").unwrap();
        assert_eq!(a.rows, vec![vec![Cell::Int(9)]]);
        let a = crate::query::run(&f, "SELECT COUNT(DISTINCT kind) WHERE level = 'INFO'").unwrap();
        assert_eq!(a.rows, vec![vec![Cell::Int(1)]]);
        assert_eq!(f[0].rows[0][1], Cell::Text("2026-12-01 10:00:00,123".into()));
        let mut quiet = String::new();
        for i in 0..25 {
            quiet += &format!(
                "step {i}: no error found in batch
"
            );
        }
        if let Ok(f) = frames_for(&quiet) {
            assert!(f[0].rows.iter().all(|r| r[2] == Cell::Null));
        }
    }

    #[test]
    fn search_results_become_file_line_text_rows() {
        let mut out = String::new();
        for f in ["src/a.rs", "src/b/c.rs", "tests/t.rs"] {
            for n in [3, 10, 42] {
                out += &format!("{f}:{n}:    let total = compute(x, {n});\n");
            }
            out += &format!("{f}-43-    // context\n--\n");
        }
        for n in 0..20 {
            out += &format!("docs/guide.md:{}:compute the total\n", n + 1);
        }
        let f = frames_for(&out).unwrap();
        assert_eq!(f[0].source, "search");
        assert!(f[0].partial.is_none(), "{:?}", f[0].partial);
        let a = crate::query::run(&f, "SELECT file, COUNT(*) WHERE match GROUP BY file ORDER BY COUNT(*) DESC LIMIT 2")
            .unwrap();
        assert_eq!(
            a.rows,
            vec![
                vec![Cell::Text("docs/guide.md".into()), Cell::Int(20)],
                vec![Cell::Text("src/a.rs".into()), Cell::Int(3)]
            ]
        );
        assert_eq!(crate::query::run(&f, "count file LIKE 'src/%' AND match").unwrap().rows, vec![vec![Cell::Int(6)]]);
        assert_eq!(crate::query::run(&f, "count NOT match").unwrap().rows, vec![vec![Cell::Int(3)]]);
    }

    #[test]
    fn documents_become_blocks_with_their_section_and_search_ranks_them() {
        let doc = "# Guide\n\nIntro text about the tool.\n\n## Install\n\nRun the installer and wait.\n\n### Linux\n\n- apt install tool\n- check the version\n\n## Retry policy\n\nRequests are retried three times with exponential backoff before the client gives up.\n\n```\nretries = 3\n```\n";
        let f = from_document(doc).unwrap();
        assert!(frames_for(doc).is_err() || frames_for(doc).unwrap()[0].source == "document");
        let rows: Vec<(String, String)> = f.rows.iter().map(|r| (cell_text(&r[0]), cell_text(&r[1]))).collect();
        assert!(rows.contains(&("Guide > Install > Linux".into(), "list".into())), "{rows:?}");
        assert!(rows.contains(&("Guide > Retry policy".into(), "code".into())), "{rows:?}");
        let fs = vec![f];
        let a = crate::query::run(&fs, "SELECT section WHERE text LIKE '%backoff%'").unwrap();
        assert_eq!(a.rows, vec![vec![Cell::Text("Guide > Retry policy".into())]]);
        let a = crate::query::run(&fs, "search how many retries backoff").unwrap();
        assert_eq!(a.rows.len(), 2);
        let a = crate::query::run(&fs, "search exponential backoff").unwrap();
        assert!(cell_text(&a.rows[0][2]).contains("exponential backoff"), "{:?}", a.rows);
        assert!(crate::query::render(&fs, &a, 8192).contains("not an exact answer"));
    }

    #[test]
    fn ci_logs_become_log_rows_with_job_and_step_and_grep_takes_text_as_written() {
        let mut log = String::new();
        for i in 0..30 {
            let msg = if i == 17 {
                "##[error]Process completed with exit code 1.".to_string()
            } else {
                format!("step output {i} at 12:53:{i:02}.123Z")
            };
            log += &format!("build\tRun tests\t2026-11-27T11:30:{:02}.9200000Z {msg}\n", i % 60);
        }
        let f = frames_for(&log).unwrap();
        assert_eq!(f[0].source, "log");
        assert!(f[0].columns.iter().any(|c| c.name == "job"));
        assert!(f[0].partial.is_none(), "{:?}", f[0].partial);
        let a = crate::query::run(&f, "grep 12:53:05.123Z").unwrap();
        assert_eq!(a.rows.len(), 1);
        assert_eq!(a.addresses.as_deref().unwrap(), ["line 6"]);
        let a = crate::query::run(&f, "SELECT line WHERE text LIKE '%exit code 1%'").unwrap();
        assert_eq!(a.rows, vec![vec![Cell::Int(18)]]);
        assert_eq!(crate::query::run(&f, "grep \"Run tests\"").unwrap().rows.len(), 30);
    }

    #[test]
    fn json_lines_rows_are_addressed_by_line() {
        let f = frames_for("{\"a\": 1}\n\n{\"a\": 2, \"b\": \"x\"}\n").unwrap();
        assert_eq!(f[0].addresses, ["line 1", "line 3"]);
        assert!(frames_for("plain text\nwith lines").is_err());
    }
}
