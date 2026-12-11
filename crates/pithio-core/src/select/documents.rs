//! A set of documents for one question (retrieved chunks, search results, files): every passage of every document
//! scored against the question on one scale, the best kept until one shared budget is used, shown under each
//! document's source in the documents' own order; text repeated across documents is shown once.

use crate::formats::text;
use crate::formats::tokens::ntok;
use crate::select::prose::{relevance, split_paragraphs, split_sentences, units};
use std::collections::{BTreeSet, HashSet};

/// One document of the set: where it came from (a file name, URL or id) and its text.
pub struct Document {
    pub source: String,
    pub text: String,
}

/// The shortened set: the text to send, and how much of the set it keeps.
pub struct Selection {
    pub text: String,
    pub passages: usize,
    pub kept: usize,
    pub repeated: usize,
    pub left_out: Vec<String>,
}

fn key(passage: &str) -> String {
    passage.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// Keep the passages of `docs` that best match `question`, up to `keep` of the set's tokens. Passages are at most
/// `passage_tokens` tokens (longer paragraphs are split at sentence ends).
pub fn select(docs: &[Document], question: &str, keep: f64, passage_tokens: usize) -> Selection {
    let (mut us, mut is_head, mut owner) = (Vec::new(), Vec::new(), Vec::new());
    let mut seen = HashSet::new();
    let mut sentences_seen = HashSet::new();
    let mut repeated = 0;
    for (d, doc) in docs.iter().enumerate() {
        us.push(format!("# {}", doc.source));
        is_head.push(true);
        owner.push(d);
        let mut paragraphs = Vec::new();
        for p in split_paragraphs(&doc.text) {
            let mut kept = Vec::new();
            for s in split_sentences(&p) {
                let k = key(&s);
                if k.chars().count() >= 30 && !sentences_seen.insert(k) {
                    repeated += 1;
                } else {
                    kept.push(s);
                }
            }
            paragraphs.push(kept.join(" "));
        }
        for u in units(&paragraphs.join("\n\n"), passage_tokens) {
            if seen.insert(key(&u)) {
                us.push(text::strip(&u).to_string());
                is_head.push(false);
                owner.push(d);
            } else {
                repeated += 1;
            }
        }
    }
    let score = relevance(&us, &is_head, question);
    let toks: Vec<usize> = us.iter().zip(&is_head).map(|(u, h)| if *h { 0 } else { ntok(u) }).collect();
    let budget = keep * toks.iter().sum::<usize>() as f64;
    let mut order: Vec<usize> = (0..us.len()).filter(|&i| !is_head[i]).collect();
    order.sort_by(|&a, &b| score[b].partial_cmp(&score[a]).unwrap_or(std::cmp::Ordering::Equal).then(a.cmp(&b)));
    let label: Vec<usize> = docs.iter().map(|d| ntok(&format!("[source: {}]", d.source)) + 1).collect();
    const MARKER: usize = 8;
    let (mut chosen, mut used) = (BTreeSet::new(), 0usize);
    let mut shown = vec![false; docs.len()];
    for i in order {
        let first_of_doc = !shown[owner[i]];
        let joins = chosen.contains(&(i - 1)) || chosen.contains(&(i + 1));
        let cost = toks[i] + if first_of_doc { label[owner[i]] } else { 0 } + if joins { 0 } else { MARKER };
        if (used + cost) as f64 > budget && !chosen.is_empty() {
            continue;
        }
        chosen.insert(i);
        shown[owner[i]] = true;
        used += cost;
    }
    let mut blocks = Vec::new();
    let mut left_out = Vec::new();
    for (d, doc) in docs.iter().enumerate() {
        let mine: Vec<usize> = (0..us.len()).filter(|&i| owner[i] == d && !is_head[i]).collect();
        if !mine.iter().any(|i| chosen.contains(i)) {
            left_out.push(doc.source.clone());
            continue;
        }
        let mut lines = vec![format!("[source: {}]", doc.source)];
        let mut gap = 0;
        for &i in &mine {
            if chosen.contains(&i) {
                if gap > 0 {
                    lines.push(format!("[… {gap} passage{} left out …]", if gap == 1 { "" } else { "s" }));
                    gap = 0;
                }
                lines.push(us[i].clone());
            } else {
                gap += 1;
            }
        }
        if gap > 0 {
            lines.push(format!("[… {gap} passage{} left out …]", if gap == 1 { "" } else { "s" }));
        }
        blocks.push(lines.join("\n"));
    }
    let passages = is_head.iter().filter(|h| !**h).count();
    Selection { text: blocks.join("\n\n"), passages, kept: chosen.len(), repeated, left_out }
}
