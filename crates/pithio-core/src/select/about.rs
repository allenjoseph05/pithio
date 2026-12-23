//! The parts of a stored original that best match a question, within a fixed size: paragraphs of a document, lines of
//! a log or table, records and values of JSON. Every part says where it stands, so the reader can get what is around it.

use crate::formats::json::{self, Val};
use crate::formats::patterns;
use crate::formats::text;
use crate::formats::tokens::ntok;
use crate::pipeline::{json_root, json_with_preamble, line_kind, view_list};
use crate::select::prose::{opens_section, relevance};
use regex::Regex;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fmt::Write;
use std::sync::OnceLock;

const PART_TOKENS: usize = 400;
const RECORD_TOKENS: usize = 200;
const RANKED_BYTES: usize = 1_000_000;
const SAME_KIND: usize = 3;
const FILL_TRIES: usize = 40;
const NAMED: f64 = 2.0;
const FAILED: f64 = 2.5;
const SURE: f64 = 6.0;
const VALUE_CHARS: usize = 300;
const QUOTED_CHARS: usize = 200;

#[derive(Clone, PartialEq, Debug)]
enum Place {
    Paragraph(usize),
    Lines(usize),
    Within(usize, usize),
    Item(usize),
    Outside,
}

struct Part<'a> {
    place: Place,
    body: Cow<'a, str>,
    value: Option<&'a Val>,
}

pub(crate) struct Terms {
    any: Option<Regex>,
    words: Vec<(String, String)>,
}

struct Hit {
    at: usize,
    word: usize,
    share: f64,
}

impl Terms {
    pub(crate) fn new(focus: &str) -> Terms {
        let mut words: Vec<(String, String)> = Vec::new();
        for w in focus.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()) {
            let w = w.to_lowercase();
            let n = w.chars().count();
            let keep = if w.chars().any(|c| c.is_ascii_digit()) { n } else { n.min((n / 2 + 1).max(4)) };
            let stem: String = w.chars().take(keep).collect();
            if !words.iter().any(|(s, _)| *s == stem) {
                words.push((stem, w));
            }
        }
        words.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then(a.cmp(b)));
        let pattern = words.iter().map(|(s, _)| regex::escape(s)).collect::<Vec<_>>().join("|");
        Terms { any: Regex::new(&format!("(?i){pattern}")).ok().filter(|_| !words.is_empty()), words }
    }

    fn hits(&self, s: &str) -> Vec<Hit> {
        let Some(any) = &self.any else { return Vec::new() };
        any.find_iter(s)
            .filter_map(|m| {
                let low = m.as_str().to_lowercase();
                let word = self.words.iter().position(|(stem, _)| *stem == low)?;
                let full = &self.words[word].1;
                let there: String = s[m.start()..].chars().take(full.chars().count()).collect();
                let share = if there.to_lowercase() == *full { 1.0 } else { 0.5 };
                Some(Hit { at: m.start(), word, share })
            })
            .collect()
    }

    pub(crate) fn found(&self, s: &str) -> BTreeMap<usize, f64> {
        let mut seen: BTreeMap<usize, f64> = BTreeMap::new();
        for h in self.hits(s) {
            let best = seen.entry(h.word).or_insert(h.share);
            *best = best.max(h.share);
        }
        seen
    }

    fn weights(&self, found: &[BTreeMap<usize, f64>]) -> Vec<f64> {
        let mut df = vec![0usize; self.words.len()];
        found.iter().flat_map(|f| f.keys()).for_each(|&t| df[t] += 1);
        let n = found.len() as f64;
        df.iter().map(|&d| (1.0 + (n - d as f64 + 0.5) / (d as f64 + 0.5)).ln()).collect()
    }

    pub(crate) fn scores(&self, found: &[BTreeMap<usize, f64>]) -> Vec<f64> {
        let weight = self.weights(found);
        found.iter().map(|f| f.iter().map(|(&t, share)| weight[t] * share).sum()).collect()
    }
}

pub(crate) fn identifier(w: &str) -> bool {
    let cs: Vec<char> = w.chars().collect();
    let digits = cs.iter().filter(|c| c.is_ascii_digit()).count();
    let humps = cs.windows(2).filter(|p| p[0].is_lowercase() && p[1].is_uppercase()).count();
    let opens_low = cs.first().is_some_and(|c| c.is_lowercase());
    digits >= 5
        || (digits > 0 && digits < cs.len())
        || cs.iter().any(|c| matches!(c, '_' | '/' | '\\'))
        || humps >= 2
        || (humps == 1 && opens_low)
}

pub(crate) fn exact_names(focus: &str) -> Vec<Regex> {
    let mut names: Vec<&str> = focus
        .split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric() && c != '_' && c != '/'))
        .filter(|w| identifier(w))
        .collect();
    names.sort_unstable();
    names.dedup();
    let edge = r"[^\p{L}\p{N}_]";
    let whole = |n: &&str| Regex::new(&format!(r"(?i)(?:^|{edge}){}(?:$|{edge})", regex::escape(n))).ok();
    names.iter().filter_map(whole).collect()
}

pub(crate) fn asks_what_failed(focus: &str) -> bool {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(concat!(
            r"(?i)\b(?:fail|error|wrong|brok|crash|exception|panic|abort|problem|kill|cancel)",
            r"|(?:\bnot|n[’']t)\s+(?:compile|build|start|run|work|pass|load)"
        ))
        .unwrap()
    })
    .is_match(focus)
}

fn colours() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"(?:\x1b|\^\[)\[[0-9;?]*[A-Za-z]").unwrap())
}

fn own_text(line: &str) -> &str {
    let after = line.match_indices('\t').nth(1).map_or(line, |(i, _)| &line[i + 1..]);
    let after = after.trim_start_matches('\u{feff}');
    let stamped = after.len() > 20 && after.as_bytes()[4] == b'-' && after.as_bytes()[10] == b'T';
    match after.find("Z ").filter(|&i| stamped && i < 32) {
        Some(i) => &after[i + 2..],
        None => line,
    }
}

fn flowing(lines: &[&str]) -> bool {
    if lines.len() < 3 {
        return true;
    }
    let mut openers = HashSet::new();
    let (mut carried, mut words) = (0, 0);
    for l in lines {
        let mut w = l.split_whitespace();
        let first = w.next().unwrap_or("");
        openers.insert(first);
        words += 1 + w.count();
        let bare = first.trim_end_matches([',', '.', ';', ':', ')']);
        carried += usize::from(!bare.is_empty() && bare.chars().all(char::is_lowercase));
    }
    let n = lines.len();
    carried * 5 >= n * 2 && openers.len() * 2 >= n && words >= 5 * n
}

fn sentence_starts(p: &str) -> Vec<usize> {
    let mut out = vec![0];
    let (mut ended, mut gap) = (false, false);
    for (i, c) in p.char_indices() {
        if c.is_whitespace() {
            gap = true;
            continue;
        }
        if ended && gap && (c.is_ascii_uppercase() || c.is_ascii_digit() || matches!(c, '"' | '\'' | '(' | '[')) {
            out.push(i);
        }
        ended = matches!(c, '.' | '!' | '?');
        gap = false;
    }
    out
}

fn cut_long(s: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut from = 0;
    while from < s.len() {
        let mut want = 3 * PART_TOKENS;
        let to = loop {
            let mut to = (from + want).min(s.len());
            while !s.is_char_boundary(to) {
                to += 1;
            }
            if to < s.len() {
                let window = &s[from..to];
                let nice = window.rfind([' ', ',', ';', '}', '>']).map(|p| p + 1).filter(|p| *p * 3 > window.len() * 2);
                to = nice.map_or(to, |p| from + p);
            }
            if want < 16 || ntok(&s[from..to]) <= PART_TOKENS {
                break to;
            }
            want /= 2;
        };
        out.push((from, to));
        from = to;
    }
    out
}

fn small(s: &str) -> bool {
    s.len() <= 3 * PART_TOKENS || (s.len() <= 20 * PART_TOKENS && ntok(s) <= PART_TOKENS)
}

fn split_lines<'a>(block: &'a str, first: usize, out: &mut Vec<Part<'a>>) {
    let mut open: Option<(usize, usize, usize, usize)> = None;
    let mut at = 0;
    let indent = |l: &str| l.len() - l.trim_start().len();
    let part = |place, a: usize, b: usize| Part { place, body: Cow::Borrowed(block[a..b].trim_end()), value: None };
    for (k, l) in block.split('\n').enumerate() {
        let (a, b) = (at, at + l.len());
        at = b + 1;
        let whole = small(l);
        let t = l.len() / 3 + 1;
        if let Some((from, line, depth, used)) = open {
            let text = own_text(l);
            let joined = text.len() == l.len() || patterns::names_problem(own_text(&block[from..a - 1]));
            if whole && joined && indent(text) > depth && used + t <= PART_TOKENS {
                open = Some((from, line, depth, used + t));
                continue;
            }
            out.push(part(Place::Lines(line), from, a - 1));
            open = None;
        }
        if whole {
            open = Some((a, first + k, indent(own_text(l)), t));
        } else {
            out.extend(cut_long(l).into_iter().map(|(x, y)| part(Place::Within(first + k, x), a + x, a + y)));
        }
    }
    if let Some((from, line, _, _)) = open {
        out.push(part(Place::Lines(line), from, block.len()));
    }
}

fn split_sentences<'a>(block: &'a str, first: usize, out: &mut Vec<Part<'a>>) {
    let mut starts = sentence_starts(block);
    starts.push(block.len());
    let mut pieces: Vec<(usize, usize)> = Vec::new();
    let (mut from, mut used) = (0, 0);
    for w in starts.windows(2) {
        let s = &block[w[0]..w[1]];
        if !small(s) {
            if from < w[0] {
                pieces.push((from, w[0]));
            }
            pieces.extend(cut_long(s).into_iter().map(|(a, b)| (w[0] + a, w[0] + b)));
            (from, used) = (w[1], 0);
            continue;
        }
        let t = ntok(s);
        if used + t > PART_TOKENS && from < w[0] {
            pieces.push((from, w[0]));
            (from, used) = (w[0], 0);
        }
        used += t;
    }
    if from < block.len() {
        pieces.push((from, block.len()));
    }
    let (mut line, mut line_start, mut counted) = (first, 0, 0);
    for (a, b) in pieces {
        let a = a + (block[a..b].len() - block[a..b].trim_start().len());
        for (p, _) in block[counted..a].match_indices('\n') {
            line += 1;
            line_start = counted + p + 1;
        }
        counted = a;
        let long = block[line_start..].find('\n').unwrap_or(block.len() - line_start) > 20 * PART_TOKENS;
        let place = if a > line_start && long { Place::Within(line, a - line_start) } else { Place::Paragraph(line) };
        if a < b {
            out.push(Part { place, body: Cow::Borrowed(block[a..b].trim_end()), value: None });
        }
    }
}

fn text_parts(text: &str, first: usize, rows: bool) -> Vec<Part<'_>> {
    let mut out = Vec::new();
    let mut block: Option<(usize, usize)> = None;
    let mut close = |from: usize, line: usize, to: usize| {
        let b = &text[from..to];
        if small(b) {
            out.push(Part { place: Place::Paragraph(line), body: Cow::Borrowed(b), value: None });
        } else if !rows && flowing(&b.split('\n').collect::<Vec<_>>()) {
            split_sentences(b, line, &mut out);
        } else {
            split_lines(b, line, &mut out);
        }
    };
    let mut at = 0;
    for (k, l) in text.split('\n').enumerate() {
        if l.trim().is_empty() {
            if let Some((from, line)) = block.take() {
                close(from, line, at - 1);
            }
        } else if block.is_none() {
            block = Some((at, first + k));
        }
        at += l.len() + 1;
    }
    if let Some((from, line)) = block {
        close(from, line, text.len());
    }
    out
}

fn leaves<'a>(v: &'a Val, path: &str, skip: &str, out: &mut Vec<(String, &'a Val)>) {
    if !skip.is_empty() && path == skip {
        return;
    }
    match v {
        Val::Dict(d) if !d.is_empty() => {
            for (k, x) in d {
                leaves(x, &if path.is_empty() { k.clone() } else { format!("{path}.{k}") }, skip, out);
            }
        }
        Val::List(l) if !l.is_empty() => {
            for (i, x) in l.iter().enumerate() {
                leaves(x, &format!("{path}[{i}]"), skip, out);
            }
        }
        _ => out.push((path.to_string(), v)),
    }
}

fn passage(s: &str, terms: &Terms) -> String {
    let n = s.chars().count();
    if n <= VALUE_CHARS {
        return s.to_string();
    }
    let hits = terms.hits(s);
    let near = |a: usize| {
        let inside = hits.iter().filter(|h| (a..a + VALUE_CHARS).contains(&h.at));
        inside.map(|h| h.word).collect::<BTreeSet<_>>().len()
    };
    let best = hits.iter().map(|h| h.at).max_by_key(|&a| (near(a), std::cmp::Reverse(a))).unwrap_or(0);
    let start = s[..best].chars().count().saturating_sub(40).min(n - VALUE_CHARS);
    let body: String = s.chars().skip(start).take(VALUE_CHARS).collect();
    format!("{}{body}{}", if start > 0 { "…" } else { "" }, if start + VALUE_CHARS < n { "…" } else { "" })
}

struct Question {
    terms: Terms,
    words: HashSet<String>,
    names: Vec<Regex>,
    failure: bool,
}

impl Question {
    fn new(focus: &str) -> Question {
        Question {
            terms: Terms::new(focus),
            words: focus
                .split(|c: char| !c.is_alphanumeric() && c != '_')
                .filter(|w| !w.is_empty())
                .map(str::to_lowercase)
                .collect(),
            names: exact_names(focus),
            failure: asks_what_failed(focus),
        }
    }

    fn reports_failure(&self, v: &Val) -> bool {
        self.failure && matches!(v, Val::Str(s) if patterns::failure_status().is_match(s.trim()))
    }

    fn holds_failure(&self, v: &Val) -> bool {
        match v {
            Val::Dict(d) => d.values().any(|x| self.holds_failure(x)),
            Val::List(l) => l.iter().any(|x| self.holds_failure(x)),
            _ => self.reports_failure(v),
        }
    }
}

fn best_values(v: &Val, skip: &str, q: &Question, budget: usize) -> (String, usize, usize) {
    let mut all = Vec::new();
    leaves(v, "", skip, &mut all);
    let text = |i: usize| match &all[i] {
        (p, Val::Str(s) | Val::Int(s)) => format!("{p}: {s}"),
        (p, _) => p.clone(),
    };
    let found: Vec<BTreeMap<usize, f64>> = (0..all.len()).map(|i| q.terms.found(&text(i))).collect();
    let weight = q.terms.weights(&found);
    let mut keys: HashMap<String, usize> = HashMap::new();
    let base = weight.len() + q.names.len() + 1;
    let gains: Vec<Vec<(usize, f64)>> = (0..all.len())
        .map(|i| {
            let (path, value) = &all[i];
            let mut g: Vec<(usize, f64)> = found[i].iter().map(|(&t, share)| (t, weight[t] * share)).collect();
            let t = text(i);
            let named = q.names.iter().enumerate().filter(|(_, n)| n.is_match(&t));
            g.extend(named.map(|(k, _)| (weight.len() + k, SURE)));
            if q.reports_failure(value) {
                g.push((base - 1, SURE));
            }
            let key = path.rsplit('.').next().unwrap_or("").split('[').next().unwrap_or("").to_lowercase();
            if q.words.contains(&key) {
                let next = base + keys.len();
                let id = *keys.entry(key).or_insert(next);
                g.push((id, SURE / (1 + path.matches(['.', '[']).count()) as f64));
            }
            g
        })
        .collect();
    let row = |i: usize| {
        let (p, x) = &all[i];
        let value = match x {
            Val::Str(s) => json::dumps(&Val::Str(passage(s, &q.terms)), true),
            other => json::dumps(other, true),
        };
        if p.is_empty() {
            value
        } else {
            format!("{p}: {value}")
        }
    };
    let size: Vec<f64> = (0..all.len())
        .map(|i| {
            let long = match all[i].1 {
                Val::Str(s) => s.len().min(VALUE_CHARS),
                _ => 0,
            };
            0.6 + 0.4 * (all[i].0.len() + long) as f64 / 120.0
        })
        .collect();
    let mut rows = BTreeMap::new();
    let (mut used, mut misses) = (0, 0);
    let mut told: BTreeSet<usize> = BTreeSet::new();
    let mut left: BTreeSet<usize> = (0..all.len()).collect();
    while misses < FILL_TRIES && used + 12 <= budget && !left.is_empty() {
        let fresh =
            |i: usize| gains[i].iter().map(|(t, g)| if told.contains(t) { 0.1 * g } else { *g }).sum::<f64>() / size[i];
        let Some(i) = left.iter().copied().map(|i| (fresh(i), i)).reduce(|a, b| if b.0 > a.0 { b } else { a }) else {
            break;
        };
        let i = i.1;
        left.remove(&i);
        let r = row(i);
        let t = ntok(&r) + 1;
        if used + t > budget {
            misses += 1;
            continue;
        }
        used += t;
        told.extend(gains[i].iter().map(|g| g.0));
        rows.insert(i, r);
    }
    let shown = rows.len();
    (rows.into_values().collect::<Vec<_>>().join("\n"), shown, all.len())
}

fn named(parts: &[Part], names: &[Regex]) -> Vec<f64> {
    let mut out = vec![0.0; parts.len()];
    for name in names {
        let holds: Vec<bool> = parts.iter().map(|p| name.is_match(&p.body)).collect();
        let share = holds.iter().filter(|h| **h).count() as f64 / parts.len() as f64;
        out.iter_mut().zip(&holds).filter(|(_, h)| **h).for_each(|(o, _)| *o += 1.0 - share);
    }
    out
}

fn narrowed(parts: &[Part], heads: &[bool], terms: &Terms, named: &[f64]) -> Vec<usize> {
    let size: usize = parts.iter().map(|p| p.body.len()).sum();
    if size <= RANKED_BYTES {
        return (0..parts.len()).collect();
    }
    let mut score = terms.scores(&parts.iter().map(|p| terms.found(&p.body)).collect::<Vec<_>>());
    score.iter_mut().zip(named).for_each(|(s, n)| *s += 100.0 * n);
    let mut order: Vec<usize> = (0..parts.len()).collect();
    order.sort_by(|&a, &b| score[b].total_cmp(&score[a]).then(a.cmp(&b)));
    let matching = order.iter().take_while(|&&i| score[i] > 0.0).count();
    let rest = order.split_off(matching);
    let step = (rest.len() / 1000).max(1);
    order.extend(rest.into_iter().step_by(step));
    let mut used = 0;
    let mut out: BTreeSet<usize> = (0..parts.len()).filter(|&i| heads[i] || parts[i].place == Place::Outside).collect();
    for i in order {
        used += parts[i].body.len();
        if used > RANKED_BYTES {
            break;
        }
        out.insert(i);
    }
    out.into_iter().collect()
}

fn numbered(body: &str, line: usize) -> String {
    let mut out = String::new();
    for (k, l) in body.split('\n').enumerate() {
        let _ = write!(out, "{}{}: {l}", if k > 0 { "\n" } else { "" }, line + k);
    }
    out
}

struct Source<'a> {
    parts: Vec<Part<'a>>,
    list: Option<(String, usize)>,
    page: Option<PageLines>,
    header: Option<&'a str>,
}

fn answer(src: Source, focus: &str, shown: &str, budget: usize) -> String {
    let q = Question::new(focus);
    let Source { mut parts, list, page, header } = src;
    if parts.is_empty() {
        return "[the original holds no text]".into();
    }
    let path = list.as_ref().map_or("", |l| l.0.as_str());
    let inner = path.trim_start_matches(['$', '.']).to_string();
    let all = parts.len();
    let heads: Vec<bool> =
        parts.iter().map(|p| matches!(p.place, Place::Paragraph(_)) && opens_section(text::strip(&p.body))).collect();
    let mut named = named(&parts, &q.names);
    let kept = narrowed(&parts, &heads, &q.terms, &named);
    let heads: Vec<bool> = kept.iter().map(|&i| heads[i]).collect();
    let mut some_values: HashMap<usize, (usize, usize)> = HashMap::new();
    for &i in &kept {
        let Some(v) = parts[i].value else { continue };
        let (skip, room) = match parts[i].place {
            Place::Item(_) => ("", RECORD_TOKENS),
            _ if list.is_some() => (inner.as_str(), 2 * RECORD_TOKENS),
            _ => ("", budget),
        };
        let whole = matches!(parts[i].place, Place::Item(_)) && parts[i].body.len() <= 20 * RECORD_TOKENS;
        if whole && ntok(&parts[i].body) <= RECORD_TOKENS {
            continue;
        }
        let (body, n, of) = best_values(v, skip, &q, room);
        if parts[i].place == Place::Outside {
            named[i] = q.names.iter().filter(|n| n.is_match(&body)).count() as f64;
        }
        some_values.insert(i, (n, of));
        parts[i].body = Cow::Owned(body);
    }
    let bodies: Vec<&str> = kept.iter().map(|&i| parts[i].body.as_ref()).collect();
    let mut score = relevance(&bodies, &heads, focus);
    score.iter_mut().zip(&kept).for_each(|(s, &i)| *s += NAMED * named[i]);
    if q.failure {
        let line = |l: &str| patterns::decisive().is_match(&colours().replace_all(l, " "));
        let failed = |i: usize, b: &str| match parts[i].value {
            Some(v) => matches!(parts[i].place, Place::Item(_)) && q.holds_failure(v),
            None => b.split('\n').any(line),
        };
        let hits = kept.iter().zip(&bodies).map(|(&i, b)| failed(i, b)).collect::<Vec<_>>();
        score.iter_mut().zip(hits).filter(|(_, h)| *h).for_each(|(s, _)| *s += FAILED);
    }
    let seen = |p: &Part| p.value.is_none() && !shown.is_empty() && shown.contains(text::strip(&p.body));
    let render = |i: usize| {
        let p = &parts[i];
        let values = some_values.get(&i).map(|(n, of)| format!("{n} of its {of} values"));
        let line = |l: usize| page.as_ref().map_or(Some(l), |g| g.line(&p.body));
        match p.place {
            Place::Paragraph(l) => match line(l) {
                Some(l) => format!("[line {l}]\n{}", p.body),
                None => p.body.to_string(),
            },
            Place::Lines(l) => match line(l) {
                Some(l) if page.is_none() => numbered(&p.body, l),
                Some(l) => format!("[line {l}]\n{}", p.body),
                None => p.body.to_string(),
            },
            Place::Within(l, from) => match line(l) {
                Some(l) if page.is_none() => format!("[line {l}, from byte {}]\n{}", from + 1, p.body),
                Some(l) => format!("[line {l}]\n{}", p.body),
                None => p.body.to_string(),
            },
            Place::Item(k) => {
                let of = list.as_ref().map_or(0, |l| l.1);
                let part = values.map(|v| format!(", {v}")).unwrap_or_default();
                format!("[item {k} of {of} in {path}{part}]\n{}", p.body)
            }
            Place::Outside => match values {
                Some(v) if list.is_some() => format!("[outside {path}, {v}]\n{}", p.body),
                Some(v) => format!("[{v}]\n{}", p.body),
                None => p.body.to_string(),
            },
        }
    };
    let mut order: Vec<usize> = (0..kept.len()).filter(|&j| !heads[j] && !bodies[j].is_empty()).collect();
    order.sort_by(|&a, &b| score[b].total_cmp(&score[a]).then(a.cmp(&b)));
    let mut chosen: BTreeMap<usize, String> = BTreeMap::new();
    let (mut used, mut misses) = (0, 0);
    let mut kinds: HashMap<String, usize> = HashMap::new();
    let mut later = Vec::new();
    let mut again = false;
    let mut queue = VecDeque::from(order);
    while misses < FILL_TRIES && used < budget {
        let Some(j) = queue.pop_front() else {
            if again || later.is_empty() {
                break;
            }
            again = true;
            queue.extend(later.drain(..));
            continue;
        };
        let p = &parts[kept[j]];
        if !again {
            if seen(p) {
                continue;
            }
            if matches!(p.place, Place::Lines(_)) {
                let n = kinds.entry(line_kind(own_text(&p.body))).or_insert(0);
                *n += 1;
                if *n > SAME_KIND {
                    later.push(j);
                    continue;
                }
            }
        }
        let row = render(kept[j]);
        let t = ntok(&row) + 1;
        if used + t <= budget {
            used += t;
            chosen.insert(kept[j], row);
        } else if chosen.is_empty() {
            used = budget;
            chosen.insert(kept[j], row[..cut_long(&row)[0].1].to_string());
        } else {
            misses += 1;
        }
    }
    let asked = quoted(focus);
    if chosen.is_empty() {
        return format!("[everything in the original that could match \"{asked}\" is already in the view]");
    }
    let mut out = String::new();
    if let Some(h) = header.filter(|_| !chosen.contains_key(&0)) {
        let _ = write!(out, "1: {h}");
    }
    let mut last: Option<bool> = header.map(|_| true);
    for (&i, row) in &chosen {
        let tight = page.is_none() && matches!(parts[i].place, Place::Lines(_));
        if let Some(before) = last.filter(|_| !out.is_empty()) {
            out.push_str(if before && tight { "\n" } else { "\n\n" });
        }
        out.push_str(row);
        last = Some(tight);
    }
    let items = chosen.keys().filter(|&&i| matches!(parts[i].place, Place::Item(_))).count();
    let n = if list.is_some() { items } else { chosen.len() };
    let s = |word: &str| format!("{word}{}", if n == 1 { "" } else { "s" });
    let other = "other words with --about find others";
    let note = match &list {
        Some((path, _)) if n == 0 => format!("the parts outside {path} that best match \"{asked}\"; {other}"),
        Some((path, of)) => {
            let more = if chosen.len() > items { " and the parts outside it" } else { "" };
            format!(
                "the {n} of {of} {} in {path}{more} that best match \"{asked}\"; --item K returns one in full, {other}",
                s("item")
            )
        }
        None if parts[0].value.is_some() => format!("the values that best match \"{asked}\"; {other}"),
        None => {
            let tight = chosen.keys().all(|&i| matches!(parts[i].place, Place::Lines(_)));
            let what = if tight { s("line") } else { s("paragraph") };
            let left = if shown.is_empty() { "" } else { " left out of the view" };
            let read = match &page {
                Some(_) => "line numbers are those of the stored HTML, --start LINE reads around one",
                None => "--start LINE reads around a line",
            };
            format!("the {n} {what}{left} that best match \"{asked}\", of {all}, in document order; {other}, {read}")
        }
    };
    let _ = write!(out, "\n\n[pithio: {note}]");
    out
}

fn quoted(focus: &str) -> String {
    let one: String = focus.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() <= QUOTED_CHARS {
        return one;
    }
    one.chars().take(QUOTED_CHARS).chain(['…']).collect()
}

struct PageLines {
    letters: String,
    lines: Vec<(usize, usize)>,
}

impl PageLines {
    fn new(html: &str) -> PageLines {
        let mut p = PageLines { letters: String::new(), lines: Vec::new() };
        let mut line = 1;
        let mut rest = html;
        while let Some(c) = rest.chars().next() {
            let skip = if c == '<' {
                hidden_length(rest).unwrap_or_else(|| tag_length(rest))
            } else if c == '&' {
                match rest[1..].find(';').filter(|e| *e < 12) {
                    Some(e) => {
                        entity(&rest[1..1 + e]).into_iter().for_each(|c| p.push(c, line));
                        e + 2
                    }
                    None => 1,
                }
            } else {
                p.push(c, line);
                c.len_utf8()
            };
            line += rest[..skip].matches('\n').count();
            rest = &rest[skip..];
        }
        p
    }

    fn push(&mut self, c: char, line: usize) {
        if c.is_alphanumeric() {
            if self.lines.last().is_none_or(|l| l.1 != line) {
                self.lines.push((self.letters.len(), line));
            }
            self.letters.extend(c.to_lowercase());
        }
    }

    fn line(&self, passage: &str) -> Option<usize> {
        let text = link_targets().replace_all(passage, "");
        let letters: String = text.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect();
        let n = letters.chars().count();
        let cut = |from: usize, len: usize| letters.chars().skip(from).take(len).collect::<String>();
        let mut tries = vec![cut(0, 60), cut(0, 400)];
        if n > 90 {
            tries.extend([cut(n / 3, 60), cut(2 * n / 3, 60)]);
        }
        tries.iter().filter(|t| t.chars().count() >= 8).find_map(|t| {
            let mut at = self.letters.match_indices(t.as_str());
            let first = at.next()?.0;
            let line = self.lines[self.lines.partition_point(|l| l.0 <= first) - 1].1;
            at.next().is_none().then_some(line)
        })
    }
}

fn clock() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"\d:\d\d").unwrap())
}

fn link_targets() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"!\[[^\]]*\]\([^)]*\)|\]\([^)]*\)").unwrap())
}

fn tag_length(rest: &str) -> usize {
    let mut quote = None;
    for (i, c) in rest.char_indices().skip(1) {
        match (quote, c) {
            (None, '>') => return i + 1,
            (None, '"' | '\'') if rest[..i].ends_with('=') => quote = Some(c),
            (Some(q), c) if q == c => quote = None,
            (None, '<') => return i,
            _ => {}
        }
    }
    rest.len()
}

fn hidden_length(rest: &str) -> Option<usize> {
    if rest.starts_with("<!--") {
        return Some(rest.find("-->").map_or(rest.len(), |e| e + 3));
    }
    ["script", "style", "noscript", "template", "svg"].iter().find_map(|name| {
        let head = rest.get(1..1 + name.len())?;
        let after = rest[1 + name.len()..].chars().next()?;
        if !head.eq_ignore_ascii_case(name) || !(after == '>' || after.is_whitespace()) {
            return None;
        }
        let close = format!("</{name}");
        let end = (0..rest.len()).filter(|&i| rest.as_bytes()[i] == b'<').find(|&i| {
            rest.as_bytes().get(i..i + close.len()).is_some_and(|b| b.eq_ignore_ascii_case(close.as_bytes()))
        });
        Some(end.map_or(rest.len(), |e| e + tag_length(&rest[e..])))
    })
}

fn entity(name: &str) -> Option<char> {
    let number = name.strip_prefix('#')?;
    let code = match number.strip_prefix(['x', 'X']) {
        Some(hex) => u32::from_str_radix(hex, 16).ok()?,
        None => number.parse().ok()?,
    };
    char::from_u32(code)
}

fn json_parts<'a>(root: &'a Val, rows: &'a [Val], path: &str) -> Vec<Part<'a>> {
    let mut parts: Vec<Part> = rows
        .iter()
        .enumerate()
        .map(|(k, r)| Part { place: Place::Item(k + 1), body: Cow::Owned(json::dumps(r, true)), value: Some(r) })
        .collect();
    let mut rest = Vec::new();
    leaves(root, "", path.trim_start_matches(['$', '.']), &mut rest);
    if rows.is_empty() || (path != "$" && !rest.is_empty()) {
        parts.push(Part { place: Place::Outside, body: Cow::Borrowed(""), value: Some(root) });
    }
    parts
}

/// The parts of `original` (kind `kind`, as `detect` names it) that best match `focus` in at most about `budget`
/// tokens, in the original's order, each with its place. Parts that `shown` (the view the reader has) holds are left out.
pub fn matching(original: &str, kind: &str, focus: &str, shown: &str, budget: usize) -> String {
    let text = original.replace("\r\n", "\n").replace('\r', "\n");
    if kind == "html" && text.trim_start().starts_with('<') {
        if let Some(md) = crate::formats::html::main_content_markdown(&text, true) {
            let parts = text_parts(&md, 1, false);
            if !parts.is_empty() {
                let page = Some(PageLines::new(&text));
                return answer(Source { parts, list: None, page, header: None }, focus, shown, budget);
            }
        }
    }
    if let Some(root) = json_root(&text) {
        let (path, rows) = view_list(&root).unwrap_or_default();
        let mut parts = json_parts(&root, &rows, &path);
        let around = if json::loads(text::strip(&text)).is_ok() { None } else { json_with_preamble(&text) };
        if let Some((before, _, partial, after)) = &around {
            let tail = format!("{partial}\n{after}");
            for (piece, line) in [(before, 1), (&tail, text.matches('\n').count() + 1 - tail.matches('\n').count())] {
                let owned = text_parts(piece, line, false).into_iter().map(|p| Part {
                    place: p.place,
                    body: Cow::Owned(p.body.into_owned()),
                    value: None,
                });
                parts.extend(owned.collect::<Vec<_>>());
            }
        }
        let list = Some((path, rows.len())).filter(|l| l.1 > 0);
        return answer(Source { parts, list, page: None, header: None }, focus, shown, budget);
    }
    let parts = text_parts(&text, 1, kind == "table");
    let first = text.split('\n').next().unwrap_or("");
    let header = Some(first).filter(|h| kind == "table" && h.len() <= 1000 && !clock().is_match(h));
    answer(Source { parts, list: None, page: None, header }, focus, shown, budget)
}

#[cfg(test)]
mod tests {
    use super::matching;
    use crate::detect::detect;
    use crate::formats::tokens::ntok;
    use crate::store::{Store, ABOUT_TOKENS};

    fn about(text: &str, focus: &str) -> String {
        let r = matching(text, detect(text), focus, "", ABOUT_TOKENS);
        assert!(ntok(&r) <= ABOUT_TOKENS + 150, "{} tokens\n{}", ntok(&r), r.chars().take(600).collect::<String>());
        r
    }

    fn log(n: usize) -> Vec<String> {
        (0..n).map(|i| format!("2026-12-01T10:{:02}:{:02}Z INFO request id={i} served", i / 60 % 60, i % 60)).collect()
    }

    #[test]
    fn paragraphs_left_out_of_the_view_come_with_their_lines() {
        let mut doc = String::from("# Report\n\n");
        for i in 0..30 {
            doc += &format!("Paragraph {i} talks about weather and rainfall in the northern valley this season.\n\n");
        }
        doc += "The bridge was closed because the steel cables had corroded badly.\n\n";
        doc += "Engineers replaced the corroded steel cables of the bridge in March.\n";
        let shown = "The bridge was closed because the steel cables had corroded badly.";
        let r = matching(&doc, "other", "why were the bridge cables replaced", shown, 60);
        assert!(r.contains("[line 65]\nEngineers replaced the corroded steel cables"), "{r}");
        assert!(!r.contains("The bridge was closed because") && r.contains("left out of the view"), "{r}");
    }

    #[test]
    fn a_log_without_blank_lines_gives_its_best_lines_with_their_numbers() {
        let mut lines = log(20_000);
        lines[14_000] = "2026-12-01T13:53:20Z ERROR payment order=88417 declined by card service".into();
        for sep in ["\n", "\r\n", "\r"] {
            let r = about(&lines.join(sep), "why was the payment declined");
            assert!(r.contains(&format!("14001: {}", lines[14_000])), "{r}");
            assert!(r.contains("lines that best match") && r.contains("of 20000"), "{r}");
        }
    }

    #[test]
    fn lines_of_one_kind_do_not_crowd_out_the_others() {
        let mut lines = log(500);
        lines.extend((0..300).map(|i| format!("WARN cache connection to 10.0.0.{} refused, retry {i}", i % 250)));
        lines.push("ERROR gave up: the cache connection string has no port".into());
        let r = about(&lines.join("\n"), "cache connection refused");
        assert!(r.contains("801: ERROR gave up"), "{r}");
    }

    #[test]
    fn a_stack_trace_stays_with_its_error() {
        let mut lines = log(3000);
        lines[2000] = "ERROR NullPointerException in InvoiceMapper".into();
        lines[2001] = "    at com.shop.InvoiceMapper.map(InvoiceMapper.java:41)".into();
        let r = about(&lines.join("\n"), "NullPointerException invoice");
        assert!(r.contains("2001: ERROR Null") && r.contains("2002:     at com.shop"), "{r}");
    }

    #[test]
    fn a_question_about_a_failure_finds_the_failure_line() {
        let job = |name: &str, i: usize, l: &str| {
            format!("{name}\tUNKNOWN STEP\t2026-12-01T10:{:02}:{:02}.1234567Z {l}", i / 60 % 60, i % 60)
        };
        let mut lines: Vec<String> = Vec::new();
        for name in "abcdefghijklmnopqrstuvwxyz".chars().flat_map(|c| [format!("test ({c})"), format!("lint ({c})")]) {
            lines.extend((0..90).map(|i| job(&name, i, &format!("test parser::failed_{i}_is_reported ... ok"))));
            lines.push(job(&name, 901, "^[[31m^[[1mERROR: ^[[0mBuild did NOT complete successfully"));
        }
        let at = lines.len();
        lines.push(job("test (arm)", 902, "FAILED:"));
        lines.push(job("test (arm)", 902, "  I0104   MAP with read only flag then unmap"));
        lines.push(job("test (arm)", 903, "##[error]Process completed with exit code 1."));
        let text = lines.join("\n");
        for q in ["which test failed", "why does the build not pass"] {
            let r = about(&text, q);
            assert!(r.contains(&format!("{}: test (arm)", at + 1)) && r.contains("I0104   MAP with read"), "{r}");
            assert!(r.contains("Build did NOT complete") && r.contains("##[error]Process"), "{r}");
        }
    }

    #[test]
    fn an_exact_version_or_address_wins_over_its_digits() {
        let rows: Vec<String> = (0..900)
            .map(|i| format!(r#""{}.{}.{}":{{"version":"v","sum":"s{i}"}}"#, i / 100, i / 10 % 10, i % 10))
            .collect();
        let r = about(&format!(r#"{{"versions":{{{}}}}}"#, rows.join(",")), "sum of version 4.6.4");
        assert!(r.contains(r#"{"4.6.4":{"version":"v","sum":"s464"}}"#), "{r}");
        let lines: Vec<String> = (0..3000).map(|i| format!("peer 10.0.{}.{} joined", i / 250, i % 250)).collect();
        assert!(about(&lines.join("\n"), "when did 10.0.7.31 join").contains("1782: peer 10.0.7.31 joined"));
    }

    #[test]
    fn the_value_asked_for_is_shown_next_to_many_like_links() {
        let row = |i: usize| {
            let base = format!("https://api.test/repos/shop/app/issues/{}", 35000 + i);
            let links: Vec<String> = (0..12).map(|k| format!(r#""link{k}_url":"{base}/part{k}""#)).collect();
            let filler: Vec<String> = (0..40).map(|k| format!(r#""x{k}":{k}"#)).collect();
            format!(r#"{{"url":"{base}",{},{},"title":"Title {i}"}}"#, links.join(","), filler.join(","))
        };
        let text = format!("[{}]", (0..90).map(row).collect::<Vec<_>>().join(","));
        let r = about(&text, "title of the one whose url is https://api.test/repos/shop/app/issues/35037");
        let own = &r[r.find("[item 38 of 90 in $").unwrap()..];
        assert!(own.contains("title: \"Title 37\""), "{r}");
    }

    #[test]
    fn a_question_about_a_failure_finds_the_failed_record() {
        let row = |i: usize| {
            let end = if i == 61 { "failure" } else { "success" };
            let title = if i.is_multiple_of(9) { "fix failed login" } else { "add page" };
            let filler: Vec<String> = (0..60).map(|k| format!(r#""x{k}":"https://x.test/{i}/{k}""#)).collect();
            format!(r#"{{"id":{i},"title":"{title}",{},"conclusion":"{end}"}}"#, filler.join(","))
        };
        let text = format!("[{}]", (0..100).map(row).collect::<Vec<_>>().join(","));
        let r = about(&text, "which run failed");
        assert!(r.contains("[item 62 of 100 in $, ") && r.contains("conclusion: \"failure\""), "{r}");
    }

    #[test]
    fn values_outside_a_nested_list_are_found_and_not_counted_as_items() {
        let version = |v: usize| {
            let people = if v == 1 { 12 } else { 2 };
            let people: Vec<String> = (0..people).map(|k| format!(r#"{{"name":"dev{k}"}}"#)).collect();
            format!(r#""0.1.{v}":{{"dist":{{"shasum":"sum{v}","size":{v}}},"maintainers":[{}]}}"#, people.join(","))
        };
        let versions: Vec<String> = (0..9).map(version).collect();
        let text = format!(r#"{{"name":"router","versions":{{{}}}}}"#, versions.join(","));
        let r = about(&text, "dist shasum of version 0.1.4");
        assert!(r.contains("versions.0.1.4.dist.shasum: \"sum4\""), "{r}");
        assert!(r.contains("of 12 items in $.versions.0.1.1.maintainers and the parts outside it"), "{r}");
        assert!(!r.contains("the 13 of 12"), "{r}");
    }

    #[test]
    fn a_table_keeps_its_header_and_a_timestamped_log_has_none() {
        let mut csv = String::from("city,country,population\n");
        for i in 0..4000 {
            csv += &format!("town{i},Norway,{}\n", 1000 + i);
        }
        csv += "bergen,Norway,285601\n";
        let r = about(&csv, "population of bergen");
        assert!(r.starts_with("1: city,country,population\n") && r.contains("4002: bergen,Norway,285601"), "{r}");
        let tabbed: String = log(2000).iter().map(|l| format!("build\tstep\t{l}\n")).collect();
        assert!(!about(&tabbed, "request 1500").starts_with("1: "));
    }

    #[test]
    fn records_carry_the_number_that_item_takes() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let rows: Vec<String> =
            (0..5000).map(|i| format!(r#"{{"id":{i},"owner":"user{}","note":"plain"}}"#, i % 7)).collect();
        let mut rows = rows;
        rows[3210] = r#"{"id":3210,"owner":"zanzibar","note":"special"}"#.into();
        for text in [format!(r#"{{"total":5000,"items":[{}]}}"#, rows.join(",")), rows.join("\n")] {
            let r = about(&text, "what does zanzibar own");
            let h = store.put(&text).unwrap();
            let item = store.item(&h, 3211, &[]).unwrap();
            assert!(r.contains("[item 3211 of 5000 in $") && r.contains(item.lines().nth(1).unwrap()), "{r}\n{item}");
        }
    }

    #[test]
    fn a_large_record_gives_the_values_that_match() {
        let row = |i: usize, state: &str| {
            let filler: Vec<String> = (0..60).map(|k| format!(r#""url_{k}":"https://x.test/{i}/{k}""#)).collect();
            format!(r#"{{"sha":"abc{i}","review":{{"state":"{state}"}},{}}}"#, filler.join(","))
        };
        let rows: Vec<String> = (0..80).map(|i| row(i, if i == 50 { "rejected" } else { "approved" })).collect();
        let r = about(&format!("[{}]", rows.join(",")), "review state of abc50");
        assert!(r.contains("[item 51 of 80 in $, ") && r.contains("review.state: \"rejected\""), "{r}");
        assert!(r.contains("sha: \"abc50\""), "{r}");
    }

    #[test]
    fn values_outside_the_list_and_text_around_the_json_are_found() {
        let rows: Vec<String> = (0..400).map(|i| format!(r#"{{"id":{i},"name":"part {i}"}}"#)).collect();
        let long = "The licence of this catalogue ends in March. ".repeat(40);
        let body = format!(r#"{{"licence":"{long}","parts":[{}]}}"#, rows.join(","));
        let r = about(&body, "when does the licence end");
        assert!(r.contains("[outside $.parts, ") && r.contains("licence: \"The licence of this catalogue"), "{r}");
        let r = about(&format!("warning: the token expires soon\n{body}"), "which token expires");
        assert!(r.contains("[line 1]\nwarning: the token expires soon"), "{r}");
    }

    #[test]
    fn a_web_page_gives_lines_of_the_stored_html_or_none() {
        let mut page = String::from("<!DOCTYPE html>\n<html>\n<head><title>Shop</title></head>\n<body>\n<nav>\n");
        page += "Refunds for damaged goods\n</nav>\n<main>\n";
        for i in 0..200 {
            page +=
                &format!("<h2>Topic {i}</h2>\n<p>\nParagraph {i} explains how service {i} handles the queue.\n</p>\n");
        }
        page += "<p>\nCustomers in <b>Nor</b>way have ninety days to <a href=\"/r\">return</a> a kettle &amp; a lid.\n</p>\n";
        page += "<p>Call the shop desk first.</p>\n<p>Call the shop desk first.</p>\n</main>\n</body>\n</html>\n";
        let r = about(&page, "how long do Norwegian customers have to return a kettle");
        let at = page.lines().position(|l| l.contains("ninety days")).unwrap() + 1;
        assert!(r.contains(&format!("[line {at}]\nCustomers in **Nor**way")), "{at}\n{r}");
        assert!(r.contains("line numbers are those of the stored HTML"), "{r}");
        let r = about(&page, "call the shop desk");
        assert!(r.contains("Call the shop desk first.") && !r.contains("]\nCall the shop desk"), "{r}");
    }

    #[test]
    fn a_diff_of_html_is_not_read_as_a_page() {
        let mut diff = String::from("diff --git a/index.html b/index.html\n--- a/index.html\n+++ b/index.html\n");
        for i in 0..300 {
            diff += &format!("+<html><body><div class=\"c{i}\"><p>entry {i}</p></div></body></html>\n");
        }
        diff += "-<p>old_price_label</p>\n";
        assert!(matching(&diff, "html", "old_price_label", "", ABOUT_TOKENS).contains("304: -<p>old_price_label</p>"));
    }

    #[test]
    fn no_shape_of_text_goes_over_the_limit() {
        let mut x = 9u32;
        let mut next = |n: u32| {
            x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (x >> 16) % n
        };
        let noise: String = (0..60_000).map(|_| char::from(b'!' + next(90) as u8)).collect();
        let han: String = (0..30_000).filter_map(|_| char::from_u32(0x4e00 + next(20_000))).collect();
        let emoji: String = (0..9000).filter_map(|_| char::from_u32(0x1f300 + next(500))).collect();
        for t in [
            noise.clone(),
            han.clone(),
            emoji,
            "word ".repeat(60_000),
            "a.b c;".repeat(40_000),
            format!("[\"{}\"]", han),
            format!("{{\"a\":{{\"b\":\"{}\"}}}}", "x y ".repeat(30_000)),
            format!("[{}]", (0..50_000).map(|i| i.to_string()).collect::<Vec<_>>().join(",")),
            (0..3000).map(|i| format!("{}{i}\n", " ".repeat(i % 200))).collect(),
        ] {
            for focus in ["word 漢", "b", "(.*[", &"long question ".repeat(3000)] {
                about(&t, focus);
            }
        }
        assert_eq!(about(" \n\n", "x"), "[the original holds no text]");
        let line = format!("{} needle in the haystack {}", "x1 ".repeat(20_000), "y2 ".repeat(20_000));
        let r = about(&line, "needle haystack");
        assert!(r.contains("needle in the haystack") && r.contains("[line 1, from byte "), "{r}");
    }

    #[test]
    fn the_same_question_gives_the_same_bytes() {
        let t = log(9000).join("\n");
        assert_eq!(about(&t, "request 4000 served"), about(&t, "request 4000 served"));
    }
}
