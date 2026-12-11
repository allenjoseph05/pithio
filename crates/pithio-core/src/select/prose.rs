//! Long documents: focus-aware selection (paragraphs scored with BM25 against the focus text, the best kept in their
//! original order), an outline when there is no focus (headings, each paragraph's first sentence, and the lines that
//! hold the rest), and repeated paragraphs shown once.

use crate::formats::text;
use crate::formats::tokens::ntok;
use crate::select::bm25::{words, Bm25};
use regex::Regex;
use std::collections::BTreeSet;
use std::sync::OnceLock;

fn heading() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"\A(#{1,6} |[A-Z][^.!?]{0,80}\n[=\-~^]{3,}\z)").unwrap())
}

pub(crate) fn split_sentences(p: &str) -> Vec<String> {
    let cs: Vec<char> = p.chars().collect();
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut i = 0;
    while i < cs.len() {
        if i > 0 && matches!(cs[i - 1], '.' | '!' | '?') && text::is_space(cs[i]) {
            let mut j = i;
            while j < cs.len() && text::is_space(cs[j]) {
                j += 1;
            }
            if j < cs.len()
                && (cs[j].is_ascii_uppercase() || cs[j].is_ascii_digit() || matches!(cs[j], '"' | '\'' | '(' | '['))
            {
                out.push(std::mem::take(&mut cur));
                i = j;
                continue;
            }
        }
        cur.push(cs[i]);
        i += 1;
    }
    out.push(cur);
    out
}

pub(crate) fn split_paragraphs(text: &str) -> Vec<String> {
    let cs: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut i = 0;
    while i < cs.len() {
        if cs[i] == '\n' {
            let mut j = i + 1;
            let mut last_nl = None;
            while j < cs.len() && text::is_space(cs[j]) {
                if cs[j] == '\n' {
                    last_nl = Some(j);
                }
                j += 1;
            }
            if let Some(k) = last_nl {
                out.push(std::mem::take(&mut cur));
                i = k + 1;
                continue;
            }
        }
        cur.push(cs[i]);
        i += 1;
    }
    out.push(cur);
    out
}

pub fn units(text: &str, max_unit_tokens: usize) -> Vec<String> {
    let mut out = Vec::new();
    for p in split_paragraphs(text).into_iter().filter(|p| !text::strip(p).is_empty()) {
        if ntok(&p) <= max_unit_tokens {
            out.push(p);
            continue;
        }
        let mut cur = String::new();
        for s in split_sentences(&p) {
            if !cur.is_empty() && ntok(&format!("{cur} {s}")) > max_unit_tokens {
                out.push(std::mem::replace(&mut cur, s));
            } else {
                cur = text::strip(&format!("{cur} {s}")).to_string();
            }
        }
        if !cur.is_empty() {
            out.push(cur);
        }
    }
    out
}

fn reference_page(text: &str) -> bool {
    static MAN: OnceLock<Regex> = OnceLock::new();
    let man = MAN.get_or_init(|| Regex::new(r"^\S+\(\d\w*\)\s{2,}.*\S+\(\d\w*\)$").unwrap());
    let first = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    man.is_match(first)
        || text
            .lines()
            .take(40)
            .map(str::trim)
            .any(|l| l == "SYNOPSIS" || l == "USAGE" || l.starts_with("Usage:") || l.starts_with("usage:"))
}

fn heading_text(u: &str) -> String {
    let first = text::strip(u).lines().next().unwrap_or("");
    first.trim_start_matches('#').trim().to_string()
}

fn standardised(x: &[f64]) -> Vec<f64> {
    let n = x.len().max(1) as f64;
    let mean = x.iter().sum::<f64>() / n;
    let sd = (x.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / n).sqrt();
    x.iter().map(|v| (v - mean) / (sd + 1e-9)).collect()
}

pub fn relevance(us: &[String], is_head: &[bool], focus: &str) -> Vec<f64> {
    let mut section = String::new();
    let mut cand = Vec::new();
    let mut labelled = Vec::new();
    for (i, u) in us.iter().enumerate() {
        if is_head[i] {
            section = heading_text(u);
            continue;
        }
        cand.push(i);
        labelled.push((format!("{section} {u}"), format!("{section}\n{u}")));
    }
    let mut out = vec![f64::NEG_INFINITY; us.len()];
    if cand.is_empty() {
        return out;
    }
    let docs: Vec<Vec<String>> = labelled
        .iter()
        .map(|(t, _)| {
            let w = words(t);
            if w.is_empty() {
                vec!["<e>".into()]
            } else {
                w
            }
        })
        .collect();
    let bm = Bm25::new(&docs).scores(&words(focus));
    let near: Vec<f64> = (0..cand.len())
        .map(|j| {
            let before = if j > 0 { bm[j - 1] } else { 0.0 };
            let after = if j + 1 < cand.len() { bm[j + 1] } else { 0.0 };
            bm[j] + 0.3 * before.max(after)
        })
        .collect();
    let q = crate::select::embed::embed(focus);
    let cos: Vec<f64> = labelled
        .iter()
        .map(|(_, t)| crate::select::embed::cosine(&q, &crate::select::embed::embed(t)) as f64)
        .collect();
    let (zc, zb) = (standardised(&cos), standardised(&near));
    let mixed: Vec<f64> = zc.iter().zip(&zb).map(|(c, b)| 0.7 * c + 0.3 * b).collect();
    for (j, s) in standardised(&mixed).into_iter().enumerate() {
        out[cand[j]] = s;
    }
    out
}

struct Scored {
    key: (u64, String),
    us: Vec<String>,
    toks: Vec<usize>,
    is_head: Vec<bool>,
    sc: Vec<f64>,
}

fn scored(text: &str, focus: &str) -> std::rc::Rc<Scored> {
    use std::hash::{Hash, Hasher};
    thread_local!(static LAST: std::cell::RefCell<Option<std::rc::Rc<Scored>>> = const { std::cell::RefCell::new(None) });
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut h);
    let key = (h.finish(), focus.to_string());
    if let Some(hit) = LAST.with(|l| l.borrow().as_ref().filter(|s| s.key == key).cloned()) {
        return hit;
    }
    let us = units(text, 400);
    let toks: Vec<usize> = us.iter().map(|u| ntok(u)).collect();
    let is_head: Vec<bool> = us.iter().map(|u| heading().is_match(text::strip(u))).collect();
    let sc = if us.len() < 4 { Vec::new() } else { relevance(&us, &is_head, focus) };
    let s = std::rc::Rc::new(Scored { key, us, toks, is_head, sc });
    LAST.with(|l| *l.borrow_mut() = Some(s.clone()));
    s
}

pub fn select(text: &str, focus: &str, keep: f64) -> (String, usize, usize) {
    let cached = scored(text, focus);
    let (us, toks, is_head, sc) = (&cached.us, &cached.toks, &cached.is_head, &cached.sc);
    if us.len() < 4 {
        return (text.to_string(), us.len(), us.len());
    }
    let budget = keep * toks.iter().sum::<usize>() as f64;
    let head_tokens: usize = (0..us.len()).filter(|&i| is_head[i]).map(|i| toks[i]).sum();
    let all_heads = head_tokens as f64 <= 0.5 * budget;
    let mut chosen: BTreeSet<usize> = (0..us.len()).filter(|&i| all_heads && is_head[i]).collect();
    let mut used: usize = chosen.iter().map(|i| toks[*i]).sum();
    if reference_page(text) {
        for (i, &t) in toks.iter().enumerate() {
            if chosen.contains(&i) {
                continue;
            }
            if (used + t) as f64 > 0.3 * budget {
                break;
            }
            chosen.insert(i);
            used += t;
        }
    }
    let mut order: Vec<usize> = (0..us.len()).filter(|&i| !is_head[i]).collect();
    order.sort_by(|&a, &b| (-sc[a]).partial_cmp(&-sc[b]).unwrap_or(std::cmp::Ordering::Equal).then(a.cmp(&b)));
    for i in order {
        if chosen.contains(&i) {
            continue;
        }
        let head = if all_heads { None } else { (0..i).rev().find(|&h| is_head[h]).filter(|h| !chosen.contains(h)) };
        let cost = toks[i] + head.map_or(0, |h| toks[h]);
        if (used + cost) as f64 > budget && !chosen.is_empty() {
            continue;
        }
        chosen.insert(i);
        chosen.extend(head);
        used += cost;
    }
    let mut out = Vec::new();
    let mut gap = 0usize;
    let gap_line = |g: usize| format!("[… {g} paragraph{} omitted …]", if g > 1 { "s" } else { "" });
    for (i, u) in us.iter().enumerate() {
        if chosen.contains(&i) {
            if gap > 0 {
                out.push(gap_line(gap));
                gap = 0;
            }
            out.push(u.clone());
        } else {
            gap += 1;
        }
    }
    if gap > 0 {
        out.push(gap_line(gap));
    }
    (out.join("\n\n"), us.len(), chosen.len())
}

pub fn matching(text: &str, focus: &str, shown: &str, budget: usize) -> String {
    let text = text.replace("\r\n", "\n");
    let us = units(&text, 400);
    let is_head: Vec<bool> = us.iter().map(|u| heading().is_match(text::strip(u))).collect();
    let mut cursor = 0usize;
    let line_of: Vec<Option<usize>> = us
        .iter()
        .map(|u| {
            let first = text::strip(u).lines().next().unwrap_or("").trim();
            let key: String = first.chars().take(60).collect();
            let at = text[cursor..].find(&key).map(|p| p + cursor)?;
            cursor = at + key.len();
            Some(text[..at].matches('\n').count() + 1)
        })
        .collect();
    let seen = |u: &str| !shown.is_empty() && shown.contains(text::strip(u));
    let sc = relevance(&us, &is_head, focus);
    let mut order: Vec<usize> = (0..us.len()).filter(|&i| !is_head[i] && !seen(&us[i])).collect();
    let left_out = order.len();
    order.sort_by(|&a, &b| (-sc[a]).partial_cmp(&-sc[b]).unwrap_or(std::cmp::Ordering::Equal).then(a.cmp(&b)));
    let mut chosen = BTreeSet::new();
    let mut used = 0usize;
    for i in order {
        let t = ntok(&us[i]);
        if used + t > budget && !chosen.is_empty() {
            continue;
        }
        chosen.insert(i);
        used += t;
    }
    if chosen.is_empty() {
        return format!(
            "[every paragraph of the original is already in the view; nothing left out matches \"{focus}\"]"
        );
    }
    let parts: Vec<String> = chosen
        .iter()
        .map(|&i| match line_of[i] {
            Some(l) => format!("[line {l}]\n{}", us[i]),
            None => us[i].clone(),
        })
        .collect();
    let scope = if shown.is_empty() { "paragraphs" } else { "paragraphs left out of the view" };
    format!(
        "{}\n\n[pithio: the {} of {left_out} {scope} that best match \"{focus}\", in document order; other words with \
--about find others, --start LINE reads around a line]",
        parts.join("\n\n"),
        chosen.len()
    )
}

pub(crate) struct Block<'a> {
    pub(crate) lines: Vec<&'a str>,
    pub(crate) first: usize,
}

impl Block<'_> {
    pub(crate) fn last(&self) -> usize {
        self.first + self.lines.len() - 1
    }
}

pub(crate) fn blocks(text: &str) -> Vec<Block<'_>> {
    let mut out: Vec<Block> = Vec::new();
    let mut cur: Option<Block> = None;
    let mut fence = false;
    for (i, l) in text.split('\n').enumerate() {
        let t = l.trim_start();
        let underline = !fence
            && cur.as_ref().and_then(|b| b.lines.last()).is_some_and(|p| {
                !p.trim().is_empty()
                    && t.trim_end().chars().all(|c| c == '~')
                    && t.trim_end().len() >= p.trim().chars().count()
            });
        let opens = (t.starts_with("```") || t.starts_with("~~~")) && !underline;
        if fence || opens {
            let b = cur.get_or_insert(Block { lines: Vec::new(), first: i + 1 });
            b.lines.push(l);
            if opens {
                fence = !fence;
            }
            continue;
        }
        if text::strip(l).is_empty() {
            if let Some(b) = cur.take() {
                out.push(b);
            }
        } else {
            cur.get_or_insert(Block { lines: Vec::new(), first: i + 1 }).lines.push(l);
        }
    }
    out.extend(cur);
    out
}

pub(crate) fn is_heading(b: &Block) -> bool {
    static R: OnceLock<Regex> = OnceLock::new();
    let r = R.get_or_init(|| Regex::new(r"^(#{1,6} \S|=+ .* =+$)").unwrap());
    let setext = b.lines.len() == 2
        && !b.lines[1].is_empty()
        && b.lines[1].trim().chars().all(|c| matches!(c, '=' | '-' | '~' | '^'))
        && b.lines[1].trim().len() >= 3;
    (b.lines.len() == 1 && r.is_match(b.lines[0].trim())) || setext
}

fn cut(s: &str, max: usize) -> String {
    if text::len(s) <= max {
        return s.to_string();
    }
    let head: String = s.chars().take(max).collect();
    match head.rfind(' ') {
        Some(p) if p > max / 2 => format!("{}…", &head[..p]),
        _ => format!("{head}…"),
    }
}

fn outline_block(b: &Block, max_lead: usize) -> String {
    let lines = |a: usize, z: usize| if a == z { format!("line {a}") } else { format!("lines {a}-{z}") };
    if is_heading(b) {
        return b.lines.join("\n");
    }
    let first = b.lines[0].trim_start();
    let indented = b.lines.iter().all(|l| l.starts_with("   ") || l.starts_with('\t'));
    if first.starts_with("```") || first.starts_with("~~~") || indented {
        return format!("{}\n[… code block, {}]", b.lines[0], lines(b.first, b.last()));
    }
    if b.first == 1 && first.trim_end() == "---" && b.lines.len() <= 12 {
        return b.lines.join("\n");
    }
    if first.starts_with('|') {
        let shown = b.lines.len().min(2);
        let rest = if b.lines.len() > shown {
            format!("\n[… {} table rows, {}]", b.lines.len() - shown, lines(b.first + shown, b.last()))
        } else {
            String::new()
        };
        return format!("{}{rest}", b.lines[..shown].join("\n"));
    }
    static ITEM: OnceLock<Regex> = OnceLock::new();
    let item = ITEM.get_or_init(|| Regex::new(r"^\s*([-*+•]|\d{1,3}[.)])\s").unwrap());
    let items: Vec<usize> = b.lines.iter().enumerate().filter(|(_, l)| item.is_match(l)).map(|(i, _)| i).collect();
    if items.len() >= 2 && items[0] == 0 {
        let shown: Vec<String> = items.iter().take(3).map(|&i| cut(b.lines[i], 160)).collect();
        let rest = if items.len() > 3 {
            format!("\n[… {} more items, {}]", items.len() - 3, lines(b.first + items[3], b.last()))
        } else if b.lines.len() > shown.len() {
            format!(" [… {}]", lines(b.first, b.last()))
        } else {
            String::new()
        };
        return format!("{}{rest}", shown.join("\n"));
    }
    let para = b.lines.iter().map(|l| text::strip(l)).collect::<Vec<_>>().join(" ");
    let sentences = split_sentences(&para);
    let lead = cut(text::strip(&sentences[0]), max_lead);
    if sentences.len() == 1 && lead == para {
        return para;
    }
    format!("{lead} [… {}]", lines(b.first, b.last()))
}

/// The contract's level 3 for a long document without a focus: every heading, and every paragraph by its first
/// sentence with the lines that hold the rest; if that is still over `budget` tokens, every heading with the lines of
/// its section. None when the document has fewer than 4 blocks.
pub fn outline(text: &str, budget: usize) -> Option<(String, usize, &'static str)> {
    let bs = blocks(text);
    if bs.len() < 4 {
        return None;
    }
    for (max_lead, how) in [
        (300, "every heading, and every paragraph by its first sentence"),
        (140, "every heading, and every paragraph by the start of its first sentence"),
        (70, "every heading, and every paragraph by its first words"),
    ] {
        let body = bs.iter().map(|b| outline_block(b, max_lead)).collect::<Vec<_>>().join("\n\n");
        if ntok(&body) <= budget {
            return Some((add_passages(body, &bs, budget), bs.len(), how));
        }
    }
    let mut out: Vec<String> = Vec::new();
    let mut used = 0usize;
    let mut i = 0;
    while i < bs.len() {
        let start = i;
        let head = if is_heading(&bs[i]) {
            i += 1;
            Some(bs[start].lines.join("\n"))
        } else {
            None
        };
        let body_start = i;
        while i < bs.len() && !is_heading(&bs[i]) {
            i += 1;
        }
        let mut s = head.unwrap_or_default();
        if body_start < i {
            let a = bs[body_start].first;
            let z = bs[i - 1].last();
            let lead = outline_block(&bs[body_start], 200);
            let lead = lead.split(" [… ").next().unwrap_or("").split("\n[… ").next().unwrap_or("").to_string();
            let sep = if s.is_empty() { "" } else { "\n" };
            let n = i - body_start;
            s = format!("{s}{sep}{lead} [… {n} block{}, lines {a}-{z}]", if n > 1 { "s" } else { "" });
        }
        let t = ntok(&s);
        if used + t > budget && !out.is_empty() {
            let a = bs[start].first;
            let z = bs.last().map(Block::last).unwrap_or(a);
            out.push(format!("[… the rest of the document, lines {a}-{z}, is NOT outlined here: fetch it]"));
            break;
        }
        used += t;
        out.push(s);
    }
    Some((
        add_passages(out.join("\n\n"), &bs, budget),
        bs.len(),
        "every heading with the lines of its section and its opening sentence",
    ))
}

fn add_passages(outline: String, blocks: &[Block], budget: usize) -> String {
    const HEADER: &str = "\n\n[Additional complete passages in source order]\n";
    let budget = budget.min(5700);
    let mut room = budget.saturating_sub(ntok(&outline) + ntok(HEADER) + 5);
    let mut chars = 23_500usize.saturating_sub(outline.chars().count() + HEADER.len());
    if room == 0 || chars == 0 {
        return outline;
    }
    let candidates: Vec<_> =
        blocks.iter().map(|b| b.lines.join("\n")).filter(|s| !outline.contains(s.as_str())).collect();
    let count = candidates.len();
    let mut selected = BTreeSet::new();
    for offset in 0..count.div_ceil(8) {
        for span in 0..8 {
            let i = span * count / 8 + offset;
            if i >= (span + 1) * count / 8 {
                continue;
            }
            let passage = &candidates[i];
            let length = passage.chars().count() + 2;
            if length > chars {
                continue;
            }
            let size = ntok(passage) + 2;
            if size <= room {
                selected.insert(i);
                room -= size;
                chars -= length;
            }
        }
    }
    if selected.is_empty() {
        return outline;
    }
    let passages = selected.into_iter().map(|i| candidates[i].as_str()).collect::<Vec<_>>().join("\n\n");
    let expanded = format!("{outline}{HEADER}{passages}");
    if ntok(&expanded) <= budget {
        expanded
    } else {
        outline
    }
}

#[cfg(test)]
#[test]
fn a_document_of_many_headings_keeps_only_the_headings_of_kept_paragraphs() {
    let mut doc = String::new();
    for k in 0..300 {
        doc += &format!(
            "## Part {k}

The crew logged ordinary weather and routine checks on day {k} of the voyage.

"
        );
    }
    doc += "## Part 300

The engine valve was replaced after it leaked oil near the stern.

";
    let (out, _, _) = select(&doc, "engine valve oil leak", 0.02);
    assert!(out.contains("## Part 300") && out.contains("valve was replaced"), "{out}");
    assert!(out.matches("## Part").count() < 30, "{}", out.matches("## Part").count());
}

#[cfg(test)]
#[test]
fn matching_returns_left_out_paragraphs_about_the_request_with_their_lines() {
    let mut doc = String::from(
        "# Report

",
    );
    for i in 0..30 {
        doc += &format!(
            "Paragraph {i} talks about weather and rainfall in the northern valley this season.

"
        );
    }
    doc += "The bridge was closed because the steel cables had corroded badly.

";
    doc += "Engineers replaced the corroded steel cables of the bridge in March.
";
    let shown = "The bridge was closed because the steel cables had corroded badly.";
    let r = matching(&doc, "why were the bridge cables replaced", shown, 60);
    assert!(r.contains("Engineers replaced the corroded steel cables"), "{r}");
    assert!(!r.contains("The bridge was closed because"), "{r}");
    assert!(r.contains("[line 65]"), "{r}");
    assert!(r.contains("left out of the view"), "{r}");
}

#[cfg(test)]
#[test]
fn complete_passages_keep_source_order_and_the_outline() {
    let source = (0..32)
        .map(|i| format!("Passage {i} contains extra details for its section."))
        .collect::<Vec<_>>()
        .join("\n\n");
    let outline = "Existing outline and recovery references";
    let view = add_passages(outline.into(), &blocks(&source), 200);
    let (preserved, appendix) = view.split_once("\n\n[Additional complete passages in source order]\n").unwrap();
    assert_eq!(preserved, outline);
    let positions =
        appendix.split("\n\n").map(|p| source.split("\n\n").position(|s| s == p).unwrap()).collect::<Vec<_>>();
    assert!(positions.windows(2).all(|pair| pair[0] < pair[1]));
    assert!(positions.last().unwrap() >= &28);
    assert!(ntok(&view) <= 200);
}

/// The contract's level 2 for prose: a paragraph that repeats one shown earlier, exactly, is replaced by a pointer to
/// it (scraped pages repeat disclaimers and navigation). None when nothing repeats.
pub fn fold_repeated_paragraphs(text: &str) -> Option<(String, usize)> {
    let bs = blocks(text);
    let mut seen: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut folded = 0;
    let mut out: Vec<String> = Vec::new();
    for b in &bs {
        let t = b.lines.join("\n");
        if text::len(&t) >= 80 && !is_heading(b) {
            if let Some(first) = seen.get(&t) {
                out.push(format!("[same paragraph as line {first} above]"));
                folded += 1;
                continue;
            }
            seen.insert(t.clone(), b.first);
        }
        out.push(t);
    }
    if folded == 0 {
        None
    } else {
        Some((out.join("\n\n"), folded))
    }
}

#[cfg(test)]
mod tests {
    use super::reference_page;

    #[test]
    fn manual_pages_and_usage_texts_are_reference_pages() {
        assert!(reference_page(
            "JEST.JS(1)                        User Commands                       JEST.JS(1)\n\njest.js - tests"
        ));
        assert!(reference_page("LS(1)    User Commands    LS(1)\n\nNAME\n       ls - list directory contents"));
        assert!(reference_page("tool 1.2\n\nUsage: tool [OPTIONS] FILE\n\nOptions:\n  -v  verbose"));
        assert!(reference_page("NAME\n    curl\nSYNOPSIS\n    curl [options] URL"));
        assert!(!reference_page("# Service guide\n\nThis guide explains how to install the service (see section 2)."));
        assert!(!reference_page("Results (2) were better than results (1) in every case (3) we tried."));
    }
}
