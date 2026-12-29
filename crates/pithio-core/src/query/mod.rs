//! `pithio q`: answers computed by SQLite over an output's frames.
//!
//! pithio's part is the translation: shortcuts (`count`, `find`, `grep`), forgiving names (case-insensitive, unique
//! prefix), errors that list the columns instead of an empty answer, the order the spec fixes (rows in their original
//! order, ties kept, groups in the order of their first row), the address of every returned row, and safety (one
//! read-only statement over an in-memory copy, with a time limit).

pub mod cfgframe;
pub mod frame;

use self::frame::{Cell, Frame, Ty};
use rusqlite::types::{Value, ValueRef};

const KEYWORDS: &[&str] = &[
    "select",
    "distinct",
    "all",
    "from",
    "where",
    "group",
    "by",
    "having",
    "order",
    "asc",
    "desc",
    "limit",
    "offset",
    "and",
    "or",
    "not",
    "like",
    "glob",
    "in",
    "is",
    "null",
    "between",
    "as",
    "true",
    "false",
    "case",
    "when",
    "then",
    "else",
    "end",
    "join",
    "left",
    "inner",
    "cross",
    "outer",
    "on",
    "using",
    "union",
    "except",
    "intersect",
    "with",
    "collate",
    "escape",
    "exists",
    "cast",
    "nocase",
    "nulls",
    "first",
    "last",
    "natural",
    "over",
    "partition",
];
const AGGREGATES: &[&str] = &["count", "sum", "min", "max", "avg", "total", "group_concat", "string_agg"];
const TIME_LIMIT_MS: u128 = 3000;

pub fn is_keyword(w: &str) -> bool {
    KEYWORDS.contains(&w.to_ascii_lowercase().as_str())
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Kw(String),
    Id(String),
    QId(String),
    Str(String),
    Num(String),
    Op(String),
}

impl Tok {
    fn sql(&self) -> String {
        match self {
            Tok::Kw(k) => k.to_ascii_uppercase(),
            Tok::Id(s) | Tok::Num(s) | Tok::Op(s) => s.clone(),
            Tok::QId(s) => format!("\"{}\"", s.replace('"', "\"\"")),
            Tok::Str(s) => format!("'{}'", s.replace('\'', "''")),
        }
    }
    fn is_kw(&self, k: &str) -> bool {
        matches!(self, Tok::Kw(x) if x == k)
    }
    fn is_op(&self, o: &str) -> bool {
        matches!(self, Tok::Op(x) if x == o)
    }
}

fn tokenize(s: &str) -> Result<Vec<Tok>, String> {
    let c: Vec<char> = s.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < c.len() {
        let ch = c[i];
        if ch.is_whitespace() {
            i += 1;
        } else if ch == '\'' || ch == '"' || ch == '`' {
            let q = ch;
            let mut v = String::new();
            i += 1;
            loop {
                if i >= c.len() {
                    return Err(format!("a {q} is not closed"));
                }
                if c[i] == q {
                    if i + 1 < c.len() && c[i + 1] == q {
                        v.push(q);
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                v.push(c[i]);
                i += 1;
            }
            out.push(if q == '\'' { Tok::Str(v) } else { Tok::QId(v) });
        } else if ch == '[' && !out.last().is_some_and(|t| matches!(t, Tok::Id(_))) {
            let end = c[i..].iter().position(|&x| x == ']').ok_or("a [ is not closed")?;
            out.push(Tok::QId(c[i + 1..i + end].iter().collect()));
            i += end + 1;
        } else if ch.is_ascii_digit() || (ch == '.' && i + 1 < c.len() && c[i + 1].is_ascii_digit()) {
            let st = i;
            while i < c.len()
                && (c[i].is_ascii_alphanumeric()
                    || c[i] == '.'
                    || ((c[i] == '+' || c[i] == '-') && matches!(c[i - 1], 'e' | 'E')))
            {
                i += 1;
            }
            out.push(Tok::Num(c[st..i].iter().collect()));
        } else if ch.is_alphabetic() || ch == '_' || ch == '$' {
            let st = i;
            while i < c.len() && (c[i].is_alphanumeric() || matches!(c[i], '_' | '$' | '.')) {
                i += 1;
            }
            let w: String = c[st..i].iter().collect();
            let w = w.trim_end_matches('.').to_string();
            i = st + w.chars().count();
            if is_keyword(&w) {
                out.push(Tok::Kw(w.to_ascii_lowercase()));
            } else {
                out.push(Tok::Id(w));
            }
        } else {
            let two: String = c[i..(i + 2).min(c.len())].iter().collect();
            if ["<=", ">=", "<>", "!=", "==", "||"].contains(&two.as_str()) {
                out.push(Tok::Op(two));
                i += 2;
            } else if "=<>(),*+-/%;".contains(ch) {
                out.push(Tok::Op(ch.to_string()));
                i += 1;
            } else {
                return Err(format!("cannot read the query at {:?}", c[i..].iter().take(12).collect::<String>()));
            }
        }
    }
    Ok(out)
}

fn join(t: &[Tok]) -> String {
    let mut s = String::new();
    for (i, x) in t.iter().enumerate() {
        let tight = i == 0
            || x.is_op(",")
            || x.is_op(")")
            || t[i - 1].is_op("(")
            || (x.is_op("(")
                && matches!(t[i - 1], Tok::Id(_) | Tok::Kw(_))
                && !matches!(&t[i - 1], Tok::Kw(k) if k == "in" || k == "and" || k == "or" || k == "not" || k == "where" || k == "on" || k == "exists"));
        if !tight {
            s.push(' ');
        }
        s += &x.sql();
    }
    s
}

fn resolve<'a>(names: &[&'a str], w: &str) -> Option<&'a str> {
    if let Some(n) = names.iter().find(|n| **n == w) {
        return Some(n);
    }
    let lw = w.to_lowercase();
    let ci: Vec<&&str> = names.iter().filter(|n| n.to_lowercase() == lw).collect();
    if ci.len() == 1 {
        return Some(ci[0]);
    }
    let pre: Vec<&&str> = names.iter().filter(|n| n.to_lowercase().starts_with(&lw)).collect();
    if pre.len() == 1 {
        return Some(pre[0]);
    }
    let tail = format!(".{lw}");
    let suf: Vec<&&str> = names.iter().filter(|n| n.to_lowercase().ends_with(&tail)).collect();
    if suf.len() == 1 {
        return Some(suf[0]);
    }
    None
}

fn columns_help(f: &Frame) -> String {
    let cols: Vec<String> = f
        .columns
        .iter()
        .enumerate()
        .map(|(k, c)| {
            let (n, ex) = frame::column_stats(f, k);
            match ex {
                Some(ex) => format!(
                    "{} ({}, {n} value{}, e.g. {})",
                    frame::ident(&c.name),
                    c.ty.word(),
                    if n == 1 { "" } else { "s" },
                    ex.chars().take(20).collect::<String>()
                ),
                None => format!("{} (empty)", frame::ident(&c.name)),
            }
        })
        .collect();
    format!("columns of {}: {}", frame::ident(&f.name), cols.join(", "))
}

fn unknown(w: &str, cols: &[&str], hint: &str, f: &Frame) -> String {
    let lw = w.to_lowercase();
    let tail = format!(".{lw}");
    let cands: Vec<String> = cols
        .iter()
        .filter(|n| {
            let l = n.to_lowercase();
            l == lw || l.starts_with(&lw) || l.ends_with(&tail)
        })
        .map(|n| frame::ident(n))
        .collect();
    if cands.len() > 1 {
        return format!("column {w:?} could be {}{hint}; name one", cands.join(" or "));
    }
    format!("no column {w:?}{hint}; {}", columns_help(f))
}

fn is_cmp(t: Option<&Tok>) -> bool {
    matches!(t, Some(Tok::Op(o)) if ["=", "==", "!=", "<>", "<", "<=", ">", ">="].contains(&o.as_str()))
        || matches!(t, Some(Tok::Kw(k)) if k == "like" || k == "glob")
}

fn resolve_names(toks: &mut [Tok], frames: &[Frame], shortcut: bool) -> Result<Vec<usize>, String> {
    let fnames: Vec<&str> = frames.iter().map(|f| f.name.as_str()).collect();
    let own = toks.first().is_some_and(|t| t.is_kw("with"));
    let mut used = Vec::new();
    for i in 0..toks.len() {
        if i > 0 && (toks[i - 1].is_kw("from") || toks[i - 1].is_kw("join")) {
            let w = match &toks[i] {
                Tok::Id(w) | Tok::QId(w) | Tok::Str(w) => w.clone(),
                _ => continue,
            };
            let Some(name) = resolve(&fnames, &w) else {
                if own {
                    continue;
                }
                return Err(format!(
                    "no table {w:?}; tables: {}",
                    fnames.iter().map(|n| frame::ident(n)).collect::<Vec<_>>().join(", ")
                ));
            };
            let k = fnames.iter().position(|n| *n == name).unwrap();
            if !used.contains(&k) {
                used.push(k);
            }
            toks[i] = Tok::QId(name.to_string());
        }
    }
    if used.is_empty() {
        used.push(0);
    }
    let aliases: Vec<String> = toks
        .windows(2)
        .filter(|w| w[0].is_kw("as"))
        .filter_map(|w| match &w[1] {
            Tok::Id(a) | Tok::QId(a) => Some(a.to_lowercase()),
            _ => None,
        })
        .collect();
    let cols: Vec<&str> = used.iter().flat_map(|&k| frames[k].columns.iter().map(|c| c.name.as_str())).collect();
    let mut i = 0;
    while i < toks.len() {
        let prev = if i > 0 { Some(&toks[i - 1]) } else { None };
        let next_paren = toks.get(i + 1).is_some_and(|t| t.is_op("("));
        let is_ref = prev.is_some_and(|p| p.is_kw("from") || p.is_kw("join") || p.is_kw("as"));
        match toks[i].clone() {
            Tok::Id(w) if !next_paren && !is_ref => {
                if shortcut && is_cmp(prev) {
                    toks[i] = Tok::Str(w);
                } else if aliases.contains(&w.to_lowercase()) {
                } else if let Some(c) = resolve(&cols, &w) {
                    toks[i] = Tok::QId(c.to_string());
                } else if matches!(w.to_ascii_lowercase().as_str(), "rowid" | "oid" | "_rowid_") || own {
                } else {
                    let hint = if is_cmp(prev) { format!(" (for the text, write '{w}')") } else { String::new() };
                    return Err(unknown(&w, &cols, &hint, &frames[used[0]]));
                }
            }
            Tok::QId(w) if !is_ref => {
                if let Some(c) = resolve(&cols, &w) {
                    toks[i] = Tok::QId(c.to_string());
                } else if aliases.contains(&w.to_lowercase()) {
                } else if is_cmp(prev) || prev.is_some_and(|p| p.is_op("(") || p.is_op(",")) && in_list(toks, i) {
                    toks[i] = Tok::Str(w);
                } else if own {
                } else {
                    return Err(unknown(&w, &cols, "", &frames[used[0]]));
                }
            }
            _ => {}
        }
        i += 1;
    }
    Ok(used)
}

fn in_list(toks: &[Tok], i: usize) -> bool {
    let mut depth = 0;
    for j in (0..i).rev() {
        if toks[j].is_op(")") {
            depth += 1;
        } else if toks[j].is_op("(") {
            if depth == 0 {
                return j > 0 && toks[j - 1].is_kw("in");
            }
            depth -= 1;
        }
    }
    false
}

fn contains_ops(toks: &mut Vec<Tok>) {
    let mut i = 1;
    while i + 1 < toks.len() {
        let is_contains = matches!(&toks[i], Tok::Id(w) if w.eq_ignore_ascii_case("contains"));
        let name_before = matches!(toks[i - 1], Tok::Id(_) | Tok::QId(_))
            || (i >= 2 && toks[i - 1].is_kw("not") && matches!(toks[i - 2], Tok::Id(_) | Tok::QId(_)));
        let value = match &toks[i + 1] {
            Tok::Str(s) | Tok::Id(s) | Tok::Num(s) => Some(s.clone()),
            _ => None,
        };
        let (true, true, Some(v)) = (is_contains, name_before, value) else {
            i += 1;
            continue;
        };
        let negated = toks[i - 1].is_kw("not");
        let start = if negated { i - 2 } else { i - 1 };
        let mut new = Vec::new();
        if negated {
            new.push(Tok::Kw("not".into()));
        }
        new.extend([
            Tok::Id("pithio_contains".into()),
            Tok::Op("(".into()),
            toks[start].clone(),
            Tok::Op(",".into()),
            Tok::Str(v),
            Tok::Op(")".into()),
        ]);
        let len = new.len();
        toks.splice(start..i + 2, new);
        i = start + len;
    }
}

fn blank_cells(toks: &mut Vec<Tok>) {
    let mut i = 0;
    while i + 2 < toks.len() {
        let column = matches!(toks[i], Tok::QId(_) | Tok::Id(_));
        let compared = ["=", "==", "!=", "<>"].iter().any(|o| toks[i + 1].is_op(o));
        if column && compared && toks[i + 2] == Tok::Str(String::new()) {
            let name = toks[i].clone();
            let either = [
                Tok::Id("COALESCE".into()),
                Tok::Op("(".into()),
                name,
                Tok::Op(",".into()),
                Tok::Str(String::new()),
                Tok::Op(")".into()),
            ];
            toks.splice(i..=i, either);
            i += 5;
        }
        i += 1;
    }
}

fn shortcut(toks: &[Tok], frames: &[Frame]) -> Result<Option<Vec<Tok>>, String> {
    let Some(Tok::Id(first)) = toks.first() else { return Ok(None) };
    let first = first.to_ascii_lowercase();
    let rest = &toks[1..];
    let mut q = vec![Tok::Kw("select".into())];
    match first.as_str() {
        "count" if !rest.first().is_some_and(|t| t.is_op("(")) => {
            q.extend([Tok::Id("COUNT".into()), Tok::Op("(".into()), Tok::Op("*".into()), Tok::Op(")".into())]);
            if !rest.is_empty() {
                q.push(Tok::Kw("where".into()));
                q.extend(rest.iter().cloned());
            }
        }
        "find" => {
            let value_ok = match &rest.get(2..) {
                Some([v]) => {
                    matches!(v, Tok::Id(_) | Tok::QId(_) | Tok::Str(_) | Tok::Num(_))
                        || v.is_kw("null")
                        || v.is_kw("true")
                        || v.is_kw("false")
                }
                Some([m, Tok::Num(_)]) => m.is_op("-"),
                _ => false,
            };
            if rest.len() < 3 || !rest[1].is_op("=") || !value_ok {
                return Err("find needs one column = value, e.g. find id = 42".into());
            }
            q.push(Tok::Op("*".into()));
            q.push(Tok::Kw("where".into()));
            q.extend(rest.iter().cloned());
        }
        "search" if frames[0].source == "document" => {
            let words: Vec<String> = rest
                .iter()
                .map(|t| match t {
                    Tok::Str(s) | Tok::QId(s) => s.clone(),
                    other => other.sql(),
                })
                .collect();
            if words.is_empty() {
                return Err("search needs words, e.g. search retry limit".into());
            }
            let w = words.join(" ").replace('\'', "''");
            let sql = format!("SELECT section, line, text, relevance(text, '{w}') AS score WHERE relevance(text, '{w}') > 0 ORDER BY score DESC LIMIT 5");
            return tokenize(&sql).map(Some);
        }
        "grep" => {
            let text = match rest {
                [Tok::Str(s)] | [Tok::QId(s)] => s.clone(),
                [] => return Err("grep needs a text, e.g. grep timeout".into()),
                _ => rest
                    .iter()
                    .map(|t| match t {
                        Tok::Str(s) | Tok::QId(s) => s.clone(),
                        other => other.sql(),
                    })
                    .collect::<Vec<_>>()
                    .join(" "),
            };
            let f = &frames[0];
            let texts: Vec<&str> = f.columns.iter().filter(|c| c.ty == Ty::Text).map(|c| c.name.as_str()).collect();
            q.push(Tok::Op("*".into()));
            q.push(Tok::Kw("where".into()));
            if texts.is_empty() {
                q.push(Tok::Kw("false".into()));
            }
            for (k, c) in texts.iter().enumerate() {
                if k > 0 {
                    q.push(Tok::Kw("or".into()));
                }
                q.extend([
                    Tok::Id("pithio_contains".into()),
                    Tok::Op("(".into()),
                    Tok::QId(c.to_string()),
                    Tok::Op(",".into()),
                    Tok::Str(text.clone()),
                    Tok::Op(")".into()),
                ]);
            }
        }
        _ => return Ok(None),
    }
    Ok(Some(q))
}

fn top(toks: &[Tok], from: usize, f: impl Fn(&Tok) -> bool) -> Option<usize> {
    let mut depth = 0i32;
    for (i, t) in toks.iter().enumerate().skip(from) {
        if t.is_op("(") {
            depth += 1;
        } else if t.is_op(")") {
            depth -= 1;
        } else if depth == 0 && f(t) {
            return Some(i);
        }
    }
    None
}

struct Plan {
    sql: Vec<Tok>,
    rowid_col: bool,
}

fn plan(mut t: Vec<Tok>, frames: &[Frame], used: &[usize]) -> Plan {
    let simple = t.first().is_some_and(|x| x.is_kw("select"))
        && used.len() == 1
        && top(&t, 1, |x| matches!(x, Tok::Kw(k) if ["union", "except", "intersect", "join", "with", "select"].contains(&k.as_str()))).is_none();
    let fname = frames[used[0]].name.clone();
    let from_at = top(&t, 1, |x| x.is_kw("from"));
    let clause = |t: &[Tok], k: &str| top(t, 1, |x| x.is_kw(k));
    if from_at.is_none() && t.first().is_some_and(|x| x.is_kw("select")) {
        let at = ["where", "group", "having", "order", "limit"]
            .iter()
            .filter_map(|k| clause(&t, k))
            .min()
            .unwrap_or(t.len());
        t.splice(at..at, [Tok::Kw("from".into()), Tok::QId(fname.clone())]);
    }
    if !simple {
        return Plan { sql: t, rowid_col: false };
    }
    let rowid = ["rowid", "oid", "_rowid_"]
        .into_iter()
        .find(|r| !frames[used[0]].columns.iter().any(|c| c.name.eq_ignore_ascii_case(r)));
    let Some(rowid) = rowid else { return Plan { sql: t, rowid_col: false } };
    let from_at = clause(&t, "from").unwrap();
    let distinct = t.get(1).is_some_and(|x| x.is_kw("distinct"));
    let items_start = if distinct { 2 } else { 1 };
    let items = t[items_start..from_at].to_vec();
    let has_agg = items.windows(2).any(|w| {
        matches!(&w[0], Tok::Id(f) if AGGREGATES.contains(&f.to_ascii_lowercase().as_str())) && w[1].is_op("(")
    }) || t.windows(2).any(|w| {
        matches!(&w[0], Tok::Id(f) if AGGREGATES.contains(&f.to_ascii_lowercase().as_str()))
            && w[1].is_op("(")
            && clause(&t, "having").is_some()
    });
    let grouped = clause(&t, "group").is_some();
    let tie = |t: &mut Vec<Tok>, key: Vec<Tok>| {
        let lim = clause(t, "limit").unwrap_or(t.len());
        if clause(t, "order").is_some() {
            let mut k = vec![Tok::Op(",".into())];
            k.extend(key);
            t.splice(lim..lim, k);
        } else {
            let mut k = vec![Tok::Kw("order".into()), Tok::Kw("by".into())];
            k.extend(key);
            t.splice(lim..lim, k);
        }
    };
    let min_row = || vec![Tok::Id("MIN".into()), Tok::Op("(".into()), Tok::Id(rowid.into()), Tok::Op(")".into())];
    if grouped || has_agg {
        if grouped && !distinct {
            tie(&mut t, min_row());
        }
        return Plan { sql: t, rowid_col: false };
    }
    if distinct {
        t.remove(1);
        let from_at = clause(&t, "from").unwrap();
        let exprs: Vec<Tok> = if items.len() == 1 && items[0].is_op("*") {
            let cols = &frames[used[0]].columns;
            let mut v = Vec::new();
            for (k, c) in cols.iter().enumerate() {
                if k > 0 {
                    v.push(Tok::Op(",".into()));
                }
                v.push(Tok::QId(c.name.clone()));
            }
            v
        } else {
            let mut v = Vec::new();
            let mut skip = false;
            for x in &t[1..from_at] {
                if x.is_kw("as") {
                    skip = true;
                    continue;
                }
                if skip {
                    skip = false;
                    continue;
                }
                v.push(x.clone());
            }
            v
        };
        let at = ["order", "limit"].iter().filter_map(|k| clause(&t, k)).min().unwrap_or(t.len());
        let mut g = vec![Tok::Kw("group".into()), Tok::Kw("by".into())];
        g.extend(exprs);
        t.splice(at..at, g);
        tie(&mut t, min_row());
        let from_at = clause(&t, "from").unwrap();
        let mut first = vec![Tok::Op(",".into())];
        first.extend(min_row());
        t.splice(from_at..from_at, first);
        return Plan { sql: t, rowid_col: true };
    }
    let from_at = clause(&t, "from").unwrap();
    t.splice(from_at..from_at, [Tok::Op(",".into()), Tok::Id(rowid.into())]);
    tie(&mut t, vec![Tok::Id(rowid.into())]);
    Plan { sql: t, rowid_col: true }
}

pub struct Answer {
    pub understood: String,
    pub sql: String,
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Cell>>,
    /// one per row for row results
    pub addresses: Option<Vec<String>>,
    pub frames_used: Vec<usize>,
}

fn sqlite_text(v: ValueRef) -> Option<String> {
    match v {
        ValueRef::Null => None,
        ValueRef::Integer(i) => Some(i.to_string()),
        ValueRef::Real(f) => Some(real_text(f)),
        ValueRef::Text(b) | ValueRef::Blob(b) => Some(String::from_utf8_lossy(b).into_owned()),
    }
}

fn real_text(f: f64) -> String {
    if !f.is_finite() {
        return if f.is_nan() {
            "NaN".into()
        } else if f > 0.0 {
            "Inf".into()
        } else {
            "-Inf".into()
        };
    }
    if f == 0.0 {
        return if f.is_sign_negative() { "-0.0".into() } else { "0.0".into() };
    }
    let e = format!("{f:.14e}");
    let (mant, exp) = e.split_once('e').unwrap();
    let exp: i32 = exp.parse().unwrap();
    let (neg, digits) = mant.strip_prefix('-').map_or((false, mant), |m| (true, m));
    let digits: String = digits.chars().filter(|c| *c != '.').collect();
    let digits = digits.trim_end_matches('0');
    let digits = if digits.is_empty() { "0" } else { digits };
    let sign = if neg { "-" } else { "" };
    if !(-4..15).contains(&exp) {
        let (a, b) = digits.split_at(1);
        let b = if b.is_empty() { "0" } else { b };
        return format!("{sign}{a}.{b}e{}{:02}", if exp < 0 { '-' } else { '+' }, exp.abs());
    }
    if exp < 0 {
        return format!("{sign}0.{}{digits}", "0".repeat((-exp - 1) as usize));
    }
    let point = exp as usize + 1;
    if digits.len() <= point {
        format!("{sign}{digits}{}.0", "0".repeat(point - digits.len()))
    } else {
        format!("{sign}{}.{}", &digits[..point], &digits[point..])
    }
}

fn fold(c: char) -> char {
    c.to_ascii_lowercase()
}

fn like(pattern: &[char], value: &[char], esc: Option<char>) -> bool {
    let (mut p, mut v) = (0usize, 0usize);
    let (mut star_p, mut star_v) = (usize::MAX, 0usize);
    while v < value.len() {
        if p < pattern.len() {
            let pc = pattern[p];
            if Some(pc) == esc && p + 1 < pattern.len() {
                if fold(pattern[p + 1]) == fold(value[v]) {
                    p += 2;
                    v += 1;
                    continue;
                }
            } else if pc == '%' {
                star_p = p;
                star_v = v;
                p += 1;
                continue;
            } else if pc == '_' || fold(pc) == fold(value[v]) {
                p += 1;
                v += 1;
                continue;
            }
        }
        if star_p != usize::MAX {
            p = star_p + 1;
            star_v += 1;
            v = star_v;
            continue;
        }
        return false;
    }
    while p < pattern.len() && pattern[p] == '%' {
        p += 1;
    }
    p == pattern.len()
}

fn functions(db: &rusqlite::Connection) -> rusqlite::Result<()> {
    use rusqlite::functions::FunctionFlags;
    let flags = FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC;
    for n in [2, 3] {
        db.create_scalar_function("like", n, flags, move |ctx| {
            let pat = sqlite_text(ctx.get_raw(0));
            let val = sqlite_text(ctx.get_raw(1));
            let esc = if n == 3 { sqlite_text(ctx.get_raw(2)) } else { Some(String::new()) };
            let (Some(pat), Some(val), Some(esc)) = (pat, val, esc) else { return Ok(None) };
            let esc_c: Vec<char> = esc.chars().collect();
            if n == 3 && esc_c.len() != 1 {
                return Err(rusqlite::Error::UserFunctionError("ESCAPE expression must be a single character".into()));
            }
            let p: Vec<char> = pat.chars().collect();
            let v: Vec<char> = val.chars().collect();
            Ok(Some(like(&p, &v, esc_c.first().copied()) as i64))
        })?;
    }
    db.create_scalar_function("pithio_contains", 2, flags, |ctx| {
        let (Some(h), Some(n)) = (sqlite_text(ctx.get_raw(0)), sqlite_text(ctx.get_raw(1))) else { return Ok(None) };
        Ok(Some(h.to_ascii_lowercase().contains(&n.to_ascii_lowercase()) as i64))
    })?;
    Ok(())
}

fn load(frames: &[Frame]) -> rusqlite::Result<rusqlite::Connection> {
    let db = rusqlite::Connection::open_in_memory()?;
    functions(&db)?;
    if let Some(doc) = frames.iter().find(|f| f.source == "document") {
        let k = doc.columns.iter().position(|c| c.name == "text").unwrap_or(0);
        let corpus: Vec<Vec<String>> =
            doc.rows.iter().map(|r| crate::select::bm25::words(&frame::cell_text(&r[k]))).collect();
        let bm = std::sync::Arc::new(crate::select::bm25::Bm25::new(&corpus));
        let flags =
            rusqlite::functions::FunctionFlags::SQLITE_UTF8 | rusqlite::functions::FunctionFlags::SQLITE_DETERMINISTIC;
        db.create_scalar_function("relevance", 2, flags, move |ctx| {
            let (Some(t), Some(q)) = (sqlite_text(ctx.get_raw(0)), sqlite_text(ctx.get_raw(1))) else {
                return Ok(None);
            };
            let s = bm.score_words(&crate::select::bm25::words(&t), &crate::select::bm25::words(&q));
            Ok(Some((s * 1000.0).round() / 1000.0))
        })?;
    }
    for f in frames {
        let defs: Vec<String> = f
            .columns
            .iter()
            .map(|c| {
                format!("\"{}\" {}", c.name.replace('"', "\"\""), if c.ty == Ty::Text { "TEXT" } else { "NUMERIC" })
            })
            .collect();
        let table = format!("\"{}\"", f.name.replace('"', "\"\""));
        db.execute_batch(&format!("CREATE TABLE {table} ({})", defs.join(", ")))?;
        let tx = db.unchecked_transaction()?;
        {
            let ph = vec!["?"; f.columns.len()].join(", ");
            let mut st = tx.prepare(&format!("INSERT INTO {table} VALUES ({ph})"))?;
            for r in &f.rows {
                let vals = r.iter().map(|c| match c {
                    Cell::Null => Value::Null,
                    Cell::Int(i) => Value::Integer(*i),
                    Cell::Real(x) => Value::Real(*x),
                    Cell::Bool(b) => Value::Integer(*b as i64),
                    Cell::Text(s) => Value::Text(s.clone()),
                });
                st.execute(rusqlite::params_from_iter(vals))?;
            }
        }
        tx.commit()?;
    }
    Ok(db)
}

/// Run one query over the frames (the first is the main one).
pub fn run(frames: &[Frame], query: &str) -> Result<Answer, String> {
    if frames.is_empty() {
        return Err("no tables".into());
    }
    let trimmed = query.trim();
    let lower = trimmed.to_ascii_lowercase();
    let quoted_once = |s: &str| {
        let t = s.trim();
        t.len() >= 2 && t.starts_with('\'') && t.ends_with('\'') && !t[1..t.len() - 1].replace("''", "").contains('\'')
    };
    if (lower.starts_with("grep ") || lower.starts_with("search "))
        && !quoted_once(&trimmed[trimmed.find(' ').unwrap()..])
    {
        let (word, rest) = trimmed.split_at(trimmed.find(' ').unwrap());
        let mut arg = rest.trim();
        if arg.len() >= 2
            && ((arg.starts_with('\'') && arg.ends_with('\'')) || (arg.starts_with('"') && arg.ends_with('"')))
        {
            arg = &arg[1..arg.len() - 1];
        }
        if !arg.is_empty() {
            return run(frames, &format!("{} '{}'", word.to_ascii_lowercase(), arg.replace('\'', "''")));
        }
    }
    let mut toks = tokenize(query.trim().trim_end_matches(';'))?;
    if toks.is_empty() {
        return Err("empty query".into());
    }
    if toks.iter().any(|t| t.is_op(";")) {
        return Err("one query at a time".into());
    }
    contains_ops(&mut toks);
    let short = shortcut(&toks, frames)?;
    let is_short = short.is_some();
    if let Some(s) = short {
        toks = s;
    }
    if !toks[0].is_kw("select") && !toks[0].is_kw("with") {
        return Err("a query starts with SELECT, or is count / find / grep (e.g. count status = 500)".into());
    }
    let used = resolve_names(&mut toks, frames, is_short)?;
    if used.iter().any(|&k| frames[k].source == "delimited") {
        blank_cells(&mut toks);
    }
    let understood = join(&toks);
    let p = plan(toks, frames, &used);
    let sql = join(&p.sql);
    let mut db = load(frames).map_err(|e| format!("could not load the tables: {e}"))?;
    let started = std::time::Instant::now();
    let _ = db.progress_handler(10_000, Some(move || started.elapsed().as_millis() > TIME_LIMIT_MS));
    db.authorizer(Some(|ctx: rusqlite::hooks::AuthContext<'_>| {
        use rusqlite::hooks::{AuthAction, Authorization};
        match ctx.action {
            AuthAction::Read { table_name, .. } if table_name.to_ascii_lowercase().starts_with("sqlite_") => {
                Authorization::Deny
            }
            AuthAction::Select | AuthAction::Read { .. } | AuthAction::Recursive => Authorization::Allow,
            AuthAction::Function { function_name } if !function_name.eq_ignore_ascii_case("load_extension") => {
                Authorization::Allow
            }
            _ => Authorization::Deny,
        }
    }))
    .map_err(|e| e.to_string())?;
    let _ = db.set_limit(rusqlite::limits::Limit::SQLITE_LIMIT_LENGTH, 10_000_000);
    let _ = db.set_limit(rusqlite::limits::Limit::SQLITE_LIMIT_SQL_LENGTH, 1_000_000);
    let mut st = db.prepare(&sql).map_err(|e| format!("{e} (query as run: {sql})"))?;
    if !st.readonly() {
        return Err("only queries that read are allowed".into());
    }
    let n = st.column_count();
    let mut columns: Vec<String> = st.column_names().map(str::to_string).collect();
    let mut rows = Vec::new();
    let mut ids = Vec::new();
    let mut q = st.query([]).map_err(|e| e.to_string())?;
    loop {
        let r = match q.next() {
            Ok(Some(r)) => r,
            Ok(None) => break,
            Err(e) => {
                return Err(if started.elapsed().as_millis() > TIME_LIMIT_MS {
                    "the query took too long".into()
                } else {
                    e.to_string()
                })
            }
        };
        let mut row = Vec::with_capacity(n);
        for k in 0..n {
            let v = match r.get_ref(k).map_err(|e| e.to_string())? {
                ValueRef::Null => Cell::Null,
                ValueRef::Integer(i) => Cell::Int(i),
                ValueRef::Real(x) => Cell::Real(x),
                ValueRef::Text(b) => Cell::Text(String::from_utf8_lossy(b).into_owned()),
                ValueRef::Blob(b) => Cell::Text(format!("<{} bytes>", b.len())),
            };
            row.push(v);
        }
        if p.rowid_col {
            if let Some(Cell::Int(i)) = row.pop() {
                ids.push(i);
            }
        }
        rows.push(row);
    }
    let addresses = if p.rowid_col {
        columns.pop();
        let f = &frames[used[0]];
        Some(ids.iter().map(|&i| f.addresses.get((i - 1).max(0) as usize).cloned().unwrap_or_default()).collect())
    } else {
        None
    };
    Ok(Answer { understood, sql, columns, rows, addresses, frames_used: used })
}

fn show(c: &Cell) -> String {
    match c {
        Cell::Text(s) if s.is_empty() || s.contains(['\t', '\n', '\r']) || s == "NULL" => {
            crate::formats::json::dumps(&crate::formats::json::Val::Str(s.clone()), true)
        }
        other => frame::cell_text(other),
    }
}

/// The answer as text, at most `max_chars` (rows past it are counted, not shown).
pub fn render(frames: &[Frame], a: &Answer, max_chars: usize) -> String {
    let mut out = vec![format!("query: {}", a.understood)];
    let over: Vec<String> = a
        .frames_used
        .iter()
        .map(|&k| {
            let f = &frames[k];
            let state = match &f.partial {
                None => "exact".to_string(),
                Some(w) => format!("partial: {w}"),
            };
            format!("all {} rows of {} ({state})", f.rows.len(), frame::ident(&f.name))
        })
        .collect();
    out.push(format!("over: {}", over.join("; ")));
    if a.sql.contains("relevance(") {
        out.push(
            "note: ranked by word match (BM25): a best guess at the passages that matter, not an exact answer".into(),
        );
    }
    out.push(format!("result: {} row{}", a.rows.len(), if a.rows.len() == 1 { "" } else { "s" }));
    if a.rows.is_empty() {
        return out.join("\n");
    }
    let mut head = Vec::new();
    if a.addresses.is_some() {
        head.push("at".to_string());
    }
    head.extend(a.columns.iter().cloned());
    out.push(head.join("\t"));
    let mut size: usize = out.iter().map(|l| l.len() + 1).sum();
    for (i, r) in a.rows.iter().enumerate() {
        let mut cells = Vec::new();
        if let Some(ad) = &a.addresses {
            cells.push(ad[i].clone());
        }
        cells.extend(r.iter().map(show));
        let line = cells.join("\t");
        if size + line.len() > max_chars && i > 0 {
            out.push(format!(
                "[showing {i} of {} rows; narrow the query with WHERE, fewer columns or LIMIT ... OFFSET {i}]",
                a.rows.len()
            ));
            break;
        }
        size += line.len() + 1;
        out.push(line);
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames() -> Vec<Frame> {
        frame::frames_for(
            r#"[{"id": 1, "status": 200, "user": {"login": "ann"}, "state": "open"},
            {"id": 2, "status": 500, "user": {"login": "bob"}, "state": "closed"},
            {"id": 3, "status": 500, "user": {"login": "Ann"}, "state": "open"},
            {"id": 4, "status": null, "user": {"login": "cy"}, "state": null}]"#,
        )
        .unwrap()
    }

    fn rows(q: &str) -> Vec<Vec<String>> {
        let f = frames();
        run(&f, q).unwrap().rows.iter().map(|r| r.iter().map(frame::cell_text).collect()).collect()
    }

    #[test]
    fn an_empty_text_finds_the_blank_cells_of_a_csv() {
        let f = frame::frames_for("id,name,note\n1,ann,\n2,bob,late\n3,,\n4,dee,ok\n").unwrap();
        let count = |q: &str| frame::cell_text(&run(&f, q).unwrap().rows[0][0]);
        assert_eq!(count("count note = ''"), "2");
        assert_eq!(count("count note != ''"), "2");
        assert_eq!(count("count note is null"), "2");
        assert_eq!(count("count note = '' and name = ''"), "1");
        assert_eq!(count("SELECT COUNT(*) WHERE note <> ''"), "2");
        assert_eq!(rows("count state = ''"), [["0"]]);
    }

    #[test]
    fn shortcuts_forgiving_names_and_spec_order() {
        assert_eq!(rows("count status = 500"), [["2"]]);
        assert_eq!(rows("count state = open"), [["2"]]);
        assert_eq!(rows("find user.login = bob")[0][0], "2");
        assert_eq!(rows("grep ANN").len(), 2);
        assert_eq!(rows("SELECT ID WHERE Statu = 200"), [["1"]]);
        assert!(run(&frames(), "SELECT ID WHERE Stat = 200").is_err());
        assert_eq!(rows("SELECT state, COUNT(*) GROUP BY state"), [["open", "2"], ["closed", "1"], ["NULL", "1"]]);
        assert_eq!(rows("SELECT DISTINCT state"), [["open"], ["closed"], ["NULL"]]);
        assert_eq!(rows("SELECT id ORDER BY status DESC LIMIT 2"), [["2"], ["3"]]);
        assert_eq!(rows("SELECT id WHERE state = \"open\""), [["1"], ["3"]]);
        assert_eq!(rows("count user.login contains 'ann'"), [["2"]]);
        assert_eq!(rows("count login contains bob"), [["1"]]);
        assert_eq!(rows("SELECT id WHERE login not contains 'ann' AND state contains 'clo'"), [["2"]]);
    }

    #[test]
    fn sqlite_text_of_reals_and_like_on_whole_strings() {
        assert_eq!(real_text(2.5), "2.5");
        assert_eq!(real_text(1e20), "1.0e+20");
        assert_eq!(real_text(0.1 + 0.2), "0.3");
        assert_eq!(real_text(-0.25), "-0.25");
        assert_eq!(real_text(100.0), "100.0");
        assert_eq!(real_text(1.5e-7), "1.5e-07");
        assert_eq!(real_text(0.001), "0.001");
        let c = |s: &str| s.chars().collect::<Vec<_>>();
        assert!(!like(&c("_"), &c("5\0"), None));
        assert!(
            like(&c("a%C"), &c("abc"), None)
                && like(&c("x!_y"), &c("x_y"), Some('!'))
                && !like(&c("x!_y"), &c("xzy"), Some('!'))
        );
        assert!(!like(&c("é"), &c("É"), None));
    }

    #[test]
    fn row_answers_carry_addresses_and_errors_list_the_columns() {
        let f = frames();
        let a = run(&f, "SELECT user.login WHERE status = 500").unwrap();
        assert_eq!(a.addresses.as_deref().unwrap(), ["$[1]", "$[2]"]);
        let text = render(&f, &a, 8192);
        assert!(text.contains("over: all 4 rows of \"$\" (exact)") && text.contains("$[2]\tAnn"), "{text}");
        let e = run(&f, "SELECT nope").err().unwrap();
        assert!(e.contains("no column \"nope\"") && e.contains("status (number, 2 values"), "{e}");
        assert!(run(&f, "SELECT id WHERE state = open").err().unwrap().contains("write 'open'"));
        assert!(run(&f, "SELECT 1; DROP TABLE x").is_err());
        assert!(run(&f, "DELETE FROM \"$\"").is_err());
    }

    #[test]
    fn only_reading_is_allowed_and_runaway_queries_stop() {
        let f = frames();
        for (q, why) in [
            ("WITH x AS (SELECT 1) SELECT * FROM x, pragma_table_info('$')", "not authorized"),
            ("WITH x AS (SELECT 1) SELECT * FROM sqlite_master", "prohibited"),
            ("WITH x AS (SELECT 1) SELECT * FROM x JOIN nowhere", "no such table"),
            ("SELECT zeroblob(2000000000)", "too big"),
            ("SELECT load_extension('x')", "not authorized"),
        ] {
            let e = run(&f, q).err().unwrap_or_default();
            assert!(e.contains(why), "{q}: {e}");
        }
        let t0 = std::time::Instant::now();
        let e = run(&f, "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM c) SELECT COUNT(*) FROM c")
            .err()
            .unwrap();
        assert!(e.contains("too long") && t0.elapsed().as_secs() < 10, "{e}");
        let ok =
            run(&f, "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM c WHERE n < 5) SELECT SUM(n) FROM c")
                .unwrap();
        assert_eq!(ok.rows, vec![vec![Cell::Int(15)]]);
        assert_eq!(rows("SELECT upper(state) WHERE id = 1"), [["OPEN"]]);
    }
}
