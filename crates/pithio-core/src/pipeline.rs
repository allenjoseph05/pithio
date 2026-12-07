//! Per-result processing: passthrough → shape → summary/cap → previews → lossless
//! encode → recovery handle. Guarantees: never larger, never empty, deterministic, original stored, counts reported.
//! An input the pipeline cannot handle (e.g. `int(NaN)` in a summary, a malformed CSV) makes `process` return Err;
//! the entry points then pass the output through unchanged.

use crate::bm25::{top_k, words, Bm25};
use crate::detect::detect;
use crate::json::{self, dumps, Val};
use crate::num;
use crate::text;
use crate::value::{to_text, ValErr};
use crate::shape::{self, Removed};
use crate::store::Store;
use crate::tabula;
use crate::tokens::ntok;
use indexmap::IndexMap;
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::OnceLock;

#[derive(Clone, Debug)]
pub struct Settings {
    pub min_tokens: usize,
    pub max_items: usize,
    pub preview_chars: usize,
    pub max_rows: usize,
    pub shape: bool,
    pub html_links: bool,
    pub prose: bool,
    pub prose_keep: f64,
    pub prose_method: String,
    pub prose_min_tokens: usize,
    /// Set inside a GitHub Actions log (its prefixes already removed): safe mode runs its strong rules only.
    pub in_ci_log: bool,
    /// The text is a local file's contents (a Read, `cat FILE`, an editor view): HTML is source code the agent may be
    /// about to edit, not a web page, so it is never turned into Markdown.
    pub source_file: bool,
    /// Set when a pre-step (CI prefixes, progress redraws, a preamble before JSON) calls the pipeline on its rewritten
    /// text: the outer step decides what is stored, so safe mode there must pass the whole text and store nothing.
    pub nested: bool,
    /// A complete view (level 1 lossless, or level 2 with every item or kind of line shown) is used whenever it fits in
    /// this many tokens; only a larger output gets the short level 3 view (first or most relevant items or rows, with
    /// counts over all of them). Claude Code keeps Bash output up to about 30,000 characters in context.
    pub full_view_tokens: usize,
    /// Where the reader has no output limit (the SDK, the proxy; not the hook or MCP clients): a complete JSON view
    /// (every item, every field) is also used when it is at most `COMPLETE_SHARE_PCT` % of the original and at most
    /// this many tokens. 0 = off.
    pub complete_max_tokens: usize,
    pub question: Option<String>,
}

/// See `Settings::complete_max_tokens`.
pub const COMPLETE_SHARE_PCT: usize = 40;

impl Default for Settings {
    fn default() -> Self {
        Settings { min_tokens: 300, max_items: 30, preview_chars: 800, max_rows: 50, shape: true, html_links: false,
                   prose: false, prose_keep: 0.5, prose_method: "bm25+static".into(), prose_min_tokens: 1500, in_ci_log: false,
                   source_file: false, nested: false, full_view_tokens: 6000, complete_max_tokens: 0,
                   question: None }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Outcome {
    pub text: String,
    pub tokens_in: usize,
    pub tokens_out: usize,
    pub method: String,
}

type Res<T> = Result<T, ValErr>;

fn err<T>(m: &str) -> Res<T> {
    Err(ValErr(m.into()))
}

fn same(text: &str, t: usize, method: &str) -> Outcome {
    Outcome { text: text.to_string(), tokens_in: t, tokens_out: t, method: method.into() }
}

fn more(handle: &str) -> String {
    format!("pithio_more(handle='{handle}')")
}

fn put(store: &Store, text: &str) -> Res<String> {
    store.put(text).map_err(|e| ValErr(format!("store: {e}")))
}


fn keyed_map(v: &Val) -> bool {
    matches!(v, Val::Dict(d) if d.len() >= 10 && d.values().all(|x| matches!(x, Val::Dict(e) if !e.is_empty()) || matches!(x, Val::List(l) if !l.is_empty())))
}

const IDX: char = '\u{1}';

fn show_path(path: &[String]) -> String {
    let mut out = String::new();
    for k in path {
        match k.strip_prefix(IDX) {
            Some(i) => out.push_str(&format!("[{i}]")),
            None => {
                if !out.is_empty() {
                    out.push('.');
                }
                out.push_str(k);
            }
        }
    }
    out
}

fn main_list(obj: &Val, path: &mut Vec<String>) -> (usize, Option<Vec<String>>) {
    let mut best: (usize, Option<Vec<String>>) = (0, None);
    if let Val::List(l) = obj {
        if !l.is_empty() && l.iter().all(Val::is_dict) {
            best = (l.len(), Some(path.clone()));
        } else if l.len() <= 20 {
            for (i, v) in l.iter().enumerate() {
                if matches!(v, Val::List(_) | Val::Dict(_)) {
                    path.push(format!("{IDX}{i}"));
                    let c = main_list(v, path);
                    path.pop();
                    if c.0 > best.0 {
                        best = c;
                    }
                }
            }
        }
    } else if keyed_map(obj) {
        best = (obj.as_dict().unwrap().len(), Some(path.clone()));
    }
    if let Val::Dict(d) = obj {
        for (k, v) in d {
            path.push(k.clone());
            let c = main_list(v, path);
            path.pop();
            if c.0 > best.0 {
                best = c;
            }
        }
    }
    best
}

fn get_at<'a>(obj: &'a Val, path: &[String]) -> &'a Val {
    let mut o = obj;
    for k in path {
        o = match (k.strip_prefix(IDX), o) {
            (Some(i), Val::List(l)) => &l[i.parse::<usize>().unwrap()],
            _ => &o.as_dict().unwrap()[k.as_str()],
        };
    }
    o
}

fn set_at(obj: Val, path: &[String], value: Val) -> Val {
    if path.is_empty() {
        return value;
    }
    let mut obj = obj;
    {
        let mut o = &mut obj;
        for k in &path[..path.len() - 1] {
            o = match (k.strip_prefix(IDX), o) {
                (Some(i), Val::List(l)) => &mut l[i.parse::<usize>().unwrap()],
                (_, Val::Dict(d)) => d.get_mut(k.as_str()).unwrap(),
                _ => unreachable!(),
            };
        }
        let last = &path[path.len() - 1];
        match (last.strip_prefix(IDX), o) {
            (Some(i), Val::List(l)) => l[i.parse::<usize>().unwrap()] = value,
            (_, Val::Dict(d)) => {
                d.insert(last.clone(), value);
            }
            _ => {}
        }
    }
    obj
}


fn num(v: &Val) -> Res<Option<(f64, bool)>> {
    Ok(match v {
        Val::Bool(_) => None,
        Val::Int(s) => {
            let f: f64 = s.parse().unwrap_or(f64::INFINITY);
            if f.is_infinite() {
                return err("OverflowError: int too large to convert to float");
            }
            Some((f, false))
        }
        Val::Float(f) => Some((*f, true)),
        Val::Str(s) => num::float_from_str(s).map(|f| (f, false)),
        _ => None,
    })
}

fn set_key(v: &Val) -> String {
    match v {
        Val::Str(s) => format!("s:{s}"),
        Val::Bool(b) => format!("n:{}", if *b { 1 } else { 0 }),
        Val::Int(s) => format!("n:{s}"),
        Val::Float(f) if f.is_nan() => "nan".into(),
        Val::Float(f) if f.is_finite() && *f == f.trunc() => format!("n:{}", num::int_str(*f)),
        Val::Float(f) => format!("f:{}", f.to_bits()),
        Val::Null => "none".into(),
        other => format!("x:{}", dumps(other, true)),
    }
}

fn flat(d: &IndexMap<String, Val>, pre: &str, depth: usize, out: &mut IndexMap<String, Val>) {
    for (k, v) in d {
        match v {
            Val::Dict(sub) if depth < 2 => flat(sub, &format!("{pre}{k}."), depth + 1, out),
            Val::Dict(_) | Val::List(_) => {}
            _ => { out.insert(format!("{pre}{k}"), v.clone()); }
        }
    }
}

fn fmt_mean(x: f64) -> Res<String> {
    match num::is_integral(x) {
        Err(e) => err(&e),
        Ok(true) => Ok(num::int_str(x)),
        Ok(false) => Ok(num::fmt_4g(x)),
    }
}

pub fn facets(rows: &[Val], max_fields: usize) -> Res<String> {
    let n = rows.len();
    let flats: Vec<IndexMap<String, Val>> = rows.iter().filter_map(Val::as_dict).map(|d| {
        let mut o = IndexMap::new();
        flat(d, "", 0, &mut o);
        o
    }).collect();
    let mut fields: Vec<&String> = Vec::new();
    let mut seen: HashSet<&String> = HashSet::new();
    for r in &flats {
        for k in r.keys() {
            if seen.insert(k) {
                fields.push(k);
            }
        }
    }
    let null = Val::Null;
    let mut parts: Vec<String> = Vec::new();
    for k in fields {
        let scal: Vec<&Val> = flats.iter().map(|r| r.get(k).unwrap_or(&null)).collect();
        if (scal.iter().filter(|v| !matches!(v, Val::Null)).count() as f64) < 0.5 * n as f64 {
            continue;
        }
        let mut nums: Vec<(f64, bool)> = Vec::new();
        for v in &scal {
            if let Some(x) = num(v)? {
                nums.push(x);
            }
        }
        let distinct: HashSet<String> = scal.iter().map(|v| dumps(v, false)).collect();
        if !nums.is_empty() {
            let mut s: HashSet<String> = HashSet::new();
            let mut str_nans = 0usize;
            for (x, from_json) in &nums {
                if x.is_nan() {
                    if *from_json { s.insert("nan".into()); } else { str_nans += 1; }
                } else if *x == 0.0 {
                    s.insert("0".into());
                } else {
                    s.insert(format!("{}", x.to_bits()));
                }
            }
            if s.len() + str_nans == nums.len() && nums.len() == n {
                let mut all_int = true;
                for (x, _) in &nums {
                    match num::is_integral(*x) {
                        Err(e) => return err(&e),
                        Ok(true) => {}
                        Ok(false) => { all_int = false; break; }
                    }
                }
                let name: String = k.rsplit('.').next().unwrap_or(k).chars()
                    .filter(char::is_ascii_alphanumeric).map(|c| c.to_ascii_lowercase()).collect();
                if all_int && (name.ends_with("id") || name.ends_with("ids")) {
                    continue;
                }
            }
        }
        if nums.len() as f64 >= 0.9 * n as f64 && distinct.len() > 8 {
            let mut lo: Option<(f64, &Val)> = None;
            let mut hi: Option<(f64, &Val)> = None;
            for v in &scal {
                if let Some((x, _)) = num(v)? {
                    if lo.is_none_or(|(l, _)| x < l) { lo = Some((x, v)); }
                    if hi.is_none_or(|(h, _)| x > h) { hi = Some((x, v)); }
                }
            }
            let xs: Vec<f64> = nums.iter().map(|(x, _)| *x).collect();
            let mean = num::compensated_sum(&xs) / xs.len() as f64;
            parts.push(format!("{k}: min {}, max {}, mean {} (mean rounded)", to_text(lo.unwrap().1), to_text(hi.unwrap().1), fmt_mean(mean)?));
        } else if (2..=15).contains(&distinct.len())
            && scal.iter().filter(|v| !matches!(v, Val::Null)).map(|v| set_key(v)).collect::<HashSet<_>>().len() >= 2
            && scal.iter().all(|v| text::len(&to_text(v)) <= 40) {
            let mut cnt: IndexMap<String, usize> = IndexMap::new();
            for v in &scal {
                let key = if matches!(v, Val::Null) { "none".to_string() } else { to_text(v) };
                *cnt.entry(key).or_insert(0) += 1;
            }
            let mut top: Vec<(String, usize)> = cnt.into_iter().collect();
            top.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
            let mut txt = top.iter().take(8).map(|(v, c)| format!("{v} {c}")).collect::<Vec<_>>().join(", ");
            if top.len() > 8 {
                txt.push_str(&format!(", {} other values {}", top.len() - 8, top[8..].iter().map(|(_, c)| c).sum::<usize>()));
            }
            parts.push(format!("{k}: {txt}"));
        } else {
            continue;
        }
        if parts.len() >= max_fields {
            break;
        }
    }
    Ok(if parts.is_empty() { String::new() } else { format!("value counts over all {n} items: {}", parts.join("; ")) })
}

/// `facets` over as many fields as fit `max_tokens` (every field when they all fit): a wide record keeps a count or a
/// range for each of its fields instead of 8.
pub fn facets_within(rows: &[Val], max_tokens: usize) -> Res<String> {
    let all = facets(rows, 400)?;
    if ntok(&all) <= max_tokens {
        return Ok(all);
    }
    let (mut lo, mut hi) = (1usize, all.matches("; ").count() + 1);
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if ntok(&facets(rows, mid)?) <= max_tokens { lo = mid } else { hi = mid - 1 }
    }
    facets(rows, lo)
}


fn previews(obj: Val, max_chars: usize) -> (Val, Option<String>) {
    let (n, path) = main_list(&obj, &mut Vec::new());
    let Some(path) = path else { return (obj, None) };
    if n < 3 || max_chars == 0 {
        return (obj, None);
    }
    let Val::List(coll) = get_at(&obj, &path) else { return (obj, None) };
    let mut cut: BTreeMap<String, usize> = BTreeMap::new();
    fn walk(v: &Val, key: &str, max_chars: usize, cut: &mut BTreeMap<String, usize>) -> Val {
        match v {
            Val::Str(s) if text::len(s) > max_chars + 200 => {
                *cut.entry(key.to_string()).or_insert(0) += 1;
                let head: Vec<char> = s.chars().take(max_chars).collect();
                let sp = head.iter().rposition(|c| *c == ' ');
                let head: String = match sp {
                    Some(p) if p as f64 > max_chars as f64 * 0.8 => head[..p].iter().collect(),
                    _ => head.iter().collect(),
                };
                Val::Str(format!("{head} [… {} more characters]", text::len(s) - head.chars().count()))
            }
            Val::Dict(d) => Val::Dict(d.iter().map(|(k, x)| {
                let nk = if key.is_empty() { k.clone() } else { format!("{key}.{k}") };
                (k.clone(), walk(x, &nk, max_chars, cut))
            }).collect()),
            Val::List(l) => Val::List(l.iter().map(|x| walk(x, key, max_chars, cut)).collect()),
            _ => v.clone(),
        }
    }
    let new: Vec<Val> = coll.iter().map(|e| walk(e, "", max_chars, &mut cut)).collect();
    if cut.is_empty() {
        return (obj, None);
    }
    let note = format!("long text cut to previews of ~{max_chars} characters: {}",
        cut.iter().map(|(k, c)| format!("'{k}' in {c} item{}", if *c > 1 { "s" } else { "" })).collect::<Vec<_>>().join(", "));
    (set_at(obj, &path, Val::List(new)), Some(note))
}

fn bm25_keep(items: &[String], focus: &str, k: usize) -> Vec<usize> {
    let docs: Vec<Vec<String>> = items.iter().map(|t| { let w = words(t); if w.is_empty() { vec!["<e>".into()] } else { w } }).collect();
    top_k(&Bm25::new(&docs).scores(&words(focus)), k)
}

fn not_shown(what: &str, n: usize, shown: usize, first: bool) -> String {
    let rest = n.saturating_sub(shown);
    if first {
        format!("{what} {}-{n} are NOT shown here; do not guess them, fetch the one you need", shown + 1)
    } else {
        format!("the other {rest} {what} are NOT shown here; do not guess them, fetch the one you need")
    }
}

fn cap_nested(v: &Val, k: usize, path: Option<&str>, kept: bool, records: bool, cuts: &mut usize) -> Val {
    match v {
        Val::List(items) => {
            let n = items.len();
            let mut out: Vec<Val> = items.iter().take(k).enumerate()
                .map(|(i, x)| cap_nested(x, k, path.map(|p| format!("{p}[{i}]")).as_deref(), kept, records, cuts)).collect();
            if n > k {
                *cuts += 1;
                let how = match path {
                    _ if !kept => "no copy kept (this output looks like it holds a secret); fetch the source again".to_string(),
                    Some(p) => format!("pithio more --item N --path '${p}' (N = {}..{n})", k + 1),
                    None => "find them in the original with pithio more --grep TEXT".to_string(),
                };
                out.push(Val::Str(format!("[… items {}-{n} NOT shown: {how}]", k + 1)));
            }
            Val::List(out)
        }
        Val::Dict(d) => {
            let n = d.len();
            let k = if records || keyed_map(v) { k } else { n };
            let mut out: IndexMap<String, Val> = IndexMap::new();
            for (key, x) in d.iter().take(k) {
                let plain = !key.is_empty() && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
                let p = path.filter(|_| plain).map(|p| format!("{p}.{key}"));
                out.insert(key.clone(), cap_nested(x, k, p.as_deref(), kept, records, cuts));
            }
            if n > k {
                *cuts += 1;
                let others: Vec<&str> = d.keys().skip(k).take(30).map(String::as_str).collect();
                let more = if n - k > 30 { format!(", and {} more", n - k - 30) } else { String::new() };
                let how = if kept { "find them in the original with pithio more --grep KEY" } else { "no copy kept; fetch the source again" };
                out.insert("…".to_string(), Val::Str(format!("{} more keys NOT shown ({}{more}): {how}", n - k, others.join(", "))));
            }
            Val::Dict(out)
        }
        other => other.clone(),
    }
}

fn preview_all(v: &Val, max: usize) -> Val {
    match v {
        Val::Str(s) if text::len(s) > max + 200 => {
            Val::Str(format!("{} [… {} more characters]", s.chars().take(max).collect::<String>(), text::len(s) - max))
        }
        Val::List(l) => Val::List(l.iter().map(|x| preview_all(x, max)).collect()),
        Val::Dict(d) => Val::Dict(d.iter().map(|(k, x)| (k.clone(), preview_all(x, max))).collect()),
        other => other.clone(),
    }
}

fn cap(obj: Val, focus: Option<&str>, max_items: usize, facet_tokens: usize) -> Res<(Val, Option<String>)> {
    let (n, path) = main_list(&obj, &mut Vec::new());
    let Some(path) = path.filter(|_| n > max_items) else {
        let (_, p2) = main_list(&obj, &mut Vec::new());
        if let Some(p) = p2 {
            if let Val::List(coll) = get_at(&obj, &p) {
                if n >= 10 {
                    let f = facets_within(coll, facet_tokens)?;
                    if !f.is_empty() {
                        return Ok((obj, Some(format!("all {n} items are shown below (no item left out); {f}"))));
                    }
                }
            }
        }
        return Ok((obj, None));
    };
    let coll = get_at(&obj, &path).clone();
    let joined = show_path(&path);
    let where_ = if joined.is_empty() { "top-level list".to_string() } else { joined };
    match &coll {
        Val::Dict(m) => {
            let keys: Vec<String> = m.keys().cloned().collect();
            let (keep, how): (Vec<usize>, &str) = match focus.filter(|f| !f.is_empty()) {
                Some(f) => {
                    let items: Vec<String> = keys.iter().map(|k| {
                        let mut one = IndexMap::new();
                        one.insert(k.clone(), m[k.as_str()].clone());
                        dumps(&Val::Dict(one), false)
                    }).collect();
                    (bm25_keep(&items, f, max_items), "most relevant to the focus")
                }
                None => ((0..max_items).collect(), "first"),
            };
            let kept: HashSet<usize> = keep.iter().copied().collect();
            let omitted: Vec<&String> = (0..n).filter(|i| !kept.contains(i)).map(|i| &keys[i]).collect();
            let mut note = format!("{n} entries in total in '{where_}'; showing only {} ({how}); {}", keep.len(),
                                   not_shown("entries", n, keep.len(), how == "first"));
            let avg = omitted.iter().map(|k| text::len(k)).sum::<usize>() as f64 / omitted.len().max(1) as f64;
            if avg <= 24.0 {
                note.push_str(&format!("; other keys: {}", omitted.iter().map(|k| k.as_str()).collect::<Vec<_>>().join(", ")));
            }
            let sub: IndexMap<String, Val> = keep.iter().map(|&i| (keys[i].clone(), m[keys[i].as_str()].clone())).collect();
            Ok((set_at(obj, &path, Val::Dict(sub)), Some(note)))
        }
        Val::List(items) => {
            let (keep, how): (Vec<usize>, &str) = match focus.filter(|f| !f.is_empty()) {
                Some(f) => {
                    let docs: Vec<String> = items.iter().map(|e| dumps(e, false)).collect();
                    (bm25_keep(&docs, f, max_items), "most relevant to the focus")
                }
                None => ((0..max_items).collect(), "first"),
            };
            let mut note = format!("{n} items in total in '{where_}'; showing only {} ({how}); {}", keep.len(),
                                   not_shown("items", n, keep.len(), how == "first"));
            let f = facets_within(items, facet_tokens)?;
            if !f.is_empty() {
                note.push_str(&format!("; {f}"));
            }
            let kept: Vec<Val> = if how != "first" {
                note.push_str("; '_item' = original position (1 = first)");
                keep.iter().map(|&i| match &items[i] {
                    Val::Dict(d) => {
                        let mut nd = IndexMap::new();
                        nd.insert("_item".to_string(), Val::Int((i + 1).to_string()));
                        for (k, v) in d { nd.insert(k.clone(), v.clone()); }
                        Val::Dict(nd)
                    }
                    other => other.clone(),
                }).collect()
            } else {
                keep.iter().map(|&i| items[i].clone()).collect()
            };
            Ok((set_at(obj, &path, Val::List(kept)), Some(note)))
        }
        _ => Ok((obj, None)),
    }
}


fn fold_repeats(lines: &[&str]) -> (Vec<String>, bool) {
    const MIN_FOLD: usize = 3;
    static ERRW: OnceLock<Regex> = OnceLock::new();
    let errw = ERRW.get_or_init(|| Regex::new(r"(?i)fail|error|exception|traceback|panic|fatal|denied|refused|timeout|warn|invalid|illegal|unauthori[sz]ed|forbidden|critical|severe|alert|break-in").unwrap());
    static IPV4: OnceLock<Regex> = OnceLock::new();
    let ipv4 = IPV4.get_or_init(|| Regex::new(r"\b(?:\d{1,3}\.){3}\d{1,3}\b").unwrap());
    let addresses = |hidden: &[&str], shown: &[String]| -> String {
        let mut counts: IndexMap<&str, usize> = IndexMap::new();
        for l in hidden {
            for m in ipv4.find_iter(l) {
                *counts.entry(m.as_str()).or_insert(0) += 1;
            }
        }
        counts.retain(|ip, _| !shown.iter().any(|s| s.contains(ip)));
        if counts.is_empty() {
            return String::new();
        }
        let n = counts.len();
        let mut v: Vec<(&str, usize)> = counts.into_iter().collect();
        v.sort_by_key(|x| std::cmp::Reverse(x.1));
        let list = v.iter().take(100).enumerate()
            .map(|(k, (ip, c))| if k < 20 { format!("{ip} ({c})") } else { ip.to_string() }).collect::<Vec<_>>().join(", ");
        if n > 100 { format!("; addresses in them: {list}, and {} more", n - 100) } else { format!("; addresses in them: {list}") }
    };
    static EVENT: OnceLock<Regex> = OnceLock::new();
    let event_re = EVENT.get_or_init(|| Regex::new(r"\b(?:\d{1,3}\.){3}\d{1,3}\b|\b(?:0x)?[0-9a-fA-F]{8,}\b|\d+").unwrap());
    let event = |l: &str| event_re.replace_all(l, "#").into_owned();
    static ERRLINE: OnceLock<Regex> = OnceLock::new();
    let errline = ERRLINE.get_or_init(|| Regex::new(r"^(?:E[\s\x1c-\x1f]|>[\s\x1c-\x1f]|[\s\x1c-\x1f]*--> |.*\bassert)").unwrap());
    static FRAME: OnceLock<Regex> = OnceLock::new();
    let frame = FRAME.get_or_init(|| Regex::new(r#"^(?:[\s\x1c-\x1f]*File "[^"\n]*", line [0-9]+|[\s\x1c-\x1f]+at [^\s\x1c-\x1f]|[\s\x1c-\x1f]+[0-9]+: [^\s\x1c-\x1f]|\t[^\s\x1c-\x1f]*\.go:[0-9]+)"#).unwrap());
    static FILELOC: OnceLock<Regex> = OnceLock::new();
    let fileloc = FILELOC.get_or_init(|| Regex::new(r#"[^\s:"'()<>]{1,200}\.[A-Za-z]{1,5}:[0-9]+"#).unwrap());
    let structural = |l: &str| errline.is_match(l) || frame.is_match(l) || fileloc.is_match(l);
    let mut out: Vec<String> = Vec::new();
    let mut lossy = false;
    let mut seen: HashSet<String> = HashSet::new();
    let mut hidden: Vec<&str> = Vec::new();
    let flush = |hidden: &mut Vec<&str>, out: &mut Vec<String>, lossy: &mut bool| {
        if hidden.is_empty() {
            return;
        }
        if hidden.len() < MIN_FOLD {
            out.extend(hidden.iter().map(|l| l.to_string()));
        } else {
            let note = addresses(hidden, out);
            let problems = hidden.iter().filter(|l| errw.is_match(l)).count();
            let p = if problems > 0 { format!(", {problems} of them warnings or errors") } else { String::new() };
            out.push(format!("[... {} more lines of the kinds shown above (other numbers){p}{note} ...]", hidden.len()));
            *lossy = true;
        }
        hidden.clear();
    };
    let mut i = 0;
    while i < lines.len() {
        let l = lines[i];
        let mut j = i;
        while j + 1 < lines.len() && lines[j + 1] == l {
            j += 1;
        }
        if j - i >= 2 {
            flush(&mut hidden, &mut out, &mut lossy);
            out.push(format!("{l}  [repeated {} times]", j - i + 1));
            seen.insert(event(l));
            i = j + 1;
            continue;
        }
        if text::strip(l).is_empty() || structural(l) || seen.insert(event(l)) {
            flush(&mut hidden, &mut out, &mut lossy);
            out.push(l.to_string());
        } else {
            hidden.push(l);
        }
        i += 1;
    }
    flush(&mut hidden, &mut out, &mut lossy);
    (out, lossy)
}

const LEVEL1: &str = "level 1, lossless";
const LEVEL2: &str = "level 2, repeats only: every kind of line is shown, repeats folded with exact counts";

pub(crate) fn problem_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"(?i)fail|error|exception|traceback|panic|fatal|denied|refused|timeout|warn|invalid|illegal|unauthori[sz]ed|forbidden|critical|severe|alert|break-in").unwrap())
}

pub(crate) fn line_kind(l: &str) -> String {
    static KIND: OnceLock<Regex> = OnceLock::new();
    let kind_re = KIND.get_or_init(|| Regex::new(concat!(r"\b[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}\b",
        r"|\b(?:\d{1,3}\.){3}\d{1,3}\b|\b(?:0x)?[0-9a-fA-F]{8,}\b|\d+")).unwrap());
    static RUNS: OnceLock<Regex> = OnceLock::new();
    let runs = RUNS.get_or_init(|| Regex::new(r"#(?:[-.:_/,]#)+").unwrap());
    runs.replace_all(&kind_re.replace_all(l, "#"), "#").into_owned()
}

fn log_digest(lines: &[&str], budget: usize) -> (String, String) {
    let n = lines.len();
    let kinds: Vec<String> = lines.iter().map(|l| line_kind(l)).collect();
    let prob: Vec<bool> = lines.iter().map(|l| problem_re().is_match(l)).collect();
    let blank: Vec<bool> = lines.iter().map(|l| l.trim().is_empty()).collect();
    let mut kind_of: IndexMap<&str, (usize, usize, usize)> = IndexMap::new();
    for (i, k) in kinds.iter().enumerate().filter(|(i, _)| !blank[*i]) {
        let e = kind_of.entry(k.as_str()).or_insert((i, i, 0));
        e.1 = i;
        e.2 += 1;
    }
    let cut = |s: &str, max: usize| if text::len(s) > max { format!("{}…", s.chars().take(max).collect::<String>()) } else { s.to_string() };
    let render = |sel: &BTreeSet<usize>, max_chars: usize| -> String {
        let mut out: Vec<String> = Vec::new();
        let mut next = 0;
        let gap = |a: usize, z: usize| -> String {
            let p = (a..z).filter(|&i| prob[i]).count();
            let p = if p > 0 { format!(", {p} of them naming a problem") } else { String::new() };
            format!("[… lines {}-{} NOT shown: {} lines{p}]", a + 1, z, z - a)
        };
        for &i in sel {
            if i > next {
                out.push(gap(next, i));
            }
            out.push(format!("{}: {}", i + 1, cut(lines[i], max_chars)));
            next = i + 1;
        }
        if next < n {
            out.push(gap(next, n));
        }
        out.join("\n")
    };
    let mut by_count: Vec<(&str, (usize, usize, usize))> = kind_of.iter().map(|(k, v)| (*k, *v)).collect();
    by_count.sort_by_key(|&(_, (f, _, c))| (std::cmp::Reverse(c), f));
    let table = |k: usize| -> String {
        let mut out = vec![format!("[kinds of line ({} in all), most frequent first: count, first and last line, the line with ids and numbers as #; \
                                    ! = names a problem]", by_count.len())];
        for (t, (f, l, c)) in by_count.iter().take(k) {
            out.push(format!("{c:>5}x lines {}-{}{}: {}", f + 1, l + 1, if prob[*f] { " !" } else { "" }, cut(t, 240)));
        }
        if k < by_count.len() {
            let rest: usize = by_count[k..].iter().map(|(_, (_, _, c))| c).sum();
            out.push(format!("[… {} rarer kinds ({rest} lines) NOT listed]", by_count.len() - k));
        }
        out.join("\n")
    };
    let edges: BTreeSet<usize> = (0..n.min(3)).chain(n.saturating_sub(3)..n).filter(|i| !blank[*i]).collect();
    let with = |parts: &[usize]| -> BTreeSet<usize> { let mut s = edges.clone(); s.extend(parts.iter().copied()); s };
    static IPV4: OnceLock<Regex> = OnceLock::new();
    let ipv4 = IPV4.get_or_init(|| Regex::new(r"\b(?:\d{1,3}\.){3}\d{1,3}\b").unwrap());
    let addresses = |view: &str, sel: &BTreeSet<usize>| -> String {
        let mut c: IndexMap<&str, usize> = IndexMap::new();
        for (_, l) in lines.iter().enumerate().filter(|(i, _)| !sel.contains(i)) {
            for m in ipv4.find_iter(l) {
                *c.entry(m.as_str()).or_insert(0) += 1;
            }
        }
        c.retain(|ip, _| !view.contains(ip));
        if c.is_empty() {
            return String::new();
        }
        let total = c.len();
        let mut v: Vec<(&str, usize)> = c.into_iter().collect();
        v.sort_by_key(|x| std::cmp::Reverse(x.1));
        let list = v.iter().take(60).map(|(ip, n)| format!("{ip} ({n})")).collect::<Vec<_>>().join(", ");
        let more = if total > 60 { format!(", and {} more", total - 60) } else { String::new() };
        format!("\n[addresses in the lines NOT shown: {list}{more}]")
    };
    let render = |sel: &BTreeSet<usize>, max_chars: usize| -> String { let v = render(sel, max_chars); let a = addresses(&v, sel); format!("{v}{a}") };
    let every_problem: Vec<usize> = (0..n).filter(|&i| prob[i]).collect();
    let all_firsts: Vec<usize> = kind_of.values().map(|v| v.0).collect();
    let problem_firsts: Vec<usize> = kind_of.values().filter(|v| prob[v.0]).map(|v| v.0).collect();
    let head = "the first and last 3 lines";
    let mut both = every_problem.clone();
    both.extend(&all_firsts);
    let t1 = render(&with(&both), 400);
    if ntok(&t1) <= budget {
        return (t1, format!("{head}, every line naming a problem (fail, error, warn, denied, timeout, ...), and the first line of every other kind of line"));
    }
    let lines_part = render(&with(&problem_firsts), 300);
    let t2 = format!("{lines_part}\n{}", table(by_count.len()));
    if ntok(&t2) <= budget {
        return (t2, format!("{head} and the first line of every kind of line naming a problem; then every kind of line with its count and lines"));
    }
    if ntok(&lines_part) + 60 <= budget {
        let (mut lo, mut hi) = (0, by_count.len());
        let fits = |k: usize| ntok(&format!("{lines_part}\n{}", table(k))) <= budget;
        while lo < hi {
            let mid = (lo + hi).div_ceil(2);
            if fits(mid) { lo = mid } else { hi = mid - 1 }
        }
        return (format!("{lines_part}\n{}", table(lo)),
                format!("{head} and the first line of every kind of line naming a problem; then the {lo} most frequent of the {} kinds of line with \
                         their counts and lines", by_count.len()));
    }
    let fitp = |k: usize| render(&with(&problem_firsts[..k]), 160);
    let (mut lo, mut hi) = (0, problem_firsts.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if ntok(&fitp(mid)) <= budget { lo = mid } else { hi = mid - 1 }
    }
    (fitp(lo), format!("{head} and the first line of {lo} of the {} kinds of line naming a problem", problem_firsts.len()))
}

fn logs(text: &str, t_in: usize, store: &Store, settings: &Settings) -> Res<Outcome> {
    static ANSI: OnceLock<Regex> = OnceLock::new();
    let ansi = ANSI.get_or_init(|| Regex::new(r"\x1b\[[0-9;?]*[ -/]*[@-~]").unwrap());
    let cleaned = ansi.replace_all(text, "");
    static DLD: OnceLock<Regex> = OnceLock::new();
    static DLING: OnceLock<Regex> = OnceLock::new();
    let dld = DLD.get_or_init(|| Regex::new(r"^Downloaded from (\S+): (\S+) \(").unwrap());
    let dling = DLING.get_or_init(|| Regex::new(r"^Downloading from (\S+): (\S+)$").unwrap());
    let all: Vec<&str> = cleaned.split('\n').collect();
    if let Some(rows) = crate::fields::structured(&all) {
        if t_in <= settings.full_view_tokens {
            return Ok(same(text, t_in, "passthrough(field lines: fit)"));
        }
        let (view, how) = crate::fields::digest(&all, &rows, settings.full_view_tokens.saturating_sub(250));
        let handle = put(store, text)?;
        let out = format!("[pithio: NOTE level 3, focused: {} lines with the same fields; shown: {how}; the other lines are NOT shown \
                           here, do not guess them: fetch lines with --start LINE --lines COUNT]\n{view}\n[pithio: original {t_in} tokens: {}]",
                          all.len(), more(&handle));
        let t_out = ntok(&out);
        if t_out < t_in {
            return Ok(Outcome { text: out, tokens_in: t_in, tokens_out: t_out, method: "fields-digest".into() });
        }
        return Ok(same(text, t_in, "passthrough(no gain)"));
    }
    let fetched: HashSet<(&str, &str)> = all.iter().filter_map(|l| dld.captures(l))
        .map(|c| (c.get(1).unwrap().as_str(), c.get(2).unwrap().as_str())).collect();
    let lines: Vec<&str> = all.iter().copied().filter(|l| !dling.captures(l)
        .is_some_and(|c| fetched.contains(&(c.get(1).unwrap().as_str(), c.get(2).unwrap().as_str())))).collect();
    let starts = all.len() - lines.len();
    let (out, lossy) = fold_repeats(&lines);
    let body = out.join("\n");
    let dl = if starts > 0 { format!("; {starts} 'Downloading from' lines removed (each has its 'Downloaded from' line)") } else { String::new() };
    let level = if lossy || starts > 0 { LEVEL2 } else { LEVEL1 };
    if ntok(&body) > settings.full_view_tokens {
        let (digest, how) = log_digest(&all, settings.full_view_tokens.saturating_sub(250));
        let handle = put(store, text)?;
        let out_text = format!("[pithio: NOTE level 3, focused: {} lines; shown with their line numbers: {how}; the rest is NOT shown \
                                here, do not guess it: fetch lines with --start LINE --lines COUNT]\n{digest}\n[pithio: original {t_in} tokens: {}]",
                               all.len(), more(&handle));
        let t_out = ntok(&out_text);
        if t_out < t_in {
            return Ok(Outcome { text: out_text, tokens_in: t_in, tokens_out: t_out, method: "logs-digest".into() });
        }
    }
    if body == text {
        return Ok(same(text, t_in, "passthrough(logs: nothing repeated)"));
    }
    let handle = put(store, text)?;
    let out_text = format!("{body}\n[pithio: {level}{dl}; original {t_in} tokens: {}]", more(&handle));
    let t_out = ntok(&out_text);
    if t_out >= t_in {
        return Ok(same(text, t_in, "passthrough(no gain)"));
    }
    Ok(Outcome { text: out_text, tokens_in: t_in, tokens_out: t_out,
                 method: format!("logs-collapsed{}", if lossy { "(lossy)" } else { "(lossless)" }) })
}


fn group_keys(rows: &[Vec<String>]) -> Option<Vec<usize>> {
    let width = rows.first()?.len();
    if rows.iter().any(|r| r.len() != width) {
        return None;
    }
    let keys: Vec<usize> = (0..width).filter(|&c| {
        let runs = 1 + rows.windows(2).filter(|w| w[0][c] != w[1][c]).count();
        rows.len() >= 3 * runs
    }).collect();
    if keys.is_empty() || keys.len() == width { None } else { Some(keys) }
}

fn group_index(header: &[String], body: &[Vec<String>], delim: char, cap: usize) -> Option<String> {
    let keys = group_keys(body)?;
    let mut groups: Vec<(Vec<String>, usize, usize)> = Vec::new();
    for (i, r) in body.iter().enumerate() {
        let k: Vec<String> = keys.iter().map(|&c| r[c].clone()).collect();
        match groups.last_mut() {
            Some(g) if g.0 == k => g.2 = i + 1,
            _ => groups.push((k, i + 1, i + 1)),
        }
    }
    if groups.len() < 2 {
        return None;
    }
    let names = keys.iter().map(|&c| header.get(c).cloned().unwrap_or_else(|| format!("column {}", c + 1))).collect::<Vec<_>>();
    let mut list = String::new();
    let mut listed = 0;
    for (k, a, b) in &groups {
        let item = format!("{} (rows {a}-{b})", crate::csv::write_row(k, delim));
        if text::len(&list) + text::len(&item) > cap {
            break;
        }
        if !list.is_empty() {
            list.push_str("; ");
        }
        list.push_str(&item);
        listed += 1;
    }
    let rest = if listed < groups.len() { format!("; and {} more groups", groups.len() - listed) } else { String::new() };
    Some(format!("rows come in {} groups of consecutive rows sharing {}: {list}{rest}", groups.len(), names.join(", ")))
}

fn row_names(header: &[String], body: &[Vec<String>], shown: &[usize], cap: usize) -> Option<String> {
    let width = body.first()?.len();
    let col = (0..width).find(|&c| {
        let names: Vec<&str> = body.iter().map(|r| r.get(c).map(String::as_str).unwrap_or("")).collect();
        let distinct: HashSet<&str> = names.iter().copied().filter(|s| !s.is_empty()).collect();
        let avg = names.iter().map(|s| text::len(s)).sum::<usize>() / names.len().max(1);
        let numeric = names.iter().filter(|s| s.parse::<f64>().is_ok()).count() * 2 > names.len();
        let h = header.get(c).map(|h| h.to_ascii_lowercase()).unwrap_or_default();
        let id_like = c == 0 || ["id", "no", "number", "num", "code", "key"].iter().any(|w| h == *w || h.ends_with(&format!("_{w}")) || h.ends_with(w) && h.len() > w.len() && *w == "id");
        distinct.len() * 10 >= names.len() * 9 && avg <= 40 && avg > 0 && (!numeric || id_like)
    })?;
    let names: Vec<&str> = body.iter().map(|r| r.get(col).map(String::as_str).unwrap_or("")).collect();
    let shown: HashSet<usize> = shown.iter().copied().collect();
    let (mut list, mut listed, mut hidden) = (String::new(), 0, 0);
    for (i, s) in names.iter().enumerate().filter(|(i, _)| !shown.contains(i)) {
        hidden += 1;
        let item = format!("{s} ({})", i + 1);
        if text::len(&list) + text::len(&item) <= cap {
            if !list.is_empty() {
                list.push_str(", ");
            }
            list.push_str(&item);
            listed += 1;
        }
    }
    let rest = if listed < hidden { format!(", and {} more", hidden - listed) } else { String::new() };
    let name = header.get(col).cloned().unwrap_or_else(|| format!("column {}", col + 1));
    Some(format!("the rows NOT shown, by '{name}' with their row number: {list}{rest}"))
}

fn regroup(lines: &[&str], delim: char) -> Option<(String, Vec<usize>, usize)> {
    let rows: Vec<Vec<&str>> = lines.iter().map(|l| crate::csv::raw_fields(l, delim)).collect::<Option<_>>()?;
    let width = rows.first()?.len();
    if rows.len() < 6 || width < 2 || rows.iter().any(|r| r.len() != width) {
        return None;
    }
    let owned: Vec<Vec<String>> = rows.iter().map(|r| r.iter().map(|f| f.to_string()).collect()).collect();
    let keys = group_keys(&owned)?;
    let d = delim.to_string();
    let part = |r: &[&str], key: bool| -> String {
        (0..width).filter(|c| keys.contains(c) == key).map(|c| r[c]).collect::<Vec<_>>().join(&d)
    };
    let mut out: Vec<String> = Vec::with_capacity(rows.len() + rows.len() / 3);
    let mut groups = 0;
    let mut prev: Option<String> = None;
    for r in &rows {
        let k = part(r, true);
        if prev.as_ref() != Some(&k) {
            out.push(format!("> {k}"));
            groups += 1;
            prev = Some(k);
        }
        let rest = part(r, false);
        if rest.starts_with('>') {
            return None;
        }
        out.push(rest);
    }
    let mut cur: Vec<&str> = Vec::new();
    let mut back: Vec<String> = Vec::with_capacity(rows.len());
    for l in &out {
        if let Some(g) = l.strip_prefix("> ") {
            cur = crate::csv::raw_fields(g, delim)?;
            continue;
        }
        let rest = crate::csv::raw_fields(l, delim)?;
        if cur.len() + rest.len() != width {
            return None;
        }
        let (mut ki, mut ri) = (cur.iter(), rest.iter());
        let row: Vec<&str> = (0..width).map(|c| if keys.contains(&c) { ki.next() } else { ri.next() }.copied().unwrap_or("")).collect();
        back.push(row.join(&d));
    }
    if back.len() != lines.len() || back.iter().zip(lines).any(|(a, b)| a != b) {
        return None;
    }
    Some((out.join("\n"), keys, groups))
}

fn table(text: &str, t_in: usize, store: &Store, settings: &Settings, focus: Option<&str>) -> Res<Outcome> {
    let stripped = text.trim_matches('\n');
    let lines: Vec<&str> = stripped.split('\n').collect();
    let quoted = crate::detect::quoted_records(&lines);
    let (delim, pre, lines, rows) = if let Some(d) = quoted {
        (d, String::new(), lines.clone(), crate::csv::read(stripped, d).map_err(ValErr)?)
    } else {
        let (mut best, mut delim) = (0usize, ',');
        for d in [',', '\t', ';', '|'] {
            let (count, n) = crate::csv::usual_count(&lines[..lines.len().min(30)], d);
            if count > 0 && n > best {
                best = n;
                delim = d;
            }
        }
        let (usual, _) = crate::csv::usual_count(&lines[..lines.len().min(30)], delim);
        let skip = lines.iter().take(10).take_while(|l| text::strip(l).is_empty() || crate::detect::sep_count(l, delim) != usual).count();
        let pre = if skip == 0 { String::new() } else { format!("{}\n", lines[..skip].join("\n")) };
        let lines: Vec<&str> = lines[skip..].to_vec();
        let stripped = &stripped[stripped.len() - lines.join("\n").len()..];
        let rows = crate::csv::read(stripped, delim).map_err(ValErr)?;
        (delim, pre, lines, rows)
    };
    if rows.len() < 2 {
        return Ok(same(text, t_in, "passthrough(table)"));
    }
    if let Some((grouped, keys, groups)) = regroup(&lines, delim).filter(|_| quoted.is_none()) {
        let cols = |key: bool| (0..rows[0].len()).filter(|c| keys.contains(c) == key).map(|c| (c + 1).to_string()).collect::<Vec<_>>().join(", ");
        let handle = put(store, text)?;
        let out = format!("[pithio: {LEVEL1}: every row is shown; columns {} are written once on each \"> \" line for the rows \
                           under it ({groups} groups), and each row line gives columns {}]\n{pre}{grouped}\n[pithio: original {t_in} tokens: {}]",
                          cols(true), cols(false), more(&handle));
        let t_out = ntok(&out);
        if t_out * 100 <= t_in * 85 && t_out <= settings.full_view_tokens {
            return Ok(Outcome { text: out, tokens_in: t_in, tokens_out: t_out, method: "table-grouped(lossless)".into() });
        }
    }
    let header = rows[0].clone();
    let body: Vec<Vec<String>> = rows[1..].to_vec();
    let n = body.len();
    if n <= settings.max_rows || t_in <= settings.full_view_tokens {
        return Ok(same(text, t_in, "passthrough(table: fits)"));
    }
    let dicts: Vec<Val> = body.iter().map(|r| {
        let mut d = IndexMap::new();
        for (h, v) in header.iter().zip(r) {
            d.insert(h.clone(), Val::Str(v.clone()));
        }
        Val::Dict(d)
    }).collect();
    let budget = settings.full_view_tokens;
    let f = facets_within(&dicts, budget * 3 / 10)?;
    let idx_chars = budget / 5 * 3;
    let per_row = (t_in / n.max(1)).max(1);
    let d = delim.to_string();
    let min_rows = settings.max_rows.min(5);
    let mut room = budget.saturating_sub(ntok(&f) + budget / 5 + 300);
    let handle = put(store, text)?;
    loop {
        let max_rows = (room / per_row).clamp(min_rows, settings.max_rows);
        let (keep, how): (Vec<usize>, &str) = match focus.filter(|f| !f.is_empty()) {
            Some(fo) => (bm25_keep(&body.iter().map(|r| r.join(" ")).collect::<Vec<_>>(), fo, max_rows), "most relevant to the focus"),
            None => ((0..max_rows).collect(), "first"),
        };
        let numbered = how != "first";
        let kept = if lines.len() == n + 1 {
            let mut kl: Vec<String> = if numbered { vec![format!("row#{d}{}", lines[0])] } else { vec![lines[0].to_string()] };
            for &i in &keep {
                kl.push(if numbered { format!("{}{d}{}", i + 1, lines[i + 1]) } else { lines[i + 1].to_string() });
            }
            kl.join("\n")
        } else {
            let (hdr, bdy): (Vec<String>, Vec<Vec<String>>) = if numbered {
                (std::iter::once("row#".to_string()).chain(header.iter().cloned()).collect(),
                 body.iter().enumerate().map(|(i, r)| std::iter::once((i + 1).to_string()).chain(r.iter().cloned()).collect()).collect())
            } else {
                (header.clone(), body.clone())
            };
            let mut buf = vec![crate::csv::write_row(&hdr, delim)];
            for &i in &keep {
                buf.push(crate::csv::write_row(&bdy[i], delim));
            }
            (buf.join("\n") + "\n").trim_end_matches('\n').to_string()
        };
        let mut note = format!("{n} rows in total; showing only {} ({how}){}; {}", keep.len(),
                               if numbered { "; row# = original row number (1 = first data row)" } else { "" },
                               not_shown("rows", n, keep.len(), how == "first"));
        if !f.is_empty() {
            note.push_str(&format!("; {f}"));
        }
        if let Some(names) = row_names(&header, &body, &keep, idx_chars) {
            note.push_str(&format!("; {names}"));
        } else if let Some(index) = group_index(&header, &body, delim, idx_chars) {
            note.push_str(&format!("; {index}"));
        }
        let out = format!("[pithio: NOTE level 3, focused: {note}]\n{pre}{kept}\n[pithio: original {t_in} tokens: {}]", more(&handle));
        let t_out = ntok(&out);
        if t_out <= budget || max_rows <= min_rows {
            if t_out >= t_in {
                return Ok(same(text, t_in, "passthrough(no gain)"));
            }
            return Ok(Outcome { text: out, tokens_in: t_in, tokens_out: t_out, method: "table-capped".into() });
        }
        room = room * 2 / 3;
    }
}


#[allow(clippy::too_many_arguments)]
fn prose_sel(text: &str, t_in: usize, store: &Store, settings: &Settings, focus: Option<&str>,
             original: Option<(&str, usize)>, what: &str) -> Res<Option<Outcome>> {
    let (src, t_src) = original.unwrap_or((text, t_in));
    let focus = focus.filter(|f| !f.is_empty()).or(settings.question.as_deref().filter(|q| !q.trim().is_empty()));
    let none = |why: &str| -> Option<Outcome> { if original.is_none() { Some(same(text, t_in, why)) } else { None } };
    if settings.source_file {
        return Ok(none("passthrough(local file)"));
    }
    let finish = |out: String, method: String| -> Option<Outcome> {
        let t_out = ntok(&out);
        if t_out >= t_src { Some(same(src, t_src, "passthrough(no gain)")) } else {
            Some(Outcome { text: out, tokens_in: t_src, tokens_out: t_out, method }) }
    };
    let over = t_in > settings.full_view_tokens;
    if let Some(f) = focus.filter(|_| (over || settings.prose) && t_in >= settings.prose_min_tokens) {
        let keep = if over { settings.prose_keep.min(settings.full_view_tokens.saturating_sub(300) as f64 / t_in as f64) } else { settings.prose_keep };
        let (body, n, k) = crate::prose::select(text, f, keep);
        if k < n {
            let handle = put(store, src)?;
            return Ok(finish(format!("[pithio: NOTE level 3, focused: {what}: kept {k} of {n} paragraphs most relevant to the focus; \
                                      the other paragraphs are NOT shown here, do not guess them: fetch the left-out ones on a topic with about TEXT]\n{body}\n[pithio: original {t_src} tokens: {}]", more(&handle)),
                             format!("prose-selected({})", settings.prose_method)));
        }
    }
    if over {
        if let Some((body, n, how)) = crate::prose::outline(text, settings.full_view_tokens.saturating_sub(300)) {
            let lines_of = if original.is_some() { format!("the Markdown text, kept as {}", more(&put(store, text)?)) } else { "this output".to_string() };
            let handle = put(store, src)?;
            return Ok(finish(format!("[pithio: NOTE level 3, outline of {n} blocks: {how}; the rest is NOT shown here, do not guess it: \
                                      fetch the lines named in [… ] from {lines_of} with --start LINE --lines COUNT]\n{body}\n\
                                      [pithio: original {t_src} tokens: {}]", more(&handle)), "prose-outline".into()));
        }
    }
    if let Some((body, folded)) = crate::prose::fold_repeated_paragraphs(text) {
        let handle = put(store, src)?;
        return Ok(finish(format!("{body}\n[pithio: {LEVEL2_PROSE}: {folded} repeated paragraph{} shown once; original {t_src} tokens: {}]",
                                 if folded > 1 { "s" } else { "" }, more(&handle)), "prose-repeats".into()));
    }
    Ok(none("passthrough(prose)"))
}

const LEVEL2_PROSE: &str = "level 2, repeats only: every paragraph is shown, paragraphs repeated exactly are folded";

/// Question-aware selection of a document or retrieved passages (the library's text mode): the paragraphs most
/// relevant to `query` kept verbatim. Safe mode as everywhere: a text that looks like it holds a secret is shortened
/// without keeping its original.
pub fn select_text(text: &str, t_in: usize, store: &Store, settings: &Settings, query: &str) -> Res<Outcome> {
    let secret = store.keeps() && crate::safety::sensitive(text).is_some();
    let unstored = Store::unstored();
    let store = if secret { &unstored } else { store };
    let s = Settings { prose: true, ..settings.clone() };
    Ok(prose_sel(text, t_in, store, &s, Some(query), None, "text")?.unwrap_or_else(|| same(text, t_in, "passthrough(prose)")))
}

fn html(text: &str, t_in: usize, store: &Store, settings: &Settings, focus: Option<&str>) -> Res<Outcome> {
    let Some(md) = crate::html::main_content_markdown(text, settings.html_links) else {
        return Ok(same(text, t_in, "passthrough(html: no main content)"));
    };
    if text::strip(&md).is_empty() {
        return Ok(same(text, t_in, "passthrough(html: no main content)"));
    }
    if let Some(sel) = prose_sel(&md, ntok(&md), store, settings, focus, Some((text, t_in)), "web page main content")? {
        return Ok(Outcome { text: sel.text, tokens_in: t_in, tokens_out: sel.tokens_out, method: format!("html->markdown+{}", sel.method) });
    }
    let handle = put(store, text)?;
    let out = format!("{}\n[pithio: level 2, main content: the page's main text in full; navigation, scripts and page chrome removed; original {t_in} tokens: {}]", text::strip(&md), more(&handle));
    let t_out = ntok(&out);
    if t_out >= t_in {
        return Ok(same(text, t_in, "passthrough(no gain)"));
    }
    Ok(Outcome { text: out, tokens_in: t_in, tokens_out: t_out, method: "html->markdown".into() })
}

fn aligned(text: &str) -> Option<(String, String)> {
    let (lines, h, header, rows) = aligned_rows(text)?;
    let mut table = vec![header.join("|")];
    for (_, r) in &rows {
        table.push(r.join("|"));
    }
    Some((lines[..h].join("\n"), table.join("\n")))
}

#[allow(clippy::type_complexity)]
pub(crate) fn aligned_rows(text: &str) -> Option<(Vec<&str>, usize, Vec<String>, Vec<(usize, Vec<String>)>)> {
    let lines: Vec<&str> = text.trim_end().split('\n').map(|l| l.trim_end_matches('\r')).collect();
    let rule = |l: &str| { let t = l.trim(); t.len() >= 3 && t.chars().all(|c| matches!(c, '-' | '=' | ' ')) && t.split_whitespace().count() >= 2 };
    let caps = |l: &str| {
        let cols: Vec<&str> = l.split("  ").map(str::trim).filter(|c| !c.is_empty()).collect();
        cols.len() >= 3 && !l.starts_with(' ') && cols.iter().all(|c| c.chars().any(|ch| ch.is_ascii_uppercase())
            && c.chars().all(|ch| ch.is_ascii_uppercase() || ch.is_ascii_digit() || " %-_/()".contains(ch)))
    };
    let starts = |l: &str, gap: usize| -> Vec<usize> {
        let cs: Vec<char> = l.chars().collect();
        (0..cs.len()).filter(|&i| cs[i] != ' ' && (i == 0 || (i >= gap && cs[i - gap..i].iter().all(|c| *c == ' ')))).collect()
    };
    let (h, cols, first_row) = (0..lines.len().min(10)).find_map(|i| {
        if i + 1 < lines.len() && !lines[i].trim().is_empty() && rule(lines[i + 1]) {
            Some((i, starts(lines[i + 1], 1), i + 2))
        } else if caps(lines[i]) {
            Some((i, starts(lines[i], 2), i + 1))
        } else {
            None
        }
    })?;
    let numbered: Vec<(usize, &str)> = lines.iter().copied().enumerate().skip(first_row).filter(|(_, l)| !l.trim().is_empty()).collect();
    let rows: Vec<&str> = numbered.iter().map(|(_, l)| *l).collect();
    if cols.len() < 2 || rows.len() < 5 {
        return None;
    }
    let grid: Vec<Vec<char>> = std::iter::once(lines[h]).chain(rows.iter().copied()).map(|l| l.chars().collect()).collect();
    let blank = |p: usize| grid.iter().all(|cs| p >= cs.len() || cs[p] == ' ');
    let mut cols = cols;
    for k in 1..cols.len() {
        let (lo, mut p) = (cols[k - 1] + 1, cols[k]);
        while p > lo && !blank(p - 1) {
            p -= 1;
        }
        if !blank(p - 1) {
            return None;
        }
        cols[k] = p;
    }
    let split = |l: &str| -> Option<Vec<String>> {
        let cs: Vec<char> = l.chars().collect();
        let mut out = Vec::with_capacity(cols.len());
        for (k, &p) in cols.iter().enumerate() {
            if p > 0 && p <= cs.len() && cs[p - 1] != ' ' {
                return None;
            }
            let end = cols.get(k + 1).copied().unwrap_or(cs.len()).min(cs.len());
            let f: String = if p < cs.len() { cs[p..end.max(p)].iter().collect() } else { String::new() };
            if f.contains('|') {
                return None;
            }
            out.push(f.trim().to_string());
        }
        let squeeze = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
        if squeeze(l) != squeeze(&out.concat()) {
            return None;
        }
        Some(out)
    };
    let header = split(lines[h])?;
    let mut out = Vec::with_capacity(rows.len());
    for (i, r) in &numbered {
        out.push((*i, split(r)?));
    }
    Some((lines, h, header, out))
}

fn config(text: &str, t_in: usize, store: &Store, settings: &Settings) -> Res<Outcome> {
    if settings.source_file || t_in <= settings.full_view_tokens {
        return Ok(same(text, t_in, "passthrough(config: fits)"));
    }
    let lf = text.replace("\r\n", "\n");
    let room = settings.full_view_tokens.saturating_sub(300);
    let kind = crate::structure::kind(&lf).unwrap_or("yaml");
    let share = if kind == "makefile" { room / 2 } else { room * 3 / 4 };
    let (view, depth) = crate::structure::outline(&lf, share);
    let shown: BTreeSet<usize> = view.lines().filter_map(|l| l.split_once(": ").and_then(|(n, _)| n.trim().parse::<usize>().ok()))
        .map(|n| n - 1).collect();
    let left = room.saturating_sub(ntok(&view));
    let idx = [3, 2, 1].iter().filter_map(|k| crate::structure::hidden_names(&lf, kind, &shown, left * k))
        .find(|idx| ntok(idx) <= left);
    let view = match idx { Some(idx) => format!("{view}\n{idx}"), None => view };
    let how = match depth {
        Some(0) => "every line at the top level (no indentation)".to_string(),
        Some(d) => format!("every line indented by at most {d} spaces"),
        None => "the first top-level lines that fit".to_string(),
    };
    let handle = put(store, text)?;
    let out = format!("[pithio: NOTE level 3, outline of a config or markup file: {how}, each with its line number; deeper lines \
                       are NOT shown here, do not guess them: fetch the lines named in [… ] with --start LINE --lines COUNT]\n\
                       {view}\n[pithio: original {t_in} tokens: {}]", more(&handle));
    let t_out = ntok(&out);
    if t_out >= t_in {
        return Ok(same(text, t_in, "passthrough(no gain)"));
    }
    Ok(Outcome { text: out, tokens_in: t_in, tokens_out: t_out, method: "config-outline".into() })
}

fn search_results(text: &str, plain: &str, t_in: usize, store: &Store, settings: &Settings) -> Res<Outcome> {
    let lf = plain.replace("\r\n", "\n");
    let budget = settings.full_view_tokens;
    if let Some((view, files, matches)) = crate::search::grouped(&lf) {
        let handle = put(store, text)?;
        let out = format!("[pithio: {LEVEL1}: {matches} matches in {files} files, grouped by file: each file's path once, then its \
                           matches as 'line: text' ('line- text' for context lines), CRLF rendered as LF and trailing line endings omitted]\n{view}\n[pithio: original {t_in} tokens: {}]", more(&handle));
        let t_out = ntok(&out);
        if t_out * 100 <= t_in * 90 && t_out <= budget {
            return Ok(Outcome { text: out, tokens_in: t_in, tokens_out: t_out, method: "search-grouped(lossless)".into() });
        }
    }
    if t_in <= budget {
        return Ok(same(text, t_in, "passthrough(search results: fit)"));
    }
    let Some((view, shown, listed, files)) = crate::search::focused(&lf, budget.saturating_sub(300)) else {
        return Ok(same(text, t_in, "passthrough(search results)"));
    };
    let handle = put(store, text)?;
    let listed_note = if listed < files { format!("{listed} of the {files} files listed") } else { format!("every file listed ({files})") };
    let out = format!("[pithio: NOTE level 3, focused: search results; {listed_note} with its number of matches and their line numbers; \
                       {shown} matches shown exactly; the other matches are NOT shown here, do not guess them: fetch them with --grep TEXT \
                       (or read the file at the line numbers listed)]\n{view}\n[pithio: original {t_in} tokens: {}]", more(&handle));
    let t_out = ntok(&out);
    if t_out >= t_in {
        return Ok(same(text, t_in, "passthrough(no gain)"));
    }
    Ok(Outcome { text: out, tokens_in: t_in, tokens_out: t_out, method: "search-focused".into() })
}

fn ndjson(text: &str) -> Option<String> {
    let lines: Vec<&str> = text.split('\n').map(str::trim).filter(|l| !l.is_empty()).collect();
    if lines.len() < 5 || !lines.iter().all(|l| l.starts_with('{') && l.ends_with('}')) {
        return None;
    }
    if !lines.iter().all(|l| matches!(json::loads(l), Ok(Val::Dict(_)))) {
        return None;
    }
    Some(format!("[{}]", lines.join(",\n")))
}


/// JSON after a short preamble ("Contents of https://...:"), possibly cut off by the source in a top-level array and
/// followed by a trailer ("<error>Content truncated..."). Returns (preamble, JSON of the complete part, the partial last
/// record exactly as given, trailer). None for anything else.
pub fn json_with_preamble(text: &str) -> Option<(String, String, String, String)> {
    let lines: Vec<&str> = text.split('\n').collect();
    let start = lines.iter().take(5).position(|l| l.starts_with('[') || l.starts_with('{'))?;
    if start == 0 || lines[..start].iter().any(|l| l.len() > 300) {
        return None;
    }
    let mut end = lines.len();
    while end > start + 1 {
        let l = lines[end - 1].trim();
        if l.is_empty() || l.starts_with("<error>") || l.to_ascii_lowercase().contains("content truncated") {
            end -= 1;
        } else {
            break;
        }
    }
    let pre = lines[..start].join("\n");
    let body = lines[start..end].join("\n");
    let post = lines[end..].join("\n");
    if json::loads(body.trim()).is_ok() {
        return Some((pre, body.trim().to_string(), String::new(), post));
    }
    if !body.starts_with('[') {
        return None;
    }
    let (mut depth, mut in_str, mut esc, mut last_comma) = (0i32, false, false, None);
    for (i, c) in body.char_indices() {
        if in_str {
            if esc { esc = false } else if c == '\\' { esc = true } else if c == '"' { in_str = false }
            continue;
        }
        match c {
            '"' => in_str = true,
            '[' | '{' => depth += 1,
            ']' | '}' => depth -= 1,
            ',' if depth == 1 => last_comma = Some(i),
            _ => {}
        }
        if depth == 0 {
            return None;
        }
    }
    let cut = last_comma?;
    let complete = format!("{}]", &body[..cut]);
    json::loads(&complete).ok()?;
    Some((pre, complete, body[cut + 1..].trim_start().to_string(), post))
}

fn keep_whole(text: &str, t_in: usize, inner: &Outcome) -> Option<Outcome> {
    let m = &inner.method;
    let why = m.find("safe(").map(|i| m[i..].to_string())
        .or_else(|| m.contains("+unstored").then(|| "safe(unstored)".to_string()))
        .or_else(|| m.contains("kept-secret-lines").then(|| "safe(kept-secret-lines)".to_string()))?;
    Some(same(text, t_in, &why))
}

pub(crate) fn ci_re() -> &'static Regex {
    static GH: OnceLock<Regex> = OnceLock::new();
    GH.get_or_init(|| Regex::new(r"^(?:([^\t\n]+)\t([^\t\n]+)\t)?(?:\x{FEFF}?(\d{4}-\d\d-\d\d)T(\d\d:\d\d:\d\d)(?:\.\d+)?Z ?)?(.*)$").unwrap())
}

fn caps<'a>(gh: &Regex, l: &'a str) -> Option<regex::Captures<'a>> {
    gh.captures(l).filter(|c| c.get(1).is_some() || c.get(3).is_some())
}

/// A GitHub Actions log: at least 20 non-blank lines, 80 % of them with the job / step / timestamp prefix. A log whose
/// lines carry only a timestamp counts only with GitHub's own `##[group]` / `##[error]`-style markers, so an
/// application log with ISO timestamps is not mistaken for one (its timestamps cut and safe mode relaxed).
pub fn ci_detect(text: &str) -> bool {
    let gh = ci_re();
    let (mut nonblank, mut hits, mut tabbed) = (0usize, 0usize, 0usize);
    for l in text.split('\n') {
        if !l.trim().is_empty() {
            nonblank += 1;
            if let Some(c) = caps(gh, l) {
                hits += 1;
                tabbed += c.get(1).is_some() as usize;
            }
        }
    }
    let shape = nonblank >= 20 && hits as f64 >= 0.8 * nonblank as f64;
    shape && (tabbed as f64 >= 0.8 * nonblank as f64 || text.contains("##[group]") || text.contains("##[endgroup]")
              || text.contains("##[error]"))
}

pub fn ci_log(text: &str) -> Option<(String, String)> {
    if !ci_detect(text) {
        return None;
    }
    let gh = ci_re();
    let lines: Vec<&str> = text.split('\n').collect();
    let mut out: Vec<String> = Vec::new();
    let mut cur: Option<(String, String)> = None;
    let (mut head_at, mut last_time, mut groups) = (0usize, String::new(), 0usize);
    let close = |out: &mut Vec<String>, at: usize, last: &str| {
        if let Some(h) = out.get_mut(at) {
            *h = h.replacen("{END}", last, 1);
        }
    };
    for l in &lines {
        let Some(c) = caps(gh, l) else {
            out.push(l.to_string());
            continue;
        };
        let key = (c.get(1).map_or("", |m| m.as_str()).to_string(), c.get(2).map_or("", |m| m.as_str()).to_string());
        let time = c.get(4).map_or(last_time.clone(), |m| m.as_str().to_string());
        let date = c.get(3).map_or("", |m| m.as_str());
        if cur.as_ref() != Some(&key) {
            if cur.is_some() {
                close(&mut out, head_at, &last_time);
            }
            let label = match (key.0.is_empty(), key.1.is_empty()) {
                (true, _) => String::new(),
                (false, true) => format!("{} | ", key.0),
                (false, false) => format!("{} | {} | ", key.0, key.1),
            };
            head_at = out.len();
            out.push(if date.is_empty() { format!("== {label}(no timestamp) ==") }
                     else { format!("== {label}{date} {time}-{{END}} UTC ==") });
            groups += 1;
            cur = Some(key);
        }
        last_time = time;
        out.push(c.get(5).unwrap().as_str().to_string());
    }
    close(&mut out, head_at, &last_time);
    static CARET: OnceLock<Regex> = OnceLock::new();
    let caret = CARET.get_or_init(|| Regex::new(r"\^\[\[[0-9;?]*[A-Za-z]").unwrap());
    let mut body = out.join("\n");
    let colours = caret.find_iter(&body).count();
    if colours > 0 {
        body = caret.replace_all(&body, "").into_owned();
    }
    let (body, folded, folded_lines) = fold_quiet(&body);
    let note = format!("CI log: the job / step / timestamp prefix of each line replaced by {groups} step header{} (first and last time of each kept){}{}",
                       if groups == 1 { "" } else { "s" },
                       if colours > 0 { format!("; {colours} colour codes printed as text ('^[[1m') removed") } else { String::new() },
                       if folded > 0 {
                           format!("; {folded} quiet section{} ({folded_lines} lines) folded to their title: no error, failure, \
warning, stack frame or file:line line in them (search the original for any of their lines)", if folded == 1 { "" } else { "s" })
                       } else { String::new() });
    Some((body, note))
}

fn ci_signal(line: &str) -> bool {
    static SIG: OnceLock<Regex> = OnceLock::new();
    let sig = SIG.get_or_init(|| Regex::new(concat!(
        r"(?i)\b(fail(ed|ure|ures|s|ing)?|errors?|exception|traceback|panic(ked)?|fatal|denied|refused|timed? ?out|",
        r"warn(ing|ings)?|abort(ed)?|killed|segmentation|cannot|could not|unable to|not found|missing|invalid|",
        r"deprecat\w*|exit (code|status) [1-9]|unauthori[sz]ed|forbidden|critical|severe|illegal)\b",
        r"|[a-z](Error|Exception)\b",
        r"|\bassert|##\[(error|warning)\]|^\s*--> \S|^\s*File .[^ ]+., line [0-9]+|^\s+at \S|^\s+[0-9]+: \S",
        r"|\bnot ok\b|[✗✘×]|[^\s:\x22'()<>]{1,200}\.[A-Za-z]{1,5}[:(][0-9]+")).unwrap());
    sig.is_match(line)
}

const FOLD_MIN_LINES: usize = 6;

fn fold_quiet(body: &str) -> (String, usize, usize) {
    let lines: Vec<&str> = body.split('\n').collect();
    let is_step = |l: &str| l.starts_with("== ") && l.ends_with(" ==");
    let starts: Vec<usize> = (0..lines.len()).filter(|&i| i == 0 || is_step(lines[i]) || lines[i].starts_with("##[group]")).collect();
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let (mut folded, mut folded_lines) = (0usize, 0usize);
    for (k, &s) in starts.iter().enumerate() {
        let e = starts.get(k + 1).copied().unwrap_or(lines.len());
        let sec = &lines[s..e];
        let last_of_step = starts.get(k + 1).is_none_or(|&n| is_step(lines[n]));
        let quiet = sec[0].starts_with("##[group]") && !last_of_step && sec.len() >= FOLD_MIN_LINES
            && !sec.iter().any(|l| ci_signal(l));
        if quiet {
            out.push(sec[0].to_string());
            out.push(format!("[pithio: {} quiet lines folded]", sec.len() - 1));
            folded += 1;
            folded_lines += sec.len() - 1;
        } else {
            out.extend(sec.iter().map(|l| l.to_string()));
        }
    }
    (out.join("\n"), folded, folded_lines)
}

/// Each line as a terminal shows it after its carriage returns (later text overwrites from column 0, longer earlier
/// text stays visible past it). None when no line has a carriage return other than a CRLF line ending.
pub fn render_cr(text: &str) -> Option<String> {
    let lines: Vec<&str> = text.split('\n').collect();
    if !lines.iter().any(|l| l.trim_end_matches('\r').contains('\r')) {
        return None;
    }
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    for l in lines {
        let (body, crlf) = match l.strip_suffix('\r') { Some(b) => (b, true), None => (l, false) };
        let mut screen: Vec<char> = Vec::new();
        for seg in body.split('\r') {
            for (i, c) in seg.chars().enumerate() {
                if i < screen.len() { screen[i] = c } else { screen.push(c) }
            }
        }
        let mut s: String = screen.into_iter().collect();
        if crlf {
            s.push('\r');
        }
        out.push(s);
    }
    Some(out.join("\n"))
}

fn command(text: &str, plain: &str, t_in: usize, store: &Store, kind: &str, budget: usize) -> Res<Option<Outcome>> {
    let Some((body, note)) = crate::cmdout::run(kind, plain) else { return Ok(None) };
    let level = match kind {
        "psql" | "paths" | "tree" => LEVEL1,
        "diagnostics" => "level 2, repeats only",
        "diff" => "level 2, every added and removed line kept",
        "a11y" => "level 2, every named node kept",
        _ => "level 3, focused",
    };
    let handle = put(store, text)?;
    let out = format!("[pithio: NOTE {level}: {note}]\n{body}\n[pithio: original {t_in} tokens: {}]", more(&handle));
    let t_out = ntok(&out);
    if t_out >= t_in || t_out > budget {
        return Ok(None);
    }
    Ok(Some(Outcome { text: out, tokens_in: t_in, tokens_out: t_out, method: format!("command({kind})") }))
}

#[allow(clippy::too_many_arguments)]
fn keep_secret_lines(text: &str, plain: &str, t_in: usize, store: &Store, settings: &Settings, focus: Option<&str>,
                     strong: bool, why: &str) -> Res<Option<Outcome>> {
    if settings.nested || settings.in_ci_log || strong {
        return Ok(None);
    }
    let check = |s: &str| if strong { crate::safety::sensitive_strong(s) } else { crate::safety::sensitive(s) };
    let lines: Vec<&str> = text.split('\n').collect();
    let plain_lines: Vec<&str> = plain.split('\n').collect();
    if lines.len() != plain_lines.len() || lines.len() < 3 {
        return Ok(None);
    }
    let prefix = |i: usize| {
        let l = lines[i];
        &l[..l.len() - l.trim_start_matches([' ', '\t', '+', '-']).len()]
    };
    let marker = |i: usize| format!("{}<<pithio-kept-line-{}>>", prefix(i), i + 1);
    let secret: Vec<usize> = (0..lines.len()).filter(|&i| check(plain_lines[i]).is_some()).collect();
    if secret.is_empty() || secret.len() * 4 > lines.len() {
        return Ok(None);
    }
    let mut redacted: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
    for &i in &secret {
        redacted[i] = marker(i);
    }
    let redacted = redacted.join("\n");
    if check(&redacted).is_some() {
        return Ok(None);
    }
    let r = process(&redacted, store, settings, focus)?;
    if r.text == redacted || !secret.iter().all(|&i| r.text.matches(&marker(i)).count() == 1) {
        return Ok(None);
    }
    let mut out = r.text;
    for &i in &secret {
        out = out.replace(&marker(i), lines[i]);
    }
    let n = secret.len();
    out = format!("[pithio: NOTE {n} line{} that look{} like {} a secret {} shown exactly as {}; the stored copy has \
{} removed]\n{out}", if n == 1 { "" } else { "s" }, if n == 1 { "s" } else { "" }, if n == 1 { "it holds" } else { "they hold" },
                  if n == 1 { "is" } else { "are" }, if n == 1 { "it is" } else { "they are" }, if n == 1 { "it" } else { "them" });
    let t_out = ntok(&out);
    if t_out >= t_in {
        return Ok(None);
    }
    Ok(Some(Outcome { text: out, tokens_in: t_in, tokens_out: t_out, method: format!("{}+kept-secret-lines({why})", r.method) }))
}

pub fn process(text: &str, store: &Store, settings: &Settings, focus: Option<&str>) -> Res<Outcome> {
    let t_in = ntok(text);
    if t_in < settings.min_tokens || text::strip(text).is_empty() {
        return Ok(same(text, t_in, "passthrough"));
    }
    static ANSI_P: OnceLock<Regex> = OnceLock::new();
    let plain = if text.contains("\x1b[") {
        ANSI_P.get_or_init(|| Regex::new(r"\x1b\[[0-9;?]*[ -/]*[@-~]").unwrap()).replace_all(text, "").into_owned()
    } else {
        text.to_string()
    };
    if store.keeps() {
        let verdict = if settings.in_ci_log || ci_detect(&plain) { crate::safety::sensitive_strong(&plain) } else { crate::safety::sensitive(&plain) };
        if let Some(why) = verdict {
            if ["html", "records", "single", "doctree"].contains(&detect(text)) {
                let r = process(text, &Store::unstored(), settings, focus)?;
                if r.tokens_out < r.tokens_in {
                    static UNSTORED: OnceLock<Regex> = OnceLock::new();
                    let re = UNSTORED.get_or_init(|| Regex::new(r"pithio_more\(handle='unstored'(, start_line=[0-9]+)?\)").unwrap());
                    let out = re
                        .replace_all(&r.text, "no copy kept (this output looks like it holds a secret, so pithio stored nothing); fetch the source again for the full text")
                        .into_owned();
                    let t_out = ntok(&out);
                    return Ok(Outcome { text: out, tokens_in: t_in, tokens_out: t_out, method: format!("{}+unstored({why})", r.method) });
                }
            }
            let strong = settings.in_ci_log || ci_detect(&plain);
            if let Some(r) = keep_secret_lines(text, &plain, t_in, store, settings, focus, strong, why)? {
                return Ok(r);
            }
            return Ok(same(text, t_in, &format!("safe({why})")));
        }
    }
    if !settings.nested && plain.contains("\r\n") && plain.matches("\r\n").count() * 10 >= plain.matches('\n').count() * 9 {
        let lf = plain.replace("\r\n", "\n");
        let inner = process(&lf, &Store::unstored(), &Settings { nested: true, ..settings.clone() }, focus)?;
        if let Some(r) = keep_whole(text, t_in, &inner) { return Ok(r); }
        if inner.tokens_out < inner.tokens_in {
            let handle = put(store, text)?;
            static UNSTORED_REF: OnceLock<Regex> = OnceLock::new();
            let re = UNSTORED_REF.get_or_init(|| Regex::new(r"pithio_more\(handle='unstored'").unwrap());
            let out = re.replace_all(&inner.text, format!("pithio_more(handle='{handle}'").as_str()).into_owned();
            let t_out = ntok(&out);
            if t_out < t_in {
                return Ok(Outcome { text: out, tokens_in: t_in, tokens_out: t_out, method: format!("crlf+{}", inner.method) });
            }
        }
        return Ok(same(text, t_in, &format!("passthrough(crlf: {})", inner.method)));
    }
    if let Some((body, note)) = ci_log(&plain) {
        let room = settings.full_view_tokens.saturating_sub(ntok(&note) + 100);
        let inner = process(&body, store, &Settings { in_ci_log: true, nested: true, full_view_tokens: room, ..settings.clone() }, focus)?;
        if let Some(r) = keep_whole(text, t_in, &inner) { return Ok(r); }
        let handle = put(store, text)?;
        let out = format!("[pithio: NOTE level 3, focused: {note}; per-line timestamps omitted; original {t_in} tokens: {}]\n{}", more(&handle), inner.text);
        let t_out = ntok(&out);
        if t_out < t_in {
            return Ok(Outcome { text: out, tokens_in: t_in, tokens_out: t_out, method: format!("ci+{}", inner.method) });
        }
    }
    if let Some(shown) = render_cr(&plain) {
        let inner = process(&shown, store, &Settings { nested: true, ..settings.clone() }, focus)?;
        if let Some(r) = keep_whole(text, t_in, &inner) { return Ok(r); }
        let handle = put(store, text)?;
        let out = format!("[pithio: NOTE level 2, repeats only: progress updates (carriage returns) shown as a terminal finally displays each line; original {t_in} tokens: {}]\n{}", more(&handle), inner.text);
        let t_out = ntok(&out);
        if t_out < t_in {
            return Ok(Outcome { text: out, tokens_in: t_in, tokens_out: t_out, method: format!("cr+{}", inner.method) });
        }
    }
    if let Some((trimmed, note)) = crate::cmdout::runner_noise(&plain) {
        let inner = process(&trimmed, store, &Settings { nested: true, ..settings.clone() }, focus)?;
        if let Some(r) = keep_whole(text, t_in, &inner) { return Ok(r); }
        let handle = put(store, text)?;
        let out = format!("[pithio: NOTE level 3, focused: {note}; original {t_in} tokens: {}]\n{}", more(&handle), inner.text);
        let t_out = ntok(&out);
        if t_out < t_in {
            return Ok(Outcome { text: out, tokens_in: t_in, tokens_out: t_out, method: format!("frames+{}", inner.method) });
        }
    }
    if let Some((pre, json, partial, post)) = json_with_preamble(&plain) {
        let inner = process(&json, store, &Settings { nested: true, ..settings.clone() }, focus)?;
        if let Some(r) = keep_whole(text, t_in, &inner) { return Ok(r); }
        if inner.tokens_out < inner.tokens_in {
            let handle = put(store, text)?;
            let tail = if partial.is_empty() { String::new() } else {
                format!("\n[pithio: the source cut off the last record; it follows exactly as given]\n{partial}") };
            let out = format!("{pre}\n{}{tail}\n{post}\n[pithio: JSON after a preamble shortened; original {t_in} tokens: {}]", inner.text, more(&handle));
            let t_out = ntok(&out);
            if t_out < t_in {
                return Ok(Outcome { text: out, tokens_in: t_in, tokens_out: t_out, method: format!("preamble+{}", inner.method) });
            }
        }
    }
    if let Some(list) = ndjson(&plain) {
        let n = list.matches("\n").count();
        let inner = process(&list, store, &Settings { nested: true, ..settings.clone() }, focus)?;
        if let Some(r) = keep_whole(text, t_in, &inner) { return Ok(r); }
        if inner.tokens_out < inner.tokens_in {
            let handle = put(store, text)?;
            let out = format!("[pithio: NOTE one JSON object per line ({} lines), shown as one list; original {t_in} tokens: {}]\n{}",
                              n + 1, more(&handle), inner.text);
            let t_out = ntok(&out);
            if t_out < t_in {
                return Ok(Outcome { text: out, tokens_in: t_in, tokens_out: t_out, method: format!("ndjson+{}", inner.method) });
            }
        }
    }
    if let Some((trimmed, note)) = crate::cmdout::build_noise(&plain) {
        let inner = process(&trimmed, store, &Settings { nested: true, ..settings.clone() }, focus)?;
        if let Some(r) = keep_whole(text, t_in, &inner) { return Ok(r); }
        let handle = put(store, text)?;
        let out = format!("[pithio: NOTE level 3, focused: {note}; original {t_in} tokens: {}]\n{}", more(&handle), inner.text);
        let t_out = ntok(&out);
        if t_out < t_in {
            return Ok(Outcome { text: out, tokens_in: t_in, tokens_out: t_out, method: format!("build+{}", inner.method) });
        }
    }
    if let Some(ck) = crate::cmdout::kind(&plain) {
        if let Some(r) = command(text, &plain, t_in, store, ck, settings.full_view_tokens)? {
            return Ok(r);
        }
    }
    if crate::search::is_search(&plain) {
        return search_results(text, &plain, t_in, store, settings);
    }
    if let Some((pre, table_text)) = aligned(&plain) {
        let inner = table(&table_text, ntok(&table_text), &Store::unstored(), settings, focus)?;
        let handle = put(store, text)?;
        let pre = if pre.trim().is_empty() { String::new() } else { format!("{pre}\n") };
        let (out, method) = if inner.text == table_text {
            (format!("[pithio: {LEVEL1}: a space-aligned table, its columns written with | between them; every value as shown]\n\
                      {pre}{table_text}\n[pithio: original {t_in} tokens: {}]", more(&handle)), "aligned-table(lossless)".to_string())
        } else {
            let t = inner.text.replace("pithio_more(handle='unstored')", &more(&handle))
                .replace(&format!("original {} tokens", inner.tokens_in), &format!("original {t_in} tokens"));
            (format!("[pithio: NOTE a space-aligned table, its columns written with | between them]\n{pre}{t}"), format!("aligned+{}", inner.method))
        };
        let t_out = ntok(&out);
        if t_out * 100 <= t_in * 90 {
            return Ok(Outcome { text: out, tokens_in: t_in, tokens_out: t_out, method });
        }
        return Ok(same(text, t_in, "passthrough(aligned table: fits)"));
    }
    let s = text::strip(text);
    let mut kind = detect(text);
    if settings.in_ci_log && matches!(kind, "code" | "prose" | "html" | "table" | "config") {
        kind = "logs";
    }
    match kind {
        "html" if settings.source_file => return Ok(same(text, t_in, "passthrough(html source file)")),
        "html" => return html(text, t_in, store, settings, focus),
        "logs" => return logs(text, t_in, store, settings),
        "table" => return table(text, t_in, store, settings, focus),
        "config" => return config(text, t_in, store, settings),
        _ => {}
    }
    if kind == "doctree" {
        let v = json::loads(s).map_err(ValErr)?;
        if let Some(md) = crate::doctree::to_markdown(&v)? {
            if !md.is_empty() {
                let handle = put(store, text)?;
                let out = format!("{md}\n[pithio: level 2, the document's text in full: converted to Markdown (ids and formatting metadata removed); original {t_in} tokens: {}]", more(&handle));
                let t_out = ntok(&out);
                if t_out < t_in {
                    return Ok(Outcome { text: out, tokens_in: t_in, tokens_out: t_out, method: "doctree->markdown".into() });
                }
            }
        }
        kind = "single";
    }
    if kind == "prose" {
        return Ok(prose_sel(text, t_in, store, settings, focus, None, "text")?.unwrap());
    }
    if kind == "code" && !settings.source_file && !settings.in_ci_log && t_in > settings.full_view_tokens {
        if let Some((body, n, how)) = crate::codeview::outline(text, settings.full_view_tokens) {
            let handle = put(store, text)?;
            let out = format!("[pithio: NOTE level 3, outline of source code: {how} ({n} listed); the code itself is NOT shown here, \
                               do not guess it: fetch a definition's lines with --start LINE --lines COUNT]\n{body}\n\
                               [pithio: original {t_in} tokens, {} lines: {}]", text.split('\n').count(), more(&handle));
            let t_out = ntok(&out);
            if t_out < t_in {
                return Ok(Outcome { text: out, tokens_in: t_in, tokens_out: t_out, method: "code-outline".into() });
            }
        }
    }
    if kind != "records" && kind != "single" {
        return Ok(same(text, t_in, &format!("passthrough({kind})")));
    }
    let Ok(mut obj) = json::loads(s) else { return Ok(same(text, t_in, "passthrough")) };
    if settings.complete_max_tokens > 0 {
        let whole = tabula::encode_reader(&obj);
        let wt = ntok(&whole);
        if wt + 150 > settings.full_view_tokens && wt + 150 <= settings.complete_max_tokens && wt * 100 <= t_in * COMPLETE_SHARE_PCT {
            let handle = put(store, text)?;
            let out = format!("[pithio: NOTE {LEVEL1}: every item and every field, written as compact tables]\n{whole}\n[pithio: original {t_in} tokens: {}]", more(&handle));
            let t_out = ntok(&out);
            if t_out < t_in {
                return Ok(Outcome { text: out, tokens_in: t_in, tokens_out: t_out, method: "lossless(complete)".into() });
            }
        }
    }
    let mut method = String::from("lossless");
    let mut removed = String::new();
    let mut people = None;
    if settings.shape {
        let mut r = Removed::default();
        obj = shape::shape(&obj, &mut r)?;
        method = "shaped".into();
        removed = r.note();
        if !r.people().is_empty() && r.people().len() <= shape::MAX_PEOPLE {
            people = Some(tabula::encode_reader(&Val::List(r.people().to_vec())));
        }
    }
    let people = people.filter(|p| ntok(p) + 40 <= settings.full_view_tokens / 6);
    let narrowed;
    let settings = match &people {
        Some(p) => {
            narrowed = Settings { full_view_tokens: settings.full_view_tokens - ntok(p) - 40, ..settings.clone() };
            &narrowed
        }
        None => settings,
    };
    let level2 = |removed: &str| if removed.is_empty() { LEVEL1.to_string() } else { "level 2, every item shown".to_string() };
    let complete = tabula::encode_reader(&obj);
    let facet_tokens = settings.full_view_tokens / 4;
    let ct = ntok(&complete);
    let (body, note, level) = if ct + 150 <= settings.full_view_tokens {
        let (_, summary) = cap(obj, focus, usize::MAX, facet_tokens)?;
        let summary = summary.filter(|s| ct + ntok(s) + 150 <= settings.full_view_tokens);
        if summary.is_some() {
            method.push_str("+summary");
        }
        (complete, summary, level2(&removed))
    } else {
        let base = method.clone();
        let mut best = None;
        for (step, (mi, pc)) in [(settings.max_items, settings.preview_chars), (15, 400), (10, 200), (5, 120)].into_iter().enumerate() {
            let last = step == 3;
            let (mi, pc) = (mi.min(settings.max_items), pc.min(settings.preview_chars));
            let mut m = base.clone();
            let (o, mut note) = cap(obj.clone(), focus, mi, facet_tokens)?;
            if let Some(n) = &note {
                m.push_str(if n.contains("showing only") { "+capped" } else { "+summary" });
            }
            let (o, pnote) = previews(o, pc);
            if let Some(p) = pnote {
                m.push_str("+previews");
                note = Some(match note { Some(n) => format!("{n}; {p}"), None => p });
            }
            let mut body = tabula::encode_reader(&o);
            let room = settings.full_view_tokens.saturating_sub(note.as_deref().map_or(0, ntok) + 150);
            if ntok(&body) > room {
                let path = if focus.is_some_and(|f| !f.is_empty()) { None } else { Some("") };
                for kk in [50, 30, 20, 15, 10, 7, 5, 3, 2, 1] {
                    let mut cuts = 0;
                    let o2 = cap_nested(&o, kk, path, store.keeps(), false, &mut cuts);
                    if cuts == 0 {
                        continue;
                    }
                    let b2 = tabula::encode_reader(&o2);
                    let fits = ntok(&b2) <= room;
                    if fits || kk == 1 {
                        body = b2;
                        m.push_str("+nested");
                        let c = format!("{cuts} lists and objects inside the data cut to their first {kk} entr{}, each cut saying how many were \
                                         left out", if kk == 1 { "y" } else { "ies" });
                        note = Some(match note { Some(n) => format!("{n}; {c}"), None => c });
                        break;
                    }
                }
                if last && ntok(&body) > room {
                    let o3 = preview_all(&o, pc);
                    for kk in [50, 30, 20, 10, 5, 3] {
                        let mut cuts = 0;
                        let o4 = cap_nested(&o3, kk, path, store.keeps(), true, &mut cuts);
                        let b4 = tabula::encode_reader(&o4);
                        if ntok(&b4) + 80 <= room || kk == 3 {
                            body = b4;
                            m.push_str("+fields");
                            let c = format!("long text anywhere cut to previews of ~{pc} characters; {cuts} objects cut to their first {kk} \
                                             fields, each cut naming the fields left out");
                            note = Some(match note { Some(n) => format!("{n}; {c}"), None => c });
                            break;
                        }
                    }
                }
            }
            let lossy = m.contains("+capped") || m.contains("+previews") || m.contains("+nested") || m.contains("+fields");
            let fits = ntok(&body) + note.as_deref().map_or(0, ntok) + 150 <= settings.full_view_tokens;
            best = Some((body, note, if lossy { "level 3, focused".to_string() } else { level2(&removed) }, m));
            if fits {
                break;
            }
        }
        let (body, note, level, m) = best.expect("at least one attempt");
        method = m;
        (body, note, level)
    };
    let handle = put(store, text)?;
    let header = format!("[pithio: NOTE {level}{}]\n", note.map(|n| format!(": {n}")).unwrap_or_default());
    let rem = if removed.is_empty() { String::new() } else { format!("{removed}; ") };
    let body = match &people {
        Some(p) => format!("{body}\n[pithio: every person reduced to a name above, in full (every field), once each:]\n{p}"),
        None => body,
    };
    let out = format!("{header}{body}\n[pithio: {rem}original {t_in} tokens: {}]", more(&handle));
    let t_out = ntok(&out);
    if t_out >= t_in {
        return Ok(same(text, t_in, "passthrough(no gain)"));
    }
    Ok(Outcome { text: out, tokens_in: t_in, tokens_out: t_out, method })
}

#[cfg(test)]
mod tests {
    use super::{facets, main_list, show_path};
    use crate::json::loads;

    #[test]
    fn tables_with_repeated_leading_values_are_grouped_without_loss() {
        use super::{process, Settings};
        use crate::store::Store;
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let mut csv = String::from("Country Name,Country Code,Indicator,Year,Value\n");
        for (name, code) in [("Afghanistan", "AFG"), ("\"Korea, Rep.\"", "KOR"), ("Zambia", "ZMB")] {
            for y in 1960..2020 {
                csv.push_str(&format!("{name},{code},GDP (current US$),{y},{}.{}\n", 1_000_000 + y * 7919 % 99991, y % 10));
            }
        }
        let c = process(&csv, &store, &Settings::default(), None).unwrap();
        assert_eq!(c.method, "table-grouped(lossless)");
        assert!(c.text.contains("level 1, lossless") && c.text.contains("> \"Korea, Rep.\",KOR,GDP (current US$)"));
        assert!(c.tokens_out * 100 < c.tokens_in * 70, "{} of {}", c.tokens_out, c.tokens_in);
        for line in csv.lines().skip(1) {
            let value = line.rsplit(',').next().unwrap();
            assert!(c.text.contains(&format!("{},{value}", &line[line.len() - value.len() - 5..line.len() - value.len() - 1])), "{line}");
        }
    }

    #[test]
    fn windows_line_endings_are_shortened_like_plain_ones() {
        use super::{process, Settings};
        use crate::store::Store;
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let log: String = (0..300).map(|i| format!("commit {:040x}\nAuthor: Dev <dev@x.test>\nDate:   Mon Nov {} 10:00:00 2026 +0000\n\n    change number {i}\n\n", i, 1 + i % 28)).collect();
        let lf = process(&log, &store, &Settings::default(), None).unwrap();
        assert!(lf.tokens_out < lf.tokens_in, "{}", lf.method);
        let windows = log.replace('\n', "\r\n");
        let c = process(&windows, &store, &Settings::default(), None).unwrap();
        assert_eq!(c.method, format!("crlf+{}", lf.method));
        assert!(c.tokens_out <= lf.tokens_out + 30, "{} vs {}", c.tokens_out, lf.tokens_out);
        let handle = c.text.split("pithio_more(handle='").nth(1).and_then(|r| r.split('\'').next()).unwrap();
        assert_eq!(store.original_text(handle).as_deref(), Some(windows.as_str()), "recovery returns the original bytes");
    }

    #[test]
    fn carriage_returns_render_as_a_terminal_shows_them() {
        use super::render_cr;
        assert_eq!(render_cr("a\r\nb\r\n"), None);
        assert_eq!(render_cr("Progress 10%\rProgress 100%\nDone").unwrap(), "Progress 100%\nDone");
        assert_eq!(render_cr("abcdef\rXY").unwrap(), "XYcdef");
        assert_eq!(render_cr("P (1): 3 kB\rP (1): 14 kB    Downloaded from x\r\n").unwrap(), "P (1): 14 kB    Downloaded from x\r\n");
    }

    #[test]
    fn a_secret_found_after_a_pre_step_keeps_the_original_whole_and_unstored() {
        let dir = std::env::temp_dir().join(format!("pithio-test-{}", std::process::id()));
        let store = crate::store::Store::new(&dir).unwrap();
        let mut text = String::new();
        for i in 0..60 {
            text.push_str(&format!("deploy\tRun tests\t2026-11-27T11:30:{:02}.1Z step {i} done ok\n", i % 60));
        }
        text.push_str("deploy\tRun tests\t2026-11-27T11:31:00.1Z DB_PASSWORD=Zx81qPw7mN4rT2vY9sKe3\n");
        let raw_flag = crate::safety::sensitive(&text);
        let r = super::process(&text, &store, &super::Settings::default(), None).unwrap();
        assert!(r.method.starts_with("safe("), "method {} (raw flagged: {raw_flag:?})", r.method);
        assert_eq!(r.text, text);
        let stored = std::fs::read_dir(dir.join("originals"))
            .map(|d| d.flatten().filter(|e| e.path().extension().is_some_and(|x| x == "txt")).count()).unwrap_or(0);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(stored, 0, "nothing may be stored");
    }

    #[test]
    fn people_reduced_to_a_name_are_listed_in_full_once_and_complete_views_need_no_limit() {
        use super::{process, Settings};
        use crate::store::Store;
        let person = |login: &str, id: u64| format!(
            r#"{{"login":"{login}","id":{id},"node_id":"MDQ6VXNlc{id}","avatar_url":"https://avatars.githubusercontent.com/u/{id}","url":"https://api.github.com/users/{login}","html_url":"https://github.com/{login}","followers_url":"https://api.github.com/users/{login}/followers","type":"User","user_view_type":"public","site_admin":false}}"#);
        let items: Vec<String> = (0..60).map(|i| {
            let (l, id) = [("ann", 101), ("bob", 202), ("cy", 303)][i % 3];
            format!(r#"{{"sha":"{:040x}","commit":{{"message":"change number {i} with some words to make it longer"}},"author":{},"committer":{}}}"#, i * 7919, person(l, id), person("web-flow", 19864447))
        }).collect();
        let text = format!("[{}]", items.join(","));
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let short = Settings { full_view_tokens: 2500, ..Settings::default() };
        let o = process(&text, &store, &short, None).unwrap();
        assert!(o.text.contains("in full (every field), once each"), "{}", o.text);
        for v in ["MDQ6VXNlc303", "19864447", "MDQ6VXNlc19864447", "user_view_type", "https://github.com/bob"] {
            assert!(o.text.contains(v), "{v} missing");
        }
        assert!(!o.text.contains("/followers"), "API link templates stay removed");
        let flat: Vec<String> = (0..400).map(|i| format!(r#"{{"identifier":{i},"current_state":"{}","measured_count":{},"is_archived":false}}"#, ["open", "closed"][i % 2], i * 3)).collect();
        let text = format!("[{}]", flat.join(","));
        let capped = Settings { full_view_tokens: 600, ..Settings::default() };
        assert_ne!(process(&text, &store, &capped, None).unwrap().method, "lossless(complete)");
        let open = Settings { complete_max_tokens: 40_000, ..capped };
        let o = process(&text, &store, &open, None).unwrap();
        assert_eq!(o.method, "lossless(complete)");
        assert!(o.text.contains("1197") && o.text.contains("level 1, lossless"));
    }

    #[test]
    fn json_after_a_preamble_and_cut_off_keeps_every_complete_record() {
        let recs: Vec<String> = (0..5).map(|i| format!("{{\"id\": {i}, \"title\": \"issue {i}\"}}")).collect();
        let full = format!("Contents of https://x/api:\n[{}]\n", recs.join(","));
        let (pre, json, partial, _) = super::json_with_preamble(&full).unwrap();
        assert_eq!(pre, "Contents of https://x/api:");
        assert!(json.ends_with("]") && partial.is_empty());
        let cut = format!("Contents of https://x/api:\n[{},{{\"id\": 5, \"title\": \"iss\n\n<error>Content truncated. Call the fetch tool with a start_index of 100000 to get more content.</error>",
                          recs.join(","));
        let (_, json, partial, post) = super::json_with_preamble(&cut).unwrap();
        assert!(json.contains("\"id\": 4") && !json.contains("\"id\": 5"), "{json}");
        assert_eq!(partial, "{\"id\": 5, \"title\": \"iss");
        assert!(post.contains("Content truncated"));
        assert_eq!(super::json_with_preamble("[1, 2]"), None);
    }

    #[test]
    fn ci_logs_use_the_strong_safety_rules_only() {
        let dir = std::env::temp_dir().join(format!("pithio-test-ci-{}", std::process::id()));
        let store = crate::store::Store::new(&dir).unwrap();
        let log = |extra: &str| {
            let mut t = String::new();
            for i in 0..60 {
                t.push_str(&format!("build\tRun tests\t2026-11-27T11:30:{:02}.1Z step {i} finished without problems\n", i % 60));
            }
            t.push_str(&format!("build\tRun tests\t2026-11-27T11:31:00.1Z {extra}\n"));
            t
        };
        let s = super::Settings::default();
        let id = log(&format!("CACHE: Linux-x64-{}", ["q8Rz", "T2vNw7Lk", "P4mXc9Bf", "J6hYd3Gs"].concat()));
        let r = super::process(&id, &store, &s, None).unwrap();
        assert!(r.method.starts_with("ci+"), "a random-looking id no longer blocks a CI log: {}", r.method);
        for secret in ["DB_PASSWORD=Zx81qPw7mN4rT2vY9sKe3".to_string(), format!("aws_key {}{}", "AKIA", "Q3EGRTZKD7NB5X2P")] {
            let t = log(&secret);
            let r = super::process(&t, &store, &s, None).unwrap();
            assert!(r.method.starts_with("safe("), "{secret}: {}", r.method);
            assert_eq!(r.text, t);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ci_log_prefixes_become_one_header_per_step() {
        let mut text = String::new();
        for i in 0..12 {
            text.push_str(&format!("build (ubuntu)\tRun tests\t2026-11-27T11:30:{i:02}.1234567Z line {i}\n"));
        }
        for i in 0..12 {
            text.push_str(&format!("build (ubuntu)\tPost Run\t2026-11-27T11:31:{i:02}.1Z FAIL test {i}\n"));
        }
        let (body, _) = super::ci_log(&text).unwrap();
        assert!(body.contains("== build (ubuntu) | Run tests | 2026-11-27 11:30:00-11:30:11 UTC ==\nline 0\nline 1"), "{body}");
        assert!(body.contains("== build (ubuntu) | Post Run | 2026-11-27 11:31:00-11:31:11 UTC ==\nFAIL test 0"), "{body}");
        assert_eq!(super::ci_log("plain text\nwithout timestamps\n"), None);
        let app: String = (0..40).map(|i| format!("2026-11-27T10:00:{:02}Z INFO processed order id={i}\n", i % 60)).collect();
        assert_eq!(super::ci_log(&app), None);
        let raw_gh = format!("2026-11-27T10:00:00.1Z ##[group]Run tests\n{app}2026-11-27T10:01:00.1Z ##[endgroup]\n");
        assert!(super::ci_log(&raw_gh).is_some());
    }

    #[test]
    fn a_secret_line_is_shown_as_is_and_never_stored_while_the_rest_is_shortened() {
        use super::{Settings, Store};
        let secret = "export DB_PASSWORD=Zx81qPw7mN4/rT2#9q";
        let mut text = String::new();
        for i in 0..300 {
            text.push_str(&format!("2026-11-28 10:00:{:02} INFO worker {} processed batch {} in 12 ms\n", i % 60, i % 7, i));
            if i == 150 {
                text.push_str(secret);
                text.push('\n');
            }
        }
        text.push_str("2026-11-28 10:05:00 ERROR worker 3 failed: connection reset by peer\n");
        assert!(crate::safety::sensitive(&text).is_some());
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let r = super::process(&text, &store, &Settings::default(), None).unwrap();
        assert!(r.method.contains("kept-secret-lines"), "{}", r.method);
        assert!(r.tokens_out < r.tokens_in / 2, "{} -> {}", r.tokens_in, r.tokens_out);
        assert!(r.text.contains(secret) && r.text.contains("ERROR worker 3 failed"), "{}", r.text);
        let handle = regex::Regex::new(r"pithio_more\(handle='([0-9a-f]{16})'").unwrap().captures(&r.text).unwrap()[1].to_string();
        let stored = store.get(&handle, 1, 10_000).unwrap();
        assert!(!stored.contains("Zx81qPw7mN4") && stored.contains("<<pithio-kept-line-152>>"), "stored copy leaks");
        assert!(stored.contains("processed batch 299"));
        let key = format!("{}-----BEGIN RSA PRIVATE KEY-----\nMIIEow{}\n-----END RSA PRIVATE KEY-----\n", text, "A".repeat(60));
        let r2 = super::process(&key, &store, &Settings::default(), None).unwrap();
        assert!(r2.text == key || r2.text.contains("-----BEGIN RSA PRIVATE KEY-----\nMIIEow"), "{}", r2.method);
    }

    #[test]
    fn a_capped_list_says_which_items_are_not_shown() {
        use super::{Settings, Store};
        let items: Vec<String> = (1..=101).map(|i| format!("{{\"id\":{i},\"name\":\"service {i}\",\"region\":\"eu-{}\"}}", i % 3)).collect();
        let text = format!("[{}]", items.join(","));
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let short = Settings { full_view_tokens: 600, ..Settings::default() };
        let r = super::process(&text, &store, &short, None).unwrap();
        assert!(r.text.starts_with("[pithio: NOTE level 3, focused: 101 items in total"), "{}", &r.text[..r.text.len().min(200)]);
        assert!(r.text.contains("showing only 30 (first)") && r.text.contains("items 31-101 are NOT shown here; do not guess them"),
                "{}", &r.text[..r.text.len().min(400)]);
        let r = super::process(&text, &store, &Settings::default(), None).unwrap();
        assert!(r.text.starts_with("[pithio: NOTE level 1, lossless: all 101 items are shown below"), "{}", &r.text[..r.text.len().min(200)]);
        assert!(r.text.contains("service 101") && r.tokens_out < r.tokens_in);
    }

    #[test]
    fn a_table_too_large_to_show_names_every_group_with_its_rows() {
        use super::{Settings, Store};
        let mut csv = String::from("country,code,year,value\n");
        for (name, code) in [("Chad", "TCD"), ("Chile", "CHL"), ("China", "CHN")] {
            for y in 1900..2000 {
                csv.push_str(&format!("{name},{code},{y},{}\n", y * 37 % 1000));
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let r = super::process(&csv, &store, &Settings { full_view_tokens: 500, ..Settings::default() }, None).unwrap();
        assert_eq!(r.method, "table-capped");
        assert!(r.text.contains("rows come in 3 groups of consecutive rows sharing country, code: Chad,TCD (rows 1-100); \
                                 Chile,CHL (rows 101-200); China,CHN (rows 201-300)"), "{}", &r.text[..600]);
    }

    #[test]
    fn a_very_long_changelog_is_a_document_and_its_whole_output_fits_the_budget() {
        use super::{Settings, Store};
        let words = ["parser", "cache", "router", "build", "server", "client", "plugin", "config", "types", "docs"];
        let mut log = String::new();
        for v in (1..=400).rev() {
            log.push_str(&format!("## {}.{}.0 (2026-{:02}-{:02})\n\n", v / 40, v % 40, 1 + v % 12, 1 + v % 28));
            for k in 0..6 {
                log.push_str(&format!("- Fix the {} when the {} reloads after a {} change ([#{}](https://github.com/x/y/pull/{}))\n",
                                      words[(v + k) % 10], words[(v * 3 + k) % 10], words[(v * 7 + k) % 10], v * 10 + k, v * 10 + k));
            }
            log.push('\n');
        }
        assert_eq!(crate::detect::detect(&log), "prose", "bullets at the margin make a document, whatever they end with");
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let s = Settings::default();
        let r = super::process(&log, &store, &s, None).unwrap();
        assert_eq!(r.method, "prose-outline");
        assert!(r.tokens_out <= s.full_view_tokens, "{} tokens", r.tokens_out);
    }

    #[test]
    fn a_long_document_without_focus_gets_an_outline_with_the_lines_of_each_part() {
        use super::{Settings, Store};
        let opens = ["Caching", "Requests", "Servers", "Clients", "Browsers", "Proxies"];
        let verbs = ["often", "rarely", "usually", "sometimes", "never"];
        let tails = ["Hence", "So", "Thus", "Therefore", "Again", "Clearly", "Notably"];
        let mut doc = String::new();
        for s in 1..=6 {
            doc.push_str(&format!("## Section {s}\n\n"));
            for p in 1..=4 {
                let k = s * 4 + p;
                doc.push_str(&format!("{} {} the outcome in case {s}.{p}, as measured. It then adds detail number {p} about \
                                       topic {s}, which matters.\n{} {} {s}.{p} deserves a closer look later on.\n\n",
                                      opens[k % 6], verbs[k % 5], tails[k % 7], verbs[(k + 2) % 5]));
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let r = super::process(&doc, &store, &Settings { full_view_tokens: 900, min_tokens: 50, ..Settings::default() }, None).unwrap();
        assert_eq!(r.method, "prose-outline", "{}", r.text);
        assert!(r.text.starts_with("[pithio: NOTE level 3, outline of 30 blocks: every heading, and every paragraph by its first sentence"));
        for s in 1..=6 {
            assert!(r.text.contains(&format!("## Section {s}")));
        }
        let lines: Vec<&str> = doc.split('\n').collect();
        let l = r.text.lines().find(|l| l.contains("in case 3.2, as measured.")).unwrap();
        let range = l.split("[… lines ").nth(1).unwrap().trim_end_matches(']');
        let (a, z): (usize, usize) = (range.split('-').next().unwrap().parse().unwrap(), range.split('-').nth(1).unwrap().parse().unwrap());
        assert!(lines[a - 1].contains("in case 3.2, as measured.") && lines[z - 1].contains("3.2 deserves a closer look"));
        let r = super::process(&doc, &store, &Settings { min_tokens: 50, ..Settings::default() }, None).unwrap();
        assert_eq!(r.text, doc);
    }

    #[test]
    fn repeated_paragraphs_are_shown_once_and_focus_selection_states_its_level() {
        use super::{Settings, Store};
        let notice = "This message and any attachments are confidential and intended only for the named recipient of it.";
        let (who, how) = (["Ops", "Platform", "Support", "Release", "Data", "Security"], ["reports", "confirms", "notes", "says", "writes"]);
        let doc: String = (1..=30).map(|i| format!("{} {} that the deploy of service {i} finished in {} seconds without errors.\n\n{}",
                                                   who[i % 6], how[i % 5], i * 7, if i % 3 == 0 { format!("{notice}\n\n") } else { String::new() })).collect();
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let r = super::process(&doc, &store, &Settings { min_tokens: 50, ..Settings::default() }, None).unwrap();
        assert_eq!(r.method, "prose-repeats");
        assert!(r.text.contains("level 2, repeats only") && r.text.contains("9 repeated paragraphs shown once"));
        assert!(r.text.contains("the deploy of service 30 finished in 210 seconds") && r.text.contains("[same paragraph as line 7 above]"));
        let s = Settings { min_tokens: 50, full_view_tokens: 300, prose_min_tokens: 0, ..Settings::default() };
        let r = super::process(&doc, &store, &s, Some("service 17 deploy")).unwrap();
        assert!(r.text.starts_with("[pithio: NOTE level 3, focused: text: kept") && r.text.contains("service 17 finished"), "{}", r.text);
    }

    #[test]
    fn large_fetched_source_gets_an_outline_but_a_local_file_never_does() {
        use super::{Settings, Store};
        let mut src = String::from("\"\"\"Billing service.\"\"\"\nimport json\nfrom decimal import Decimal\n\n");
        for c in 0..8 {
            src.push_str(&format!("class Account{c}:\n    rate = Decimal(\"0.{c}\")\n\n"));
            for m in 0..6 {
                src.push_str(&format!("    @property\n    def total_{m}(self, items):\n        value = sum(i.price for i in items) * {m}\n\
                                       \x20       if value > {c}00:\n            raise ValueError(\"limit {c}.{m}\")\n        return json.dumps(value)\n\n"));
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let s = Settings { full_view_tokens: 400, ..Settings::default() };
        let r = super::process(&src, &store, &s, None).unwrap();
        assert_eq!(r.method, "code-outline", "{}", &r.text[..300.min(r.text.len())]);
        let lines: Vec<&str> = src.split('\n').collect();
        let mut listed = 0;
        for l in r.text.lines() {
            if let Some((n, rest)) = l.trim_start().split_once(": ") {
                if let Ok(n) = n.parse::<usize>() {
                    assert_eq!(lines[n - 1], rest, "line {n}");
                    listed += rest.trim_start().starts_with("def ") as usize;
                }
            }
        }
        assert!(listed == 48 || r.text.contains("NOT listed"), "{listed}");
        assert!(!r.text.contains("raise ValueError"), "bodies are not shown");
        let local = super::process(&src, &store, &Settings { source_file: true, ..s }, None).unwrap();
        assert_eq!(local.text, src, "a local file the agent may edit passes whole");
    }

    #[test]
    fn quoted_csv_with_lines_above_the_header_is_grouped_exactly() {
        use super::{Settings, Store};
        let mut csv = String::from("\"Data Source\",\"World Development Indicators\",\n\n\"Last Updated Date\",\"2026-11-30\",\n\n");
        csv.push_str("\"Country Name\",\"Country Code\",\"Indicator Name\",\"Year\",\"Value\",\n");
        for (name, code) in [("Chad", "TCD"), ("Korea, Rep.", "KOR"), ("Peru", "PER")] {
            for y in 1990..2030 {
                csv.push_str(&format!("\"{name}\",\"{code}\",\"Population, total\",\"{y}\",\"{}\",\n", y * 7919 % 100_003));
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let r = super::process(&csv, &store, &Settings::default(), None).unwrap();
        assert_eq!(r.method, "table-grouped(lossless)", "{}", &r.text[..400.min(r.text.len())]);
        assert!(r.text.contains("\"Data Source\",\"World Development Indicators\",\n\n\"Last Updated Date\""), "the lines above stay");
        assert!(r.text.contains("> \"Korea, Rep.\",\"KOR\",\"Population, total\""));
        assert!(r.text.contains(&format!("
\"2029\",\"{}\"
", 2029 * 7919 % 100_003)), "the constant empty last column is grouped too");
    }

    #[test]
    fn json_lines_are_records_and_aligned_tables_lose_only_padding() {
        use super::{Settings, Store};
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let lines: String = (0..200).map(|i| format!("{{\"ts\":\"2026-11-30T10:{:02}:00Z\",\"status\":{},\"path\":\"/api/item/{i}\",\"ms\":{}}}\n",
                                                     i % 60, if i % 17 == 0 { 500 } else { 200 }, i * 3 % 97)).collect();
        let r = super::process(&lines, &store, &Settings::default(), None).unwrap();
        assert!(r.method.starts_with("ndjson+"), "{}", r.method);
        assert!(r.text.contains("one JSON object per line (200 lines)") && r.text.contains("/api/item/199"));
        let mut t = String::from("NAME                      READY   STATUS             RESTARTS   AGE\n");
        for i in 0..400 {
            let status = if i % 50 == 7 { "CrashLoopBackOff" } else { "Running" };
            t.push_str(&format!("{:<26}{:<8}{:<19}{:<11}{}d\n", format!("web-{i:04x}-ab{}", i % 9), "1/1", status, i % 4, i % 30));
        }
        let r = super::process(&t, &store, &Settings::default(), None).unwrap();
        assert_eq!(r.method, "aligned+table-grouped(lossless)", "READY is the same on every row: written once");
        let r = super::process(&t, &store, &Settings { full_view_tokens: 1500, ..Settings::default() }, None).unwrap();
        assert!(r.method.starts_with("aligned+table-capped"), "{}", r.method);
        assert!(r.text.contains("NAME|READY|STATUS|RESTARTS|AGE") && r.text.contains("STATUS: Running 392, CrashLoopBackOff 8"), "{}", &r.text[..600]);
        let mut svc = String::from("Status   Name               DisplayName\n------   ----               -----------\n");
        for i in 0..300 {
            let (status, name) = (if i % 3 == 0 { "Stopped" } else { "Running" }, format!("svc{i}"));
            svc.push_str(&format!("{status:<9}{name:<19}Service number {i} host\n"));
        }
        let r = super::process(&svc, &store, &Settings::default(), None).unwrap();
        assert_eq!(r.text, svc, "{}", r.method);
        let r = super::process(&svc, &store, &Settings { full_view_tokens: 800, ..Settings::default() }, None).unwrap();
        assert!(r.text.contains("Running|svc1|Service number 1 host"), "values with spaces stay whole: {}", &r.text[..300]);
    }

    #[test]
    fn right_aligned_number_columns_split_cleanly() {
        use super::{Settings, Store};
        let mut t = format!("{:<4}{:>25}{:>9} {}\n{:<4}{:>25}{:>9} {}\n", "Mode", "LastWriteTime", "Length", "Name", "----", "-------------", "------", "----");
        for i in 0..900u64 {
            let size = i * 7919 % 9_999_991 + 1;
            t.push_str(&format!("-a----   {:>2}/{:02}/2026  {:>2}:{:02} PM {:>8} file{i}.dll\n", 1 + i % 12, 1 + i % 28, 1 + i % 12, i % 60, size));
        }
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let r = super::process(&t, &store, &Settings::default(), None).unwrap();
        assert!(r.method.starts_with("aligned+"), "{}", r.method);
        let size = 7919 * 5 + 1;
        assert!(r.text.contains(&format!("|{size}|file5.dll")), "{}", &r.text[..r.text.len().min(800)]);
    }

    #[test]
    fn a_log_too_large_for_its_repeats_view_gets_a_digest_within_the_budget() {
        use super::{Settings, Store};
        let mut log = String::new();
        for i in 0..1500u32 {
            let req = format!("{:08x}-{:04x}-4{:03x}-8{:03x}-{:012x}", i.wrapping_mul(2654435761), i % 65535, i % 4095, (i * 7) % 4095, u64::from(i) * 977);
            let path = ["servers/detail", "flavors", "images", "os-keypairs"][(i % 4) as usize];
            let level = if i % 97 == 0 { "ERROR" } else { "INFO" };
            log.push_str(&format!("2026-11-30 10:{:02}:{:02}.{:03} {level} api.server [req-{req}] 10.0.{}.{} \"GET /v2/{:032x}/{path}\" status: {} time: 0.{}\n",
                                  i / 60 % 60, i % 60, i % 1000, i % 7, i % 200, u128::from(i) * 7919, if level == "ERROR" { 500 } else { 200 }, i * 37 % 9999));
        }
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let r = super::process(&log, &store, &Settings::default(), None).unwrap();
        assert!(r.method == "logs-digest" || r.method == "fields-digest", "{}", r.method);
        assert!(r.tokens_out <= Settings::default().full_view_tokens, "{} tokens", r.tokens_out);
        assert!(r.text.starts_with("[pithio: NOTE level 3, focused: 1501 lines"), "{}", &r.text[..200]);
        let lines: Vec<&str> = log.split('\n').collect();
        for (i, l) in lines.iter().enumerate().filter(|(_, l)| l.contains(" ERROR ")) {
            assert!(r.text.contains(&format!("{}: {l}", i + 1)) || r.text.contains("kind of line naming a problem"), "problem line {}", i + 1);
        }
        assert!(regex::Regex::new(r"\[… lines \d+-\d+ NOT shown: \d+ lines").unwrap().is_match(&r.text), "every gap says how many lines it holds");
    }

    #[test]
    fn nested_lists_are_cut_with_paths_that_fetch_the_rest() {
        use super::{Settings, Store};
        let comps: Vec<String> = (0..60).map(|c| {
            let lic: Vec<String> = (0..40).map(|l| format!("{{\"id\":\"LIC-{c}-{l}\",\"text\":\"license text number {l} of component {c}\"}}")).collect();
            format!("{{\"name\":\"component-{c}\",\"version\":\"1.{c}.0\",\"licenses\":[{}]}}", lic.join(","))
        }).collect();
        let doc = format!("{{\"bomFormat\":\"CycloneDX\",\"metadata\":{{\"tool\":\"x\"}},\"components\":[{}]}}", comps.join(","));
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let s = Settings { full_view_tokens: 3000, ..Settings::default() };
        let r = super::process(&doc, &store, &s, None).unwrap();
        assert!(r.method.contains("+nested"), "{}", r.method);
        assert!(r.tokens_out <= 3000 + 300, "{} tokens", r.tokens_out);
        let m = r.text.split("pithio more --item N --path '").nth(1).expect("a list marker");
        let path = m.split('\'').next().unwrap();
        let first = m.split("(N = ").nth(1).unwrap().split("..").next().unwrap().parse::<usize>().unwrap();
        let handle = r.text.split("pithio_more(handle='").nth(1).unwrap().split('\'').next().unwrap();
        let got = store.item_in(handle, Some(path), first, &[]).unwrap();
        let c: usize = path.split('[').nth(1).unwrap().trim_end_matches("].licenses").parse().unwrap();
        assert!(got.contains(&format!("LIC-{c}-{}", first - 1)), "{path} item {first}: {got}");
    }

    #[test]
    fn config_files_are_never_folded_like_logs_and_logs_with_list_marks_stay_logs() {
        use super::{Settings, Store};
        use crate::detect::detect;
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let manifest: String = (0..60).map(|i| format!("- name: worker-{i}\n  image: registry.local/app:{}\n  replicas: {}\n", i % 3, i % 4)).collect();
        assert_eq!(detect(&manifest), "config");
        let r = super::process(&manifest, &store, &Settings::default(), None).unwrap();
        assert_eq!(r.text, manifest, "{}", r.method);
        let log: String = (0..80).map(|i| format!("- 11315664{i:02} 2005.11.09 dn{} Nov 9 12:01:{:02} dn{}/dn{} crond[{}]: (root) CMD (run-parts /etc/cron.hourly)\n",
                                                   i % 9, i % 60, i % 9, i % 9, 2900 + i)).collect();
        assert_ne!(detect(&log), "config");
        let go: String = (0..12).map(|i| format!("func handler{i}(w http.ResponseWriter, r *http.Request) {{\n\tcfg := Config{{\n\t\tName: \"svc{i}\",\n\t\tPort: {},\n\t}}\n\tserve(w, r, cfg)\n}}\n\n", 8000 + i)).collect();
        assert_eq!(detect(&go), "code");
        let big: String = (0..900).map(|i| format!("service{i}:\n  image: registry.local/svc{i}:1.{i}\n  env:\n    - name: MODE\n      value: \"{}\"\n", i % 5)).collect();
        let r = super::process(&big, &store, &Settings::default(), None).unwrap();
        assert_eq!(r.method, "config-outline");
        let lines: Vec<&str> = big.split('\n').collect();
        for l in r.text.lines().filter_map(|l| l.split_once(": ").filter(|(n, _)| n.trim().parse::<usize>().is_ok())) {
            assert_eq!(lines[l.0.trim().parse::<usize>().unwrap() - 1], l.1);
        }
        assert!(r.text.starts_with("[pithio: NOTE level 3, outline of a config or markup file"));
    }

    #[test]
    fn field_lines_keep_their_values_and_logs_with_fixed_words_stay_logs() {
        use super::{Settings, Store};
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let paths = ["/", "/login", "/api/items", "/static/app.js", "/search"];
        let mut log = String::new();
        for i in 0..2000 {
            let status = if i == 1234 { 503 } else if i % 41 == 0 { 404 } else { 200 };
            log.push_str(&format!("10.0.{}.{} - - [01/Dec/2026:10:{:02}:{:02} +0000] \"GET {}?q={i} HTTP/1.1\" {status} {} \"-\" \"Mozilla/5.0\"\n",
                                  i % 9, i % 250, i / 60 % 60, i % 60, paths[i % 5], 500 + i % 777));
        }
        let r = super::process(&log, &store, &Settings::default(), None).unwrap();
        assert_eq!(r.method, "fields-digest");
        assert!(r.tokens_out <= Settings::default().full_view_tokens);
        let l1235 = log.lines().nth(1234).unwrap();
        assert!(r.text.contains(&format!("1235: {l1235}")), "the single 503 is shown exactly");
        assert!(r.text.contains("200 1950") && r.text.contains("404 49") && r.text.contains("503 1"), "exact counts per status");
        assert!(r.text.contains("[addresses in the lines NOT shown"));
        let app: String = (0..300).map(|i| format!("2026-12-01 10:00:{:02} INFO worker {} processed batch {} in 12 ms\n", i % 60, i % 7, i)).collect();
        assert!(super::process(&app, &store, &Settings::default(), None).unwrap().method.starts_with("logs-collapsed"));
        let tests: String = (0..300).map(|i| format!("test tests::case_{i} ... ok\n")).collect();
        assert!(super::process(&tests, &store, &Settings::default(), None).unwrap().tokens_out < 1000);
    }

    #[test]
    fn a_wide_table_fits_the_budget_and_names_every_column_with_its_range() {
        use super::{Settings, Store};
        let cols: Vec<String> = (0..120).map(|c| format!("metric_{c}")).collect();
        let mut csv = format!("country,year,{}\n", cols.join(","));
        for r in 0..400 {
            let vals: Vec<String> = (0..120).map(|c| format!("{}.{}", (r * 31 + c * 7) % 997, c % 10)).collect();
            csv.push_str(&format!("Country{},{},{}\n", r / 20, 1900 + r % 20, vals.join(",")));
        }
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let s = Settings::default();
        let r = super::process(&csv, &store, &s, None).unwrap();
        assert_eq!(r.method, "table-capped");
        assert!(r.tokens_out <= s.full_view_tokens, "{} tokens", r.tokens_out);
        let named = cols.iter().filter(|c| r.text.contains(&format!("{c}: min "))).count();
        assert!(named >= 60, "a range for most columns, not 8: {named}");
    }

    #[test]
    fn search_results_are_grouped_exactly_or_indexed_by_file() {
        use super::{Settings, Store};
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let mut small = String::new();
        for f in 0..6 {
            for n in 0..8 {
                small.push_str(&format!("src/services/payments/module_{f}/handlers.py:{}:    result = process_order(order_{n}, retries=3)\n", 10 + n * 7));
            }
        }
        let r = super::process(&small, &store, &Settings::default(), None).unwrap();
        assert_eq!(r.method, "search-grouped(lossless)");
        for input in [small.clone(), small.replace('\n', "\r\n"), small.trim_end().replace('\n', "\r\n")] {
            let out = super::process(&input, &store, &Settings::default(), None).unwrap();
            let check = |view: &str| crate::audit::contract::check(&input, view, &out.method, &Store::handle(&input));
            assert!(check(&out.text).declared_formatting);
            assert!(check(&out.text.replace("CRLF rendered as LF", "formatted")).failure.is_some());
            assert!(check(&out.text.replace("process_order", "other_order")).failure.is_some());
        }
        assert!(r.text.contains("src/services/payments/module_3/handlers.py\n  10:     result = process_order(order_0, retries=3)\n  17:"));
        let big = |files: usize| -> String {
            let mut s = String::new();
            for f in 0..files {
                for n in 0..12 {
                    s.push_str(&format!("lib/pkg_{f}/core.py:{}: return compute_value(x_{n}, y_{f}, mode='fast')  # step {n}\n", 5 + n * 11));
                }
            }
            s
        };
        let r = super::process(&big(100), &store, &Settings::default(), None).unwrap();
        assert_eq!(r.method, "search-focused");
        assert!(r.tokens_out <= Settings::default().full_view_tokens);
        assert!(r.text.contains("lib/pkg_99/core.py (12): 5,16,27"), "every file with its count and line numbers");
        let r = super::process(&big(400), &store, &Settings::default(), None).unwrap();
        assert!(r.tokens_out <= Settings::default().full_view_tokens && r.text.contains(" of the 400 files listed"));
        let log: String = (0..60).map(|i| format!("nova-api.log.1.2017-05-16_13:53:{:02} 2017-05-16 00:00:{:02} INFO request {i}\n", i % 60, i % 60)).collect();
        assert!(!crate::search::is_search(&log));
    }

    #[test]
    fn shaping_keeps_what_the_next_call_needs() {
        use super::{Settings, Store};
        let issue = |i: usize| format!(concat!(r#"{{"key":"OPS-{i}","assignee":{{"self":"https://x.atlassian.net/rest/api/2/user?accountId=5b1{i}","#,
            r#""accountId":"5b1{i}","displayName":"Dana Ray","active":true}},"team":"Platform","labels":[{{"id":{i},"name":"infra","#,
            r#""color":"ff0000","description":"Runs the build farm"}}],"url":"https://api.github.com/x/{i}","summary":"Fix {i}"}}"#), i = i);
        let text = format!("[{}]", (1..=40).map(issue).collect::<Vec<_>>().join(","));
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let r = super::process(&text, &store, &Settings::default(), None).unwrap();
        assert!(r.text.starts_with("[pithio: NOTE level 2, every item shown"), "{}", &r.text[..200]);
        assert!(r.text.contains("Dana Ray (5b140)"), "the account id an assignment needs");
        assert!(r.text.contains("Platform"), "`team` outside Slack is content");
        assert!(r.text.contains("Runs the build farm"), "a label with a description keeps it");
        assert!(r.text.contains("API link field 40") && !r.text.contains("api.github.com/x/"));
    }

    #[test]
    fn quiet_ci_sections_fold_to_their_title() {
        let mut text = String::new();
        let mut push = |s: &str| text.push_str(&format!("test (ubuntu)\tUNKNOWN STEP\t2026-11-27T11:30:00.1Z {s}\n"));
        push("Current runner version: '2.330.0'");
        push("##[group]Run actions/setup-node@v4");
        for i in 0..8 { push(&format!("Resolving node version {i}")); }
        push("##[endgroup]");
        push("##[group]Run npm ci");
        for i in 0..8 { push(&format!("added package {i}")); }
        push("npm warn deprecated inflight@1.0.6");
        push("##[endgroup]");
        push("##[group]Run npm test");
        for i in 0..8 { push(&format!("ok {i}")); }
        push("##[endgroup]");
        let (body, note) = super::ci_log(&text).unwrap();
        assert!(body.contains("##[group]Run actions/setup-node@v4\n[pithio: 9 quiet lines folded]\n##[group]Run npm ci"), "{body}");
        assert!(body.contains("added package 7\nnpm warn deprecated"), "{body}");
        assert!(body.contains("ok 7"), "{body}");
        assert!(body.contains("Current runner version"), "{body}");
        assert!(note.contains("1 quiet section (9 lines) folded"), "{note}");
    }

    #[test]
    fn record_list_inside_a_top_level_array_is_found() {
        let rows: Vec<String> = (0..40).map(|i| format!("{{\"country\": \"c{i}\", \"value\": {}.5}}", i * 7)).collect();
        let obj = loads(&format!("[{{\"page\": 1}}, [{}]]", rows.join(","))).unwrap();
        let (n, path) = main_list(&obj, &mut Vec::new());
        assert_eq!(n, 40);
        assert_eq!(show_path(&path.unwrap()), "[1]");
    }

    #[test]
    fn unique_integer_counts_get_min_max_but_ids_do_not() {
        let rows: Vec<String> = (0..40).map(|i| format!("{{\"objectID\": {}, \"downloads\": {}}}", 1000 + i, 5000 + i * 37)).collect();
        let obj = loads(&format!("[{}]", rows.join(","))).unwrap();
        let f = facets(obj.as_list().unwrap(), 8).unwrap();
        assert!(f.contains("downloads: min 5000, max 6443"), "{f}");
        assert!(!f.contains("objectID"), "{f}");
    }
}
