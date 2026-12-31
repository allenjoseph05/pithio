//! Per-result processing: passthrough → shape → summary/cap → previews → lossless
//! encode → recovery handle. Guarantees: never larger, never empty, deterministic, original stored, counts reported.
//! An input the pipeline cannot handle (e.g. `int(NaN)` in a summary, a malformed CSV) makes `process` return Err;
//! the entry points then pass the output through unchanged.

pub mod safety;
pub mod shape;

mod ci;
mod commands;
mod config;
mod documents;
mod logs;
mod records;
mod search_results;
mod secrets;
mod tables;
#[cfg(test)]
mod tests;
mod wrappers;

pub(crate) use self::ci::ci_re;
pub use self::ci::{ci_detect, render_cr};
use self::commands::command;
pub(crate) use self::commands::{squeeze_rule, without_percent_padding};
use self::config::config;
pub use self::documents::select_text;
use self::documents::{html, prose_sel};
pub(crate) use self::logs::line_kind;
use self::logs::logs;
pub(crate) use self::records::{facets, json_root, json_with_preamble, view_list, view_rows};
use self::search_results::search_results;
pub(crate) use self::secrets::shows_secret_lines;
pub(crate) use self::tables::aligned_rows;
use self::tables::{aligned_view, table};
use crate::detect::detect;
use crate::detect::gaps::Numbers;
use crate::error::Error;
use crate::formats::json::{self};
use crate::formats::text;
use crate::formats::tokens::ntok;
use crate::store::Store;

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
    /// False for a subagent that has no shell to run `pithio more` with: a level 3 view, which leaves parts out, is then
    /// not given.
    pub reader_can_recover: bool,
    /// The line numbers of the original, when a pre-step gave the pipeline a text with other lines.
    pub numbers: Numbers,
}

/// See `Settings::complete_max_tokens`.
pub const COMPLETE_SHARE_PCT: usize = 40;

impl Default for Settings {
    fn default() -> Self {
        Settings {
            min_tokens: 300,
            max_items: 30,
            preview_chars: 800,
            max_rows: 50,
            shape: true,
            html_links: false,
            prose: false,
            prose_keep: 0.5,
            prose_method: "bm25+static".into(),
            prose_min_tokens: 1500,
            in_ci_log: false,
            source_file: false,
            nested: false,
            full_view_tokens: 6000,
            complete_max_tokens: 0,
            question: None,
            reader_can_recover: true,
            numbers: Numbers::default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Outcome {
    pub text: String,
    pub tokens_in: usize,
    pub tokens_out: usize,
    pub method: String,
}

type Res<T> = Result<T, Error>;

fn err<T>(m: &str) -> Res<T> {
    Err(Error::Input(m.into()))
}

fn same(text: &str, t: usize, method: &str) -> Outcome {
    Outcome { text: text.to_string(), tokens_in: t, tokens_out: t, method: method.into() }
}

fn more(handle: &str) -> String {
    format!("pithio_more(handle='{handle}')")
}

fn put(store: &Store, text: &str) -> Res<String> {
    store.put(text).map_err(Error::Store)
}

const LEVEL1: &str = "level 1, lossless";

fn keep_whole(text: &str, t_in: usize, inner: &Outcome) -> Option<Outcome> {
    let m = &inner.method;
    let why = m
        .find("safe(")
        .map(|i| m[i..].to_string())
        .or_else(|| m.contains("+unstored").then(|| "safe(unstored)".to_string()))
        .or_else(|| m.contains("kept-secret-lines").then(|| "safe(kept-secret-lines)".to_string()))?;
    Some(same(text, t_in, &why))
}

#[derive(Clone, Copy)]
struct Input<'a> {
    text: &'a str,
    plain: &'a str,
    t_in: usize,
    store: &'a Store,
    settings: &'a Settings,
    focus: Option<&'a str>,
}

pub fn process(text: &str, store: &Store, settings: &Settings, focus: Option<&str>) -> Res<Outcome> {
    if store.is_draft() {
        return shorten(text, store, settings, focus);
    }
    let draft = store.draft();
    let out = shorten(text, &draft, settings, focus)?;
    draft.keep_named(&out.text).map_err(Error::Store)?;
    Ok(out)
}

fn shorten(text: &str, store: &Store, settings: &Settings, focus: Option<&str>) -> Res<Outcome> {
    let t_in = ntok(text);
    if t_in < settings.min_tokens || text::strip(text).is_empty() {
        return Ok(same(text, t_in, "passthrough"));
    }
    let plain = without_ansi(text);
    let inp = Input { text, plain: &plain, t_in, store, settings, focus };
    if store.keeps() {
        if let Some(r) = secrets::guard(&inp)? {
            return Ok(r);
        }
    }
    if let Some(r) = wrappers::unwrap(&inp)? {
        return Ok(r);
    }
    if let Some(ck) = commands::kind(&plain) {
        if let Some(r) = command(&inp, ck)? {
            return Ok(r);
        }
        if ck == "tests" {
            return logs(&inp);
        }
        if ck == "tree" {
            return Ok(same(text, t_in, "passthrough(tree)"));
        }
    }
    if crate::detect::search::is_search(&plain) {
        return search_results(&inp);
    }
    if let Some(r) = aligned_view(&inp)? {
        return Ok(r);
    }
    by_kind(&inp)
}

fn without_ansi(text: &str) -> std::borrow::Cow<'_, str> {
    if text.contains("\x1b[") {
        crate::formats::patterns::terminal_codes().replace_all(text, "")
    } else {
        text.into()
    }
}

fn by_kind(inp: &Input) -> Res<Outcome> {
    let Input { text, t_in, store, settings, .. } = *inp;
    let s = text::strip(text);
    let mut kind = detect(text);
    if settings.in_ci_log && matches!(kind, "code" | "prose" | "html" | "table" | "config") {
        kind = "logs";
    }
    match kind {
        "html" if settings.source_file => return Ok(same(text, t_in, "passthrough(html source file)")),
        "html" => return html(inp),
        "logs" => return logs(inp),
        "table" => return table(inp),
        "config" => return config(inp),
        _ => {}
    }
    if kind == "doctree" {
        let v = json::loads(s).map_err(Error::Input)?;
        if let Some(md) = crate::formats::doctree::to_markdown(&v)? {
            if !md.is_empty() {
                let handle = put(store, text)?;
                let out = format!("{md}\n[pithio: level 2, the document's text in full: converted to Markdown (ids and formatting metadata removed); original {t_in} tokens: {}]", more(&handle));
                let t_out = ntok(&out);
                if t_out < t_in {
                    return Ok(Outcome {
                        text: out,
                        tokens_in: t_in,
                        tokens_out: t_out,
                        method: "doctree->markdown".into(),
                    });
                }
            }
        }
        kind = "single";
    }
    if kind == "prose" {
        return Ok(prose_sel(inp, None, "text")?.unwrap());
    }
    let outlined = !settings.source_file && !settings.in_ci_log && t_in > settings.full_view_tokens;
    if kind == "code" && outlined && crate::detect::codeview::looks_like_source(s) {
        if let Some((body, n, how)) = crate::detect::codeview::outline(text, settings.full_view_tokens) {
            let handle = put(store, text)?;
            let out = format!("[pithio: NOTE level 3, outline of source code: {how} ({n} listed); the code itself is NOT shown here, \
                               do not guess it: fetch a definition's lines with --start LINE --lines COUNT]\n{body}\n\
                               [pithio: original {t_in} tokens, {} lines: {}]", crate::formats::text::line_count(text), more(&handle));
            let t_out = ntok(&out);
            if t_out < t_in {
                return Ok(Outcome { text: out, tokens_in: t_in, tokens_out: t_out, method: "code-outline".into() });
            }
        }
    }
    if kind != "records" && kind != "single" {
        return Ok(same(text, t_in, &format!("passthrough({kind})")));
    }
    records::view(inp, s)
}
