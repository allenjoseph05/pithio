use super::Input;
use super::{err, more, put, same, Outcome, Res, Settings, COMPLETE_SHARE_PCT, LEVEL1};
use crate::formats::json::{self, dumps, Val};
use crate::formats::num;
use crate::formats::tabula;
use crate::formats::text;
use crate::formats::tokens::ntok;
use crate::formats::value::to_text;
use crate::pipeline::shape::{self, Removed};
use crate::select::bm25::{top_k, words, Bm25};
use indexmap::IndexMap;
use std::collections::{BTreeMap, HashSet};

fn keyed_map(v: &Val) -> bool {
    matches!(v, Val::Dict(d) if d.len() >= 10 && d.values().all(|x| matches!(x, Val::Dict(e) if !e.is_empty()) || matches!(x, Val::List(l) if !l.is_empty())))
}

const IDX: char = '\u{1}';

pub(super) fn show_path(path: &[String]) -> String {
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

pub(super) fn main_list(obj: &Val, path: &mut Vec<String>) -> (usize, Option<Vec<String>>) {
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

pub(crate) fn json_root(text: &str) -> Option<Val> {
    if let Ok(v) = json::loads(text::strip(text)) {
        return Some(v);
    }
    if let Some(list) = ndjson(text) {
        return json::loads(&list).ok();
    }
    let (_, body, _, _) = json_with_preamble(text)?;
    json::loads(&body).ok()
}

fn find_at<'a>(obj: &'a Val, path: &[String]) -> Option<&'a Val> {
    let mut o = obj;
    for k in path {
        o = match (k.strip_prefix(IDX), o) {
            (Some(i), Val::List(l)) => l.get(i.parse::<usize>().ok()?)?,
            (_, Val::Dict(d)) => d.get(k.as_str())?,
            _ => return None,
        };
    }
    Some(o)
}

pub(crate) fn view_list(original: &Val) -> Option<(String, Vec<Val>)> {
    let shaped = shape::shape(original, &mut Removed::default()).ok();
    let obj = shaped.as_ref().unwrap_or(original);
    let (_, path) = main_list(obj, &mut Vec::new());
    let path = path?;
    let source = find_at(original, &path);
    let shown = show_path(&path);
    let at = if shown.is_empty() {
        "$".to_string()
    } else if shown.starts_with('[') {
        format!("${shown}")
    } else {
        format!("$.{shown}")
    };
    let entries = match (get_at(obj, &path), source) {
        (Val::List(l), Some(Val::List(o))) if o.len() == l.len() => o.clone(),
        (Val::List(l), _) => l.clone(),
        (Val::Dict(d), src) => d
            .iter()
            .map(|(k, v)| {
                let full = src.and_then(Val::as_dict).and_then(|o| o.get(k.as_str())).unwrap_or(v);
                let mut one = IndexMap::new();
                one.insert(k.clone(), full.clone());
                Val::Dict(one)
            })
            .collect(),
        _ => return None,
    };
    Some((at, entries))
}

pub(crate) fn view_rows(obj: &Val) -> Option<Vec<Val>> {
    let (_, path) = main_list(obj, &mut Vec::new());
    match find_at(obj, &path?)? {
        Val::List(l) => Some(l.clone()),
        _ => None,
    }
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

pub(super) fn num(v: &Val) -> Res<Option<(f64, bool)>> {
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
            _ => {
                out.insert(format!("{pre}{k}"), v.clone());
            }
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
    let flats: Vec<IndexMap<String, Val>> = rows
        .iter()
        .filter_map(Val::as_dict)
        .map(|d| {
            let mut o = IndexMap::new();
            flat(d, "", 0, &mut o);
            o
        })
        .collect();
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
                    if *from_json {
                        s.insert("nan".into());
                    } else {
                        str_nans += 1;
                    }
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
                        Ok(false) => {
                            all_int = false;
                            break;
                        }
                    }
                }
                let name: String = k
                    .rsplit('.')
                    .next()
                    .unwrap_or(k)
                    .chars()
                    .filter(char::is_ascii_alphanumeric)
                    .map(|c| c.to_ascii_lowercase())
                    .collect();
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
                    if lo.is_none_or(|(l, _)| x < l) {
                        lo = Some((x, v));
                    }
                    if hi.is_none_or(|(h, _)| x > h) {
                        hi = Some((x, v));
                    }
                }
            }
            let xs: Vec<f64> = nums.iter().map(|(x, _)| *x).collect();
            let mean = num::compensated_sum(&xs) / xs.len() as f64;
            parts.push(format!(
                "{k}: min {}, max {}, mean {} (mean rounded)",
                to_text(lo.unwrap().1),
                to_text(hi.unwrap().1),
                fmt_mean(mean)?
            ));
        } else if (2..=15).contains(&distinct.len())
            && scal.iter().filter(|v| !matches!(v, Val::Null)).map(|v| set_key(v)).collect::<HashSet<_>>().len() >= 2
            && scal.iter().all(|v| text::len(&to_text(v)) <= 40)
        {
            let mut cnt: IndexMap<String, usize> = IndexMap::new();
            for v in &scal {
                let key = if matches!(v, Val::Null) { "none".to_string() } else { to_text(v) };
                *cnt.entry(key).or_insert(0) += 1;
            }
            let mut top: Vec<(String, usize)> = cnt.into_iter().collect();
            top.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
            let mut txt = top.iter().take(8).map(|(v, c)| format!("{v} {c}")).collect::<Vec<_>>().join(", ");
            if top.len() > 8 {
                txt.push_str(&format!(
                    ", {} {}",
                    text::count(top.len() - 8, "other value"),
                    top[8..].iter().map(|(_, c)| c).sum::<usize>()
                ));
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
        if ntok(&facets(rows, mid)?) <= max_tokens {
            lo = mid
        } else {
            hi = mid - 1
        }
    }
    facets(rows, lo)
}

pub(super) fn previews(obj: Val, max_chars: usize) -> (Val, Option<String>) {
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
            Val::Dict(d) => Val::Dict(
                d.iter()
                    .map(|(k, x)| {
                        let nk = if key.is_empty() { k.clone() } else { format!("{key}.{k}") };
                        (k.clone(), walk(x, &nk, max_chars, cut))
                    })
                    .collect(),
            ),
            Val::List(l) => Val::List(l.iter().map(|x| walk(x, key, max_chars, cut)).collect()),
            _ => v.clone(),
        }
    }
    let new: Vec<Val> = coll.iter().map(|e| walk(e, "", max_chars, &mut cut)).collect();
    if cut.is_empty() {
        return (obj, None);
    }
    let note = format!(
        "long text cut to previews of ~{max_chars} characters: {}",
        cut.iter()
            .map(|(k, c)| format!("'{k}' in {c} item{}", if *c > 1 { "s" } else { "" }))
            .collect::<Vec<_>>()
            .join(", ")
    );
    (set_at(obj, &path, Val::List(new)), Some(note))
}

pub(super) fn bm25_keep(items: &[String], focus: &str, k: usize) -> Vec<usize> {
    let docs: Vec<Vec<String>> = items
        .iter()
        .map(|t| {
            let w = words(t);
            if w.is_empty() {
                vec!["<e>".into()]
            } else {
                w
            }
        })
        .collect();
    top_k(&Bm25::new(&docs).scores(&words(focus)), k)
}

pub(super) fn not_shown(what: &str, n: usize, shown: usize, first: bool) -> String {
    let rest = n.saturating_sub(shown);
    if first {
        format!("{what} {}-{n} are NOT shown here; do not guess them, fetch the one you need", shown + 1)
    } else {
        format!("the other {rest} {what} are NOT shown here; do not guess them, fetch the one you need")
    }
}

pub(super) fn cap_nested(v: &Val, k: usize, path: Option<&str>, kept: bool, records: bool, cuts: &mut usize) -> Val {
    match v {
        Val::List(items) => {
            let n = items.len();
            let mut out: Vec<Val> = items
                .iter()
                .take(k)
                .enumerate()
                .map(|(i, x)| cap_nested(x, k, path.map(|p| format!("{p}[{i}]")).as_deref(), kept, records, cuts))
                .collect();
            if n > k {
                *cuts += 1;
                let how = match path {
                    _ if !kept => {
                        "no copy kept (this output looks like it holds a secret); fetch the source again".to_string()
                    }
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
                let how = if kept {
                    "find them in the original with pithio more --grep KEY"
                } else {
                    "no copy kept; fetch the source again"
                };
                out.insert(
                    "…".to_string(),
                    Val::Str(format!(
                        "{} NOT shown ({}{more}): {how}",
                        text::count(n - k, "more key"),
                        others.join(", ")
                    )),
                );
            }
            Val::Dict(out)
        }
        other => other.clone(),
    }
}

pub(super) fn preview_all(v: &Val, max: usize) -> Val {
    match v {
        Val::Str(s) if text::len(s) > max + 200 => {
            Val::Str(format!("{} [… {} more characters]", s.chars().take(max).collect::<String>(), text::len(s) - max))
        }
        Val::List(l) => Val::List(l.iter().map(|x| preview_all(x, max)).collect()),
        Val::Dict(d) => Val::Dict(d.iter().map(|(k, x)| (k.clone(), preview_all(x, max))).collect()),
        other => other.clone(),
    }
}

const STATUS_KEYS: &[&str] = &["status", "state", "conclusion", "result", "outcome", "phase", "health"];

fn failed_item(v: &Val, depth: usize) -> bool {
    let Val::Dict(d) = v else { return false };
    d.iter().any(|(k, x)| {
        let k = k.to_ascii_lowercase();
        match x {
            Val::Str(s) if STATUS_KEYS.contains(&k.as_str()) => {
                crate::formats::patterns::failure_status().is_match(s.trim())
            }
            Val::Null | Val::Bool(false) => false,
            Val::Str(s) if s.is_empty() => false,
            Val::List(l) if l.is_empty() => false,
            _ if k == "error" || k == "errors" => true,
            Val::Dict(_) if depth == 0 => failed_item(x, 1),
            _ => false,
        }
    })
}

const KINDS_SHOWN: usize = 30;

fn failure_kind(v: &Val, named: bool) -> String {
    let Val::Dict(d) = v else { return String::new() };
    let name = ["name", "workflow_name", "path", "job", "title", "kind"]
        .iter()
        .filter(|_| named)
        .find_map(|k| d.get(*k).filter(|x| matches!(x, Val::Str(_))).map(to_text))
        .unwrap_or_default();
    let status = d
        .iter()
        .find_map(|(k, x)| match x {
            Val::Str(s)
                if STATUS_KEYS.contains(&k.to_ascii_lowercase().as_str())
                    && crate::formats::patterns::failure_status().is_match(s.trim()) =>
            {
                Some(s.clone())
            }
            _ => None,
        })
        .unwrap_or_else(|| "error".into());
    format!("{name} {status}").trim().to_string()
}

fn failure_summary(items: &[Val]) -> Option<String> {
    let failed: Vec<(usize, &Val)> = items.iter().enumerate().filter(|(_, x)| failed_item(x, 0)).collect();
    let by = |named: bool| {
        let mut kinds: IndexMap<String, (usize, usize)> = IndexMap::new();
        for (i, x) in &failed {
            kinds.entry(failure_kind(x, named)).or_insert((i + 1, 0)).1 += 1;
        }
        kinds
    };
    let mut kinds = by(true);
    if kinds.len() > KINDS_SHOWN {
        kinds = by(false);
    }
    let total: usize = kinds.values().map(|v| v.1).sum();
    if total == 0 {
        return None;
    }
    let list: Vec<String> =
        kinds.iter().take(KINDS_SHOWN).map(|(k, (first, c))| format!("{k} x{c} (first: item {first})")).collect();
    let more = if kinds.len() > KINDS_SHOWN {
        format!(", and {}", text::count(kinds.len() - KINDS_SHOWN, "more kind"))
    } else {
        String::new()
    };
    Some(format!(
        "{total} item{} ha{} a status saying {} failed, by kind: {}{more}",
        if total == 1 { "" } else { "s" },
        if total == 1 { "s" } else { "ve" },
        if total == 1 { "it" } else { "they" },
        list.join(", ")
    ))
}

pub(super) fn cap(obj: Val, focus: Option<&str>, max_items: usize, facet_tokens: usize) -> Res<(Val, Option<String>)> {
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
                    let items: Vec<String> = keys
                        .iter()
                        .map(|k| {
                            let mut one = IndexMap::new();
                            one.insert(k.clone(), m[k.as_str()].clone());
                            dumps(&Val::Dict(one), false)
                        })
                        .collect();
                    (bm25_keep(&items, f, max_items), "most relevant to the focus")
                }
                None => ((0..max_items).collect(), "first"),
            };
            let kept: HashSet<usize> = keep.iter().copied().collect();
            let omitted: Vec<&String> = (0..n).filter(|i| !kept.contains(i)).map(|i| &keys[i]).collect();
            let mut note = format!(
                "{n} entries in total in '{where_}'; showing only {} ({how}); {}",
                keep.len(),
                not_shown("entries", n, keep.len(), how == "first")
            );
            let avg = omitted.iter().map(|k| text::len(k)).sum::<usize>() as f64 / omitted.len().max(1) as f64;
            if avg <= 24.0 {
                note.push_str(&format!(
                    "; other keys: {}",
                    omitted.iter().map(|k| k.as_str()).collect::<Vec<_>>().join(", ")
                ));
            }
            let sub: IndexMap<String, Val> =
                keep.iter().map(|&i| (keys[i].clone(), m[keys[i].as_str()].clone())).collect();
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
            let mut note = format!(
                "{n} items in total in '{where_}'; showing only {} ({how}); {}",
                keep.len(),
                not_shown("items", n, keep.len(), how == "first")
            );
            if let Some(failures) = failure_summary(items) {
                note.push_str(&format!("; {failures}"));
            }
            let f = facets_within(items, facet_tokens)?;
            if !f.is_empty() {
                note.push_str(&format!("; {f}"));
            }
            let kept: Vec<Val> = if how != "first" {
                note.push_str("; '_item' = original position (1 = first)");
                keep.iter()
                    .map(|&i| match &items[i] {
                        Val::Dict(d) => {
                            let mut nd = IndexMap::new();
                            nd.insert("_item".to_string(), Val::Int((i + 1).to_string()));
                            for (k, v) in d {
                                nd.insert(k.clone(), v.clone());
                            }
                            Val::Dict(nd)
                        }
                        other => other.clone(),
                    })
                    .collect()
            } else {
                keep.iter().map(|&i| items[i].clone()).collect()
            };
            Ok((set_at(obj, &path, Val::List(kept)), Some(note)))
        }
        _ => Ok((obj, None)),
    }
}

pub(super) fn ndjson(text: &str) -> Option<String> {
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
            if esc {
                esc = false
            } else if c == '\\' {
                esc = true
            } else if c == '"' {
                in_str = false
            }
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

fn level1_formatting(text: &str, s: &str, body: &str) -> &'static str {
    let flat = json::without_space(text);
    match tabula::audit_decode_reader(body) {
        Some(d) if d == text => "",
        Some(d) if d == flat => " (values exact; JSON whitespace not kept)",
        Some(d) if json::loads(&d).ok().zip(json::loads(s).ok()).is_some_and(|(a, b)| tabula::same_values(&a, &b)) => {
            " (values exact; JSON key order and whitespace not kept)"
        }
        _ if flat != text => " (values exact; JSON whitespace not kept)",
        _ => "",
    }
}

pub(super) fn view(inp: &Input, s: &str) -> Res<Outcome> {
    let Input { text, t_in, store, settings, focus, .. } = *inp;
    let Ok(mut obj) = json::loads(s) else { return Ok(same(text, t_in, "passthrough")) };
    let spaced = json::without_space(text) != text;
    if settings.complete_max_tokens > 0 {
        let whole = tabula::encode_reader(&obj);
        let wt = ntok(&whole);
        if wt + 150 > settings.full_view_tokens
            && wt + 150 <= settings.complete_max_tokens
            && wt * 100 <= t_in * COMPLETE_SHARE_PCT
        {
            let handle = put(store, text)?;
            let ws = level1_formatting(text, s, &whole);
            let out = format!("[pithio: NOTE {LEVEL1}{ws}: every item and every field, written as compact tables]\n{whole}\n[pithio: original {t_in} tokens: {}]", more(&handle));
            let t_out = ntok(&out);
            if t_out < t_in {
                return Ok(Outcome {
                    text: out,
                    tokens_in: t_in,
                    tokens_out: t_out,
                    method: "lossless(complete)".into(),
                });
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
    let level2 = |removed: &str| match (removed.is_empty(), spaced) {
        (true, false) => LEVEL1.to_string(),
        (true, true) => format!("{LEVEL1} (values exact; JSON whitespace not kept)"),
        (false, _) => "level 2, every item shown".to_string(),
    };
    let complete = tabula::encode_reader(&obj);
    let facet_tokens = settings.full_view_tokens / 4;
    let ct = ntok(&complete);
    let (body, note, level) = if ct + 150 <= settings.full_view_tokens {
        let (_, summary) = cap(obj, focus, usize::MAX, facet_tokens)?;
        let summary = summary.filter(|s| ct + ntok(s) + 150 <= settings.full_view_tokens);
        if summary.is_some() {
            method.push_str("+summary");
        }
        let level = if removed.is_empty() {
            format!("{LEVEL1}{}", level1_formatting(text, s, &complete))
        } else {
            level2(&removed)
        };
        (complete, summary, level)
    } else {
        let (body, note, level, m) =
            capped(&obj, focus, settings, store.keeps(), facet_tokens, &method, &level2(&removed))?;
        method = m;
        (body, note, level)
    };
    let handle = put(store, text)?;
    let header = format!("[pithio: NOTE {level}{}]\n", note.map(|n| format!(": {n}")).unwrap_or_default());
    let rem = if removed.is_empty() { String::new() } else { format!("{removed}; ") };
    let body = match &people {
        Some(p) => {
            format!("{body}\n[pithio: every person reduced to a name above, in full (every field), once each:]\n{p}")
        }
        None => body,
    };
    let out = format!("{header}{body}\n[pithio: {rem}original {t_in} tokens: {}]", more(&handle));
    let t_out = ntok(&out);
    if t_out >= t_in {
        return Ok(same(text, t_in, "passthrough(no gain)"));
    }
    Ok(Outcome { text: out, tokens_in: t_in, tokens_out: t_out, method })
}

fn capped(
    obj: &Val,
    focus: Option<&str>,
    settings: &Settings,
    kept: bool,
    facet_tokens: usize,
    method: &str,
    full_level: &str,
) -> Res<(String, Option<String>, String, String)> {
    let base = method.to_string();
    let mut best = None;
    for (step, (mi, pc)) in
        [(settings.max_items, settings.preview_chars), (15, 400), (10, 200), (5, 120)].into_iter().enumerate()
    {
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
            note = Some(match note {
                Some(n) => format!("{n}; {p}"),
                None => p,
            });
        }
        let mut body = tabula::encode_reader(&o);
        let room = settings.full_view_tokens.saturating_sub(note.as_deref().map_or(0, ntok) + 150);
        if ntok(&body) > room {
            let path = if focus.is_some_and(|f| !f.is_empty()) { None } else { Some("") };
            for kk in [50, 30, 20, 15, 10, 7, 5, 3, 2, 1] {
                let mut cuts = 0;
                let o2 = cap_nested(&o, kk, path, kept, false, &mut cuts);
                if cuts == 0 {
                    continue;
                }
                let b2 = tabula::encode_reader(&o2);
                let fits = ntok(&b2) <= room;
                if fits || kk == 1 {
                    body = b2;
                    m.push_str("+nested");
                    let what = if cuts == 1 {
                        "1 list or object inside the data cut to its first".to_string()
                    } else {
                        format!("{cuts} lists and objects inside the data cut to their first")
                    };
                    let c = format!(
                        "{what} {kk} entr{}, each cut saying how many were left out",
                        if kk == 1 { "y" } else { "ies" }
                    );
                    note = Some(match note {
                        Some(n) => format!("{n}; {c}"),
                        None => c,
                    });
                    break;
                }
            }
            if last && ntok(&body) > room {
                let o3 = preview_all(&o, pc);
                for kk in [50, 30, 20, 10, 5, 3] {
                    let mut cuts = 0;
                    let o4 = cap_nested(&o3, kk, path, kept, true, &mut cuts);
                    let b4 = tabula::encode_reader(&o4);
                    if ntok(&b4) + 80 <= room || kk == 3 {
                        body = b4;
                        m.push_str("+fields");
                        let fields = match cuts {
                            0 => String::new(),
                            1 => format!("; 1 object cut to its first {kk} fields, naming the fields left out"),
                            n => format!(
                                "; {n} objects cut to their first {kk} fields, each cut naming the fields left out"
                            ),
                        };
                        let c = format!("long text anywhere cut to previews of ~{pc} characters{fields}");
                        note = Some(match note {
                            Some(n) => format!("{n}; {c}"),
                            None => c,
                        });
                        break;
                    }
                }
            }
        }
        let lossy = m.contains("+capped") || m.contains("+previews") || m.contains("+nested") || m.contains("+fields");
        let fits = ntok(&body) + note.as_deref().map_or(0, ntok) + 150 <= settings.full_view_tokens;
        best = Some((body, note, if lossy { "level 3, focused".to_string() } else { full_level.to_string() }, m));
        if fits {
            break;
        }
    }
    Ok(best.expect("at least one attempt"))
}
