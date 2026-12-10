use super::Input;
use super::{more, put, same, Outcome, Res, Settings};
use crate::formats::text;
use crate::formats::tokens::ntok;
use crate::store::Store;

pub(super) fn prose_sel(inp: &Input, original: Option<(&str, usize)>, what: &str) -> Res<Option<Outcome>> {
    let Input { text, t_in, store, settings, focus, .. } = *inp;
    let (src, t_src) = original.unwrap_or((text, t_in));
    let focus = focus.filter(|f| !f.is_empty()).or(settings.question.as_deref().filter(|q| !q.trim().is_empty()));
    let none = |why: &str| -> Option<Outcome> {
        if original.is_none() {
            Some(same(text, t_in, why))
        } else {
            None
        }
    };
    if settings.source_file {
        return Ok(none("passthrough(local file)"));
    }
    let finish = |out: String, method: String| -> Option<Outcome> {
        let t_out = ntok(&out);
        if t_out >= t_src {
            Some(same(src, t_src, "passthrough(no gain)"))
        } else {
            Some(Outcome { text: out, tokens_in: t_src, tokens_out: t_out, method })
        }
    };
    let over = t_in > settings.full_view_tokens;
    if let Some(f) = focus.filter(|_| (over || settings.prose) && t_in >= settings.prose_min_tokens) {
        let keep = if over {
            settings.prose_keep.min(settings.full_view_tokens.saturating_sub(300) as f64 / t_in as f64)
        } else {
            settings.prose_keep
        };
        let (body, n, k) = crate::select::prose::select(text, f, keep);
        if k < n {
            let handle = put(store, src)?;
            return Ok(finish(format!("[pithio: NOTE level 3, focused: {what}: kept {k} of {n} paragraphs most relevant to the focus; \
                                      the other paragraphs are NOT shown here, do not guess them: fetch the left-out ones on a topic with about TEXT]\n{body}\n[pithio: original {t_src} tokens: {}]", more(&handle)),
                             format!("prose-selected({})", settings.prose_method)));
        }
    }
    if over {
        if let Some((body, n, how)) = crate::select::prose::outline(text, settings.full_view_tokens.saturating_sub(300))
        {
            let lines_of = if original.is_some() {
                format!("the Markdown text, kept as {}", more(&put(store, text)?))
            } else {
                "this output".to_string()
            };
            let handle = put(store, src)?;
            return Ok(finish(format!("[pithio: NOTE level 3, outline of {n} blocks: {how}; the rest is NOT shown here, do not guess it: \
                                      fetch the lines named in [… ] from {lines_of} with --start LINE --lines COUNT]\n{body}\n\
                                      [pithio: original {t_src} tokens: {}]", more(&handle)), "prose-outline".into()));
        }
    }
    if let Some((body, folded)) = crate::select::prose::fold_repeated_paragraphs(text) {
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
    let secret = store.keeps() && crate::pipeline::safety::sensitive(text).is_some();
    let unstored = Store::unstored();
    let store = if secret { &unstored } else { store };
    let s = Settings { prose: true, ..settings.clone() };
    Ok(prose_sel(&Input { text, plain: text, t_in, store, settings: &s, focus: Some(query) }, None, "text")?
        .unwrap_or_else(|| same(text, t_in, "passthrough(prose)")))
}

pub(super) fn html(inp: &Input) -> Res<Outcome> {
    let Input { text, t_in, store, settings, .. } = *inp;
    let Some(md) = crate::formats::html::main_content_markdown(text, settings.html_links) else {
        return Ok(same(text, t_in, "passthrough(html: no main content)"));
    };
    if text::strip(&md).is_empty() {
        return Ok(same(text, t_in, "passthrough(html: no main content)"));
    }
    if let Some(sel) = prose_sel(
        &Input { text: &md, plain: &md, t_in: ntok(&md), ..*inp },
        Some((text, t_in)),
        "web page main content",
    )? {
        return Ok(Outcome {
            text: sel.text,
            tokens_in: t_in,
            tokens_out: sel.tokens_out,
            method: format!("html->markdown+{}", sel.method),
        });
    }
    let handle = put(store, text)?;
    let out = format!("{}\n[pithio: level 2, main content: the page's main text in full; navigation, scripts and page chrome removed; original {t_in} tokens: {}]", text::strip(&md), more(&handle));
    let t_out = ntok(&out);
    if t_out >= t_in {
        return Ok(same(text, t_in, "passthrough(no gain)"));
    }
    Ok(Outcome { text: out, tokens_in: t_in, tokens_out: t_out, method: "html->markdown".into() })
}
