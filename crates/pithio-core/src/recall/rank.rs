//! Which passages of a conversation answer a question: words and names they share with it first, then nearness in
//! meaning among the best of those. Of a text that came up several times, the latest is taken.

use super::{place, rows, Conversation, Entry, Who};
use crate::formats::patterns;
use crate::formats::tokens::ntok;
use crate::select::about::{asks_what_failed, identifier, Terms};
use crate::select::embed::{cosine, embed};
use regex::Regex;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;
use std::sync::OnceLock;

const PASSAGE_BYTES: usize = 1200;
const CANDIDATES: usize = 300;
const LABEL_SHARE: f64 = 0.5;
const NAMED: f64 = 2.0;
const ABOUT: f64 = 2.0;
const RESULT: f64 = 2.0;
const STATED: f64 = 2.0;
const FAILED: f64 = 1.0;
const SHORT: f64 = 200.0;
const SAME: f64 = 0.7;
const TRIES: usize = 60;

pub(super) struct Passage<'a> {
    pub(super) entry: &'a Entry,
    pub(super) place: String,
    pub(super) text: &'a str,
}

pub(super) struct Best<'a> {
    pub(super) passages: Vec<Passage<'a>>,
    pub(super) absent: Vec<String>,
}

struct Piece<'a> {
    entry: &'a Entry,
    first: usize,
    last: usize,
    bytes: Range<usize>,
}

impl<'a> Piece<'a> {
    fn text(&self) -> &'a str {
        &self.entry.text[self.bytes.clone()]
    }
}

fn pieces<'a>(e: &'a Entry, out: &mut Vec<Piece<'a>>) {
    let (rows, _) = rows(&e.text);
    let mut from = 0;
    while from < rows.len() {
        let mut to = from;
        while to + 1 < rows.len() && rows[to + 1].end - rows[from].start <= PASSAGE_BYTES {
            let size = rows[to].end - rows[from].start;
            if size > PASSAGE_BYTES / 2 && e.text[rows[to + 1].clone()].trim().is_empty() {
                break;
            }
            to += 1;
        }
        let bytes = rows[from].start..rows[to].end;
        if !e.text[bytes.clone()].trim().is_empty() {
            out.push(Piece { entry: e, first: from, last: to, bytes });
        }
        from = to + 1;
    }
}

fn context(e: &Entry, text: &str) -> String {
    match e.who {
        Who::User => format!("{}\n{text}", e.about),
        _ => format!("{}\n{text}", e.label),
    }
}

fn standardised(x: &[f64]) -> Vec<f64> {
    let n = x.len().max(1) as f64;
    let mean = x.iter().sum::<f64>() / n;
    let dev = (x.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / n).sqrt();
    x.iter().map(|v| if dev > 0.0 { (v - mean) / dev } else { 0.0 }).collect()
}

fn lines(text: &str) -> HashSet<&str> {
    text.lines().map(numberless).filter(|l| l.len() > 3).collect()
}

fn numberless(line: &str) -> &str {
    let rest = line.trim_start().trim_start_matches(|c: char| c.is_ascii_digit());
    match rest.strip_prefix(['\t', ':', '→']) {
        Some(body) => body.trim(),
        None => line.trim(),
    }
}

fn same(a: &HashSet<&str>, b: &HashSet<&str>) -> bool {
    let small = a.len().min(b.len());
    small > 0 && a.intersection(b).count() as f64 >= SAME * small as f64 && a.len().max(b.len()) <= 2 * small
}

fn substance(text: &str) -> f64 {
    (text.trim().len() as f64 / SHORT).min(1.0)
}

#[derive(Clone, Copy, PartialEq)]
enum Asks {
    WhatTheUserSaid,
    WhatWasDecided,
    Other,
}

fn asks(question: &str) -> Asks {
    static USER: OnceLock<Regex> = OnceLock::new();
    static DECIDED: OnceLock<Regex> = OnceLock::new();
    let user = USER.get_or_init(|| {
        let said = r"(?:say|said|ask|want|tell|told|decide|approve|request|prefer|complain|mention|answer|reply|agree|instruct|mean)";
        Regex::new(&format!(
            r"(?i)\b(?:the\s+)?(?:user|owner)(?:'s\b|\s+(?:\w+\s+)?{said})|\b(?:did|does|has|had)\s+(?:the\s+)?(?:user|owner)\b"
        ))
        .unwrap()
    });
    let decided = DECIDED.get_or_init(|| {
        Regex::new(
            r"(?i)\b(?:decid(?:e|ed|ing)|decisions?|agreed|approv(?:ed|al)|promised|instructions?|constraints?)\b",
        )
        .unwrap()
    });
    if user.is_match(question) {
        Asks::WhatTheUserSaid
    } else if decided.is_match(question) {
        Asks::WhatWasDecided
    } else {
        Asks::Other
    }
}

const FILLER: &[&str] = &[
    "a", "about", "again", "all", "also", "an", "and", "any", "are", "as", "at", "be", "been", "but", "by", "can",
    "check", "could", "did", "do", "does", "earlier", "exact", "exactly", "find", "first", "for", "from", "get", "had",
    "has", "have", "how", "i", "if", "in", "into", "is", "it", "its", "let", "look", "me", "my", "need", "no", "not",
    "now", "of", "on", "or", "our", "said", "say", "see", "should", "show", "so", "tell", "than", "that", "the",
    "their", "them", "then", "there", "these", "they", "this", "those", "to", "us", "user", "was", "we", "were",
    "what", "when", "where", "which", "who", "why", "will", "with", "would", "you", "your",
];

fn telling(question: &str) -> String {
    let words = question.split(|c: char| !c.is_alphanumeric() && c != '_').filter(|w| !w.is_empty());
    let kept: Vec<&str> = words.filter(|w| !FILLER.contains(&w.to_lowercase().as_str())).collect();
    if kept.is_empty() {
        question.to_string()
    } else {
        kept.join(" ")
    }
}

struct Name {
    word: String,
    find: Regex,
}

fn names(question: &str) -> Vec<Name> {
    static QUOTED: OnceLock<Regex> = OnceLock::new();
    static FILE: OnceLock<Regex> = OnceLock::new();
    let quoted = QUOTED.get_or_init(|| Regex::new(r#"`([^`\n]{2,120})`|"([^"\n]{2,120})"|“([^”\n]{2,120})”"#).unwrap());
    let file = FILE.get_or_init(|| Regex::new(r"^\.?[\w-]+(?:\.[\w-]+)*\.[A-Za-z][A-Za-z0-9]{0,9}$").unwrap());
    let mut words: Vec<String> = quoted
        .captures_iter(question)
        .filter_map(|c| (1..=3).find_map(|i| c.get(i)))
        .map(|m| m.as_str().trim().trim_end_matches("()").to_string())
        .collect();
    let edge = |c: char| !c.is_alphanumeric() && c != '_' && c != '/';
    words.extend(
        question
            .split_whitespace()
            .map(|w| w.trim_matches(edge))
            .filter(|w| identifier(w) || file.is_match(w))
            .map(String::from),
    );
    let mut seen = HashSet::new();
    words.retain(|w| w.chars().any(char::is_alphanumeric) && seen.insert(w.to_lowercase()));
    let side = r"[^\p{L}\p{N}_]";
    let find = |w: &str| Regex::new(&format!(r"(?i)(?:^|{side}){}(?:$|{side})", regex::escape(w))).ok();
    words.into_iter().filter_map(|word| find(&word).map(|find| Name { word, find })).collect()
}

pub(super) fn best<'a>(talk: &'a Conversation, question: &str, all: bool, budget: usize) -> Best<'a> {
    let mut parts = Vec::new();
    talk.scope(all).for_each(|e| pieces(e, &mut parts));
    let terms = Terms::new(&telling(question));
    let names = names(question);
    let mut labels: HashMap<&str, BTreeMap<usize, f64>> = HashMap::new();
    let found: Vec<BTreeMap<usize, f64>> = parts
        .iter()
        .map(|p| {
            let mut f = terms.found(p.text());
            let label = labels.entry(&p.entry.about).or_insert_with(|| terms.found(&p.entry.about));
            for (w, share) in label.iter() {
                f.entry(*w).or_insert(share * LABEL_SHARE);
            }
            f
        })
        .collect();
    let mut score = terms.scores(&found);
    let mut absent = Vec::new();
    let mut named = vec![0.0; parts.len()];
    let mut about = vec![0.0; parts.len()];
    for name in &names {
        let holds: Vec<usize> = (0..parts.len())
            .filter(|&i| {
                !found[i].is_empty()
                    && (name.find.is_match(parts[i].text()) || name.find.is_match(&parts[i].entry.about))
            })
            .collect();
        let rare = 1.0 - holds.len() as f64 / parts.len().max(1) as f64;
        holds.iter().for_each(|&i| named[i] += rare);
        holds.iter().filter(|&&i| name.find.is_match(&parts[i].entry.about)).for_each(|&i| about[i] += rare);
        if holds.is_empty() {
            absent.push(name.word.clone());
        }
    }
    score.iter_mut().zip(&named).for_each(|(s, n)| *s += 100.0 * n);
    let mut order: Vec<usize> = (0..parts.len()).filter(|&i| score[i] > 0.0).collect();
    order.sort_by(|&a, &b| score[b].total_cmp(&score[a]).then(b.cmp(&a)));
    order.truncate(CANDIDATES);
    let words: Vec<f64> = order.iter().map(|&i| score[i] - 100.0 * named[i]).collect();
    let q = embed(question);
    let near: Vec<f64> =
        order.iter().map(|&i| cosine(&q, &embed(&context(parts[i].entry, parts[i].text()))) as f64).collect();
    let failure = asks_what_failed(question);
    let wanted = asks(question);
    let (words, near) = (standardised(&words), standardised(&near));
    let mut ranked: Vec<(f64, usize)> = order
        .iter()
        .enumerate()
        .map(|(k, &i)| {
            let p = &parts[i];
            let failed =
                failure && p.entry.who == Who::Result && p.text().lines().any(|l| patterns::decisive().is_match(l));
            let (result, stated) = match (p.entry.who, wanted) {
                (Who::Result, Asks::Other) => (RESULT, 0.0),
                (Who::User, Asks::WhatTheUserSaid) => (0.0, 2.0 * STATED),
                (Who::User | Who::Agent, Asks::WhatWasDecided) => (0.0, STATED),
                _ => (0.0, 0.0),
            };
            let near = (words[k] + near[k]) / 2.0;
            (
                near + NAMED * named[i]
                    + (ABOUT * about[i] + result) * substance(p.text())
                    + stated
                    + if failed { FAILED } else { 0.0 },
                i,
            )
        })
        .collect();
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0).then(b.1.cmp(&a.1)));
    let held: HashMap<usize, HashSet<&str>> = ranked.iter().map(|&(_, i)| (i, lines(parts[i].text()))).collect();
    let mut chosen: Vec<usize> = Vec::new();
    let mut taken: HashSet<usize> = HashSet::new();
    let (mut used, mut misses) = (0, 0);
    for &(_, i) in &ranked {
        if misses >= TRIES || used >= budget {
            break;
        }
        if taken.contains(&i) {
            continue;
        }
        let copies: Vec<usize> = ranked.iter().map(|r| r.1).filter(|j| *j == i || same(&held[&i], &held[j])).collect();
        let latest = copies.iter().copied().max().unwrap_or(i);
        taken.extend(copies);
        let extra = if parts[latest].entry.who == Who::User { ntok(&parts[latest].entry.about) } else { 0 };
        let cost = ntok(parts[latest].text()) + extra + 30;
        if used + cost > budget && !chosen.is_empty() {
            misses += 1;
            continue;
        }
        used += cost;
        chosen.push(latest);
    }
    chosen.sort_unstable();
    chosen.dedup();
    let mut passages: Vec<Passage> = Vec::new();
    let mut k = 0;
    while k < chosen.len() {
        let mut end = k;
        while end + 1 < chosen.len()
            && chosen[end + 1] == chosen[end] + 1
            && parts[chosen[end]].entry.number == parts[chosen[end + 1]].entry.number
        {
            end += 1;
        }
        let (a, b) = (&parts[chosen[k]], &parts[chosen[end]]);
        let (all, cut) = rows(&a.entry.text);
        let whole = a.first == 0 && b.last + 1 == all.len();
        passages.push(Passage {
            entry: a.entry,
            place: if whole { String::new() } else { place(a.first + 1, b.last + 1, all.len(), cut) },
            text: &a.entry.text[a.bytes.start..b.bytes.end],
        });
        k = end + 1;
    }
    Best { passages, absent }
}
