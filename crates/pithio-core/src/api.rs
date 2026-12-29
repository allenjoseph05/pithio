//! The library API for AI applications (documents, RAG chunks, tool outputs): `compress` one text, or a batch, with
//! an optional question and a target, and get the shortened text, the token counts, the achieved ratio and a
//! handle to fetch what was removed. Python and Node bindings wrap exactly this.

use crate::pipeline::{self, Settings};
use crate::store::Store;
use regex::Regex;
use std::path::PathBuf;
use std::sync::OnceLock;

/// How to read the input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Auto,
    Text,
}

#[derive(Clone, Debug)]
pub struct Options {
    pub mode: Mode,
    /// What the text is needed for (the user's question, the tool call). Required for question-aware selection.
    pub query: Option<String>,
    /// Share of the text to keep where the method is question-aware (0 < keep <= 1; 0.5 is about 2x, 0.25 about 4x).
    /// It is an upper limit: a long text is also held to `Settings::full_view_tokens` (6,000 tokens unless changed).
    pub keep: f64,
    /// Texts shorter than this many tokens are returned unchanged.
    pub min_tokens: usize,
    /// Keep the original so removed parts can be fetched (`more`); off = nothing is stored, no handle.
    pub store: bool,
    /// Where originals are kept (default: the pithio home folder, `~/.pithio`).
    pub store_dir: Option<PathBuf>,
}

impl Default for Options {
    fn default() -> Self {
        Options { mode: Mode::Auto, query: None, keep: 0.5, min_tokens: 300, store: true, store_dir: None }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Compressed {
    pub text: String,
    pub tokens_in: usize,
    pub tokens_out: usize,
    /// tokens_in / tokens_out (1.0 when unchanged).
    pub ratio: f64,
    /// What was done, e.g. `prose-selected(bm25)`, `shaped+capped`, `passthrough(short)`.
    pub method: String,
    /// The stored original's handle, when something was removed and storing is on.
    pub handle: Option<String>,
}

fn more_ref() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"pithio_more\(handle='([0-9a-f]{16}|unstored)'(?:, start_line=[0-9]+)?\)").unwrap())
}

fn unchanged(text: &str, tokens: usize, why: &str) -> Compressed {
    Compressed {
        text: text.to_string(),
        tokens_in: tokens,
        tokens_out: tokens,
        ratio: 1.0,
        method: why.into(),
        handle: None,
    }
}

/// Shorten `text` (never longer than the input; on any failure the input comes back unchanged).
pub fn compress(text: &str, opts: &Options) -> Compressed {
    let keep = if opts.keep > 0.0 && opts.keep <= 1.0 { opts.keep } else { 0.5 };
    let tokens = crate::formats::tokens::ntok(text);
    if tokens < opts.min_tokens || text.trim().is_empty() {
        return unchanged(text, tokens, "passthrough(short)");
    }
    let query = opts.query.as_deref().filter(|q| !q.trim().is_empty());
    let settings = Settings {
        min_tokens: opts.min_tokens,
        prose: query.is_some(),
        prose_keep: keep,
        prose_min_tokens: 0,
        complete_max_tokens: 40_000,
        ..Settings::default()
    };
    let store = if opts.store {
        match Store::new(&opts.store_dir.clone().unwrap_or_else(Store::home)) {
            Ok(s) => s,
            Err(_) => return unchanged(text, tokens, "passthrough(store unavailable)"),
        }
    } else {
        Store::unstored()
    };
    let draft = store.draft();
    let result = match opts.mode {
        Mode::Auto => pipeline::process(text, &draft, &settings, query),
        Mode::Text => match query {
            Some(q) => pipeline::select_text(text, tokens, &draft, &settings, q),
            None => return unchanged(text, tokens, "passthrough(text mode needs a query)"),
        },
    };
    let Ok(out) = result else { return unchanged(text, tokens, "passthrough(error)") };
    if out.tokens_out >= out.tokens_in || out.text == text {
        return unchanged(text, tokens, &out.method);
    }
    let handle = more_ref().captures(&out.text).map(|c| c[1].to_string()).filter(|h| h != "unstored");
    let mut shortened = out.text;
    let mut tokens_out = out.tokens_out;
    if !opts.store || handle.is_none() {
        let why = if opts.store { "no copy kept (the text looks like it holds a secret)" } else { "no copy kept" };
        shortened = more_ref().replace_all(&shortened, why).into_owned();
        tokens_out = crate::formats::tokens::ntok(&shortened);
    }
    if draft.keep_named(&shortened).is_err() {
        return unchanged(text, tokens, "passthrough(store unavailable)");
    }
    if let Some(h) = &handle {
        store.put_shown(h, &shortened);
    }
    if opts.store {
        crate::usage::meter::Meter::new(&opts.store_dir.clone().unwrap_or_else(Store::home)).record(
            "sdk",
            "tool result",
            out.tokens_in,
            tokens_out,
            &out.method,
            handle.as_deref(),
        );
    }
    Compressed {
        ratio: out.tokens_in as f64 / tokens_out.max(1) as f64,
        text: shortened,
        tokens_in: out.tokens_in,
        tokens_out,
        method: out.method,
        handle,
    }
}

pub use crate::select::documents::Document;

/// Shorten a set of documents for one question (retrieved chunks, search results, files) under one budget: the
/// passages that best match the question are kept under each document's source, text repeated across documents is
/// shown once, and the whole set is stored so what was left out can be fetched. Never longer than the documents
/// written out in full (`[source: ...]` before each); on any doubt they come back in full.
pub fn compress_documents(docs: &[Document], question: &str, opts: &Options) -> Compressed {
    use crate::formats::tokens::ntok;
    let keep = if opts.keep > 0.0 && opts.keep <= 1.0 { opts.keep } else { 0.5 };
    let whole =
        docs.iter().map(|d| format!("[source: {}]\n{}", d.source, d.text.trim())).collect::<Vec<_>>().join("\n\n");
    let tokens = ntok(&whole);
    if docs.is_empty() || tokens < opts.min_tokens || question.trim().is_empty() {
        return unchanged(&whole, tokens, "passthrough(documents: short or no question)");
    }
    let sel = crate::select::documents::select(docs, question, keep, 80);
    if sel.kept == sel.passages && sel.repeated == 0 {
        return unchanged(&whole, tokens, "passthrough(documents: everything kept)");
    }
    let secret = crate::pipeline::safety::sensitive(&whole).is_some();
    let home = opts.store_dir.clone().unwrap_or_else(Store::home);
    let store = if opts.store && !secret { Store::new(&home).ok().map(|s| s.draft()) } else { None };
    let handle = store.as_ref().and_then(|s| s.put(&whole).ok());
    let left = match sel.left_out.len() {
        0 => String::new(),
        n => format!(
            "; {n} document{} with nothing kept: {}{}",
            if n == 1 { "" } else { "s" },
            sel.left_out.iter().take(20).cloned().collect::<Vec<_>>().join("; "),
            if n > 20 { format!("; and {} more", n - 20) } else { String::new() }
        ),
    };
    let repeated = match sel.repeated {
        0 => String::new(),
        n => format!("; {n} passage{} repeated in another document shown once", if n == 1 { "" } else { "s" }),
    };
    let footer = match &handle {
        Some(h) => format!("pithio_more(handle='{h}')"),
        None if opts.store => "no copy kept (the documents look like they hold a secret)".to_string(),
        None => "no copy kept".to_string(),
    };
    let out = format!(
        "[pithio: NOTE level 3, focused: {} documents: kept the {} of {} passages that best match the question{left}{repeated}; \
         the other passages are NOT shown here, do not guess them: fetch the left-out ones on a topic with about TEXT]\n{}\n\
         [pithio: original {tokens} tokens: {footer}]",
        docs.len(),
        sel.kept,
        sel.passages,
        sel.text
    );
    let tokens_out = ntok(&out);
    if tokens_out >= tokens {
        return unchanged(&whole, tokens, "passthrough(no gain)");
    }
    if store.as_ref().is_some_and(|s| s.keep_named(&out).is_err()) {
        return unchanged(&whole, tokens, "passthrough(store unavailable)");
    }
    if let (Some(s), Some(h)) = (&store, &handle) {
        s.put_shown(h, &out);
    }
    if opts.store {
        crate::usage::meter::Meter::new(&home).record(
            "sdk",
            "documents",
            tokens,
            tokens_out,
            "documents-selected",
            handle.as_deref(),
        );
    }
    Compressed {
        ratio: tokens as f64 / tokens_out.max(1) as f64,
        text: out,
        tokens_in: tokens,
        tokens_out,
        method: "documents-selected".into(),
        handle,
    }
}

/// `compress` for many texts; `queries` gives one query per text (or none: `opts.query` for all).
pub fn compress_many(texts: &[String], queries: Option<&[Option<String>]>, opts: &Options) -> Vec<Compressed> {
    texts
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let mut o = opts.clone();
            if let Some(qs) = queries {
                o.query = qs.get(i).cloned().flatten();
            }
            compress(t, &o)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contract() -> String {
        let mut paras = Vec::new();
        for i in 0..40 {
            paras.push(format!("Section {i}. The supplier shall deliver goods number {i} on schedule and invoice monthly \
                                according to the price list in Exhibit {i}, with standard payment terms of thirty days."));
        }
        paras.insert(
            23,
            "Section 23a. Governing law. This agreement is governed by the laws of the State of Delaware, \
                          and any dispute shall be resolved in the courts of Wilmington."
                .into(),
        );
        paras.join("\n\n")
    }

    fn chunk(source: &str, text: &str) -> Document {
        Document { source: source.into(), text: text.into() }
    }

    fn filler(topic: &str, n: usize) -> String {
        (0..n)
            .map(|i| format!("The {topic} committee met on day {i} and discussed the {topic} budget, the {topic} schedule and the {topic} roster."))
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn a_set_of_documents_keeps_what_matches_the_question_under_its_source() {
        let dir = tempfile::tempdir().unwrap();
        let shared = "The release train leaves every second Tuesday at noon from platform four.";
        let docs = vec![
            chunk(
                "handbook.md#deploys",
                &format!(
                    "{} Rollbacks need the on-call engineer to approve them in the deploy channel. {shared}",
                    filler("gardening", 6)
                ),
            ),
            chunk("wiki/catering", &filler("catering", 12)),
            chunk("wiki/parking", &format!("{} {shared}", filler("parking", 12))),
            chunk("wiki/sports", &filler("sports", 12)),
        ];
        let opts =
            Options { store_dir: Some(dir.path().to_path_buf()), keep: 0.3, min_tokens: 100, ..Options::default() };
        let r = compress_documents(&docs, "Who has to approve a rollback?", &opts);
        assert_eq!(r.method, "documents-selected");
        assert!(r.tokens_out < r.tokens_in, "{} -> {}", r.tokens_in, r.tokens_out);
        assert!(
            r.text.contains("[source: handbook.md#deploys]") && r.text.contains("Rollbacks need the on-call engineer"),
            "{}",
            r.text
        );
        assert!(r.text.contains("with nothing kept:") && r.text.contains("wiki/catering"), "{}", r.text);
        assert!(r.text.contains("repeated in another document shown once"), "{}", r.text);
        let h = r.handle.expect("the set is stored");
        let store = Store::new(dir.path()).unwrap();
        let about = store.about(&h, "catering committee roster").unwrap();
        assert!(about.contains("catering"), "{about}");
        assert!(store.search(&h, "wiki/sports").unwrap().contains("[source: wiki/sports]"));
    }

    #[test]
    fn documents_that_hold_a_secret_are_not_stored_and_short_sets_pass_whole() {
        let dir = tempfile::tempdir().unwrap();
        let key = ["-----BEGIN ", "RSA PRIVATE KEY-----"].concat();
        let docs =
            vec![chunk("notes", &format!("{} {key}", filler("deploy", 12))), chunk("other", &filler("lunch", 12))];
        let opts =
            Options { store_dir: Some(dir.path().to_path_buf()), keep: 0.3, min_tokens: 100, ..Options::default() };
        let r = compress_documents(&docs, "How is the deploy budget set?", &opts);
        assert!(r.handle.is_none() && !r.text.contains("pithio_more("), "{}", r.text);
        let short = compress_documents(&[chunk("a", "one line"), chunk("b", "another line")], "what?", &opts);
        assert_eq!(short.text, "[source: a]\none line\n\n[source: b]\nanother line");
        let no_question = compress_documents(&docs, "  ", &opts);
        assert_eq!(no_question.tokens_out, no_question.tokens_in);
    }

    #[test]
    fn text_mode_keeps_the_relevant_passage_and_reports_the_ratio() {
        let dir = tempfile::tempdir().unwrap();
        let opts = Options {
            mode: Mode::Text,
            query: Some("Which law governs the agreement?".into()),
            keep: 0.25,
            store_dir: Some(dir.path().into()),
            ..Options::default()
        };
        let c = compress(&contract(), &opts);
        assert!(c.text.contains("laws of the State of Delaware"), "{}", c.text);
        assert!(c.ratio > 2.5 && c.tokens_out < c.tokens_in, "{c:?}");
        assert!(c.method.starts_with("prose-selected"));
        let h = c.handle.clone().unwrap();
        let store = Store::new(dir.path()).unwrap();
        assert_eq!(store.original_text(&h).unwrap(), contract());
    }

    #[test]
    fn without_storing_nothing_is_kept_and_the_note_says_so() {
        let opts =
            Options { mode: Mode::Text, query: Some("governing law".into()), store: false, ..Options::default() };
        let c = compress(&contract(), &opts);
        assert!(c.handle.is_none() && c.text.contains("no copy kept") && !c.text.contains("pithio_more"), "{}", c.text);
    }

    #[test]
    fn short_texts_and_missing_queries_pass_through() {
        let dir = tempfile::tempdir().unwrap();
        let opts = Options { store_dir: Some(dir.path().into()), ..Options::default() };
        let c = compress("short", &opts);
        assert_eq!((c.text.as_str(), c.ratio, c.method.as_str()), ("short", 1.0, "passthrough(short)"));
        let c = compress(&contract(), &Options { mode: Mode::Text, ..opts });
        assert_eq!(c.text, contract());
    }

    #[test]
    fn auto_mode_uses_the_shape_methods() {
        let dir = tempfile::tempdir().unwrap();
        let rows: Vec<String> =
            (0..200).map(|i| format!("{{\"id\": {i}, \"state\": \"open\", \"title\": \"issue {i}\"}}")).collect();
        let c = compress(
            &format!("[{}]", rows.join(",")),
            &Options { store_dir: Some(dir.path().into()), ..Options::default() },
        );
        assert!(c.ratio > 2.0 && c.handle.is_some(), "{c:?}");
        let many = compress_many(
            &[contract(), "tiny".into()],
            Some(&[Some("governing law".into()), None]),
            &Options { mode: Mode::Text, store: false, ..Options::default() },
        );
        assert!(many[0].ratio > 1.0 && many[1].ratio == 1.0);
    }
}
