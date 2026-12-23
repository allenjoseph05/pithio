//! Pre-steps: undo what wraps an output, shorten the inside with `process`, keep the result only when smaller.
use super::ci::{ci_log, render_cr};
use super::records::{json_with_preamble, ndjson};
use super::Input;
use super::{keep_whole, more, process, put, same, Outcome, Res, Settings, LEVEL1};
use crate::formats::tokens::ntok;
use crate::store::Store;
use regex::Regex;
use std::sync::OnceLock;

pub(super) fn unwrap(inp: &Input) -> Res<Option<Outcome>> {
    for step in [crlf, ci, carriage_returns, runner_noise, preamble, ndjson_lines, build_noise] {
        if let Some(r) = step(inp)? {
            return Ok(Some(r));
        }
    }
    Ok(None)
}

fn once_named(inner: &str) -> String {
    static R: OnceLock<Regex> = OnceLock::new();
    let r = R.get_or_init(|| {
        Regex::new(r"\n\[pithio: original [0-9]+ tokens(?:, [0-9]+ lines)?: pithio_more\(handle='\w+'\)\]$|(?P<note>(?m:^\[pithio: ).*); original [0-9]+ tokens: pithio_more\(handle='\w+'\)\]").unwrap()
    });
    r.replace_all(inner, |c: &regex::Captures| c.name("note").map_or(String::new(), |n| format!("{}]", n.as_str())))
        .into_owned()
}

fn crlf(inp: &Input) -> Res<Option<Outcome>> {
    let Input { text, plain, t_in, store, settings, focus, .. } = *inp;
    if !settings.nested
        && plain.contains("\r\n")
        && plain.matches("\r\n").count() * 10 >= plain.matches('\n').count() * 9
    {
        let lf = plain.replace("\r\n", "\n");
        let inner = process(&lf, &Store::unstored(), &Settings { nested: true, ..settings.clone() }, focus)?;
        if let Some(r) = keep_whole(text, t_in, &inner) {
            return Ok(Some(r));
        }
        if inner.tokens_out < inner.tokens_in {
            let handle = put(store, text)?;
            static UNSTORED_REF: OnceLock<Regex> = OnceLock::new();
            let re = UNSTORED_REF.get_or_init(|| Regex::new(r"pithio_more\(handle='unstored'").unwrap());
            let out = re.replace_all(&inner.text, format!("pithio_more(handle='{handle}'").as_str()).into_owned();
            let size = |n: usize| format!("original {n} tokens");
            let out = out.replacen(&size(inner.tokens_in), &size(t_in), 1);
            let out = if out.contains("CRLF rendered as LF") {
                out
            } else if out.contains(&format!("{LEVEL1} (")) {
                out.replacen(&format!("{LEVEL1} ("), &format!("{LEVEL1} (CRLF rendered as LF; "), 1)
            } else {
                out.replacen(LEVEL1, &format!("{LEVEL1} (CRLF rendered as LF)"), 1)
            };
            let t_out = ntok(&out);
            if t_out < t_in {
                return Ok(Some(Outcome {
                    text: out,
                    tokens_in: t_in,
                    tokens_out: t_out,
                    method: format!("crlf+{}", inner.method),
                }));
            }
        }
        return Ok(Some(same(text, t_in, &format!("passthrough(crlf: {})", inner.method))));
    }
    Ok(None)
}

fn ci(inp: &Input) -> Res<Option<Outcome>> {
    let Input { text, plain, t_in, store, settings, focus, .. } = *inp;
    if let Some((body, note, from)) = ci_log(plain) {
        let numbers = settings.numbers.after(&from);
        let room = settings.full_view_tokens.saturating_sub(ntok(&note) + 100);
        let inner = process(
            &body,
            store,
            &Settings { in_ci_log: true, nested: true, full_view_tokens: room, numbers, ..settings.clone() },
            focus,
        )?;
        if let Some(r) = keep_whole(text, t_in, &inner) {
            return Ok(Some(r));
        }
        let handle = put(store, text)?;
        let out = format!(
            "[pithio: NOTE level 3, focused: {note}; per-line timestamps omitted; original {t_in} tokens: {}]\n{}",
            more(&handle),
            once_named(&inner.text)
        );
        let t_out = ntok(&out);
        if t_out < t_in {
            return Ok(Some(Outcome {
                text: out,
                tokens_in: t_in,
                tokens_out: t_out,
                method: format!("ci+{}", inner.method),
            }));
        }
    }
    Ok(None)
}

fn carriage_returns(inp: &Input) -> Res<Option<Outcome>> {
    let Input { text, plain, t_in, store, settings, focus, .. } = *inp;
    if let Some(shown) = render_cr(plain) {
        let inner = process(&shown, store, &Settings { nested: true, ..settings.clone() }, focus)?;
        if let Some(r) = keep_whole(text, t_in, &inner) {
            return Ok(Some(r));
        }
        let handle = put(store, text)?;
        let out = format!("[pithio: NOTE level 2, repeats only: progress updates (carriage returns) shown as a terminal finally displays each line; original {t_in} tokens: {}]\n{}", more(&handle), once_named(&inner.text));
        let t_out = ntok(&out);
        if t_out < t_in {
            return Ok(Some(Outcome {
                text: out,
                tokens_in: t_in,
                tokens_out: t_out,
                method: format!("cr+{}", inner.method),
            }));
        }
    }
    Ok(None)
}

fn runner_noise(inp: &Input) -> Res<Option<Outcome>> {
    let Input { text, plain, t_in, store, settings, focus, .. } = *inp;
    if let Some((trimmed, note, from)) = super::commands::runner_noise(plain) {
        let numbers = settings.numbers.after(&from);
        let inner = process(&trimmed, store, &Settings { nested: true, numbers, ..settings.clone() }, focus)?;
        if inner.method.contains("outline") {
            return Ok(None);
        }
        if let Some(r) = keep_whole(text, t_in, &inner) {
            return Ok(Some(r));
        }
        let handle = put(store, text)?;
        let out = format!(
            "[pithio: NOTE level 3, focused: {note}; original {t_in} tokens: {}]\n{}",
            more(&handle),
            once_named(&inner.text)
        );
        let t_out = ntok(&out);
        if t_out < t_in {
            return Ok(Some(Outcome {
                text: out,
                tokens_in: t_in,
                tokens_out: t_out,
                method: format!("frames+{}", inner.method),
            }));
        }
    }
    Ok(None)
}

fn preamble(inp: &Input) -> Res<Option<Outcome>> {
    let Input { text, plain, t_in, store, settings, focus, .. } = *inp;
    if let Some((pre, json, partial, post)) = json_with_preamble(plain) {
        let inner = process(&json, store, &Settings { nested: true, ..settings.clone() }, focus)?;
        if let Some(r) = keep_whole(text, t_in, &inner) {
            return Ok(Some(r));
        }
        if inner.tokens_out < inner.tokens_in {
            let handle = put(store, text)?;
            let tail = if partial.is_empty() {
                String::new()
            } else {
                format!("\n[pithio: the source cut off the last record; it follows exactly as given]\n{partial}")
            };
            let out = format!(
                "{pre}\n{}{tail}\n{post}\n[pithio: JSON after a preamble shortened; original {t_in} tokens: {}]",
                once_named(&inner.text),
                more(&handle)
            );
            let t_out = ntok(&out);
            if t_out < t_in {
                return Ok(Some(Outcome {
                    text: out,
                    tokens_in: t_in,
                    tokens_out: t_out,
                    method: format!("preamble+{}", inner.method),
                }));
            }
        }
    }
    Ok(None)
}

fn ndjson_lines(inp: &Input) -> Res<Option<Outcome>> {
    let Input { text, plain, t_in, store, settings, focus, .. } = *inp;
    if let Some(list) = ndjson(plain) {
        let n = list.matches("\n").count();
        let inner = process(&list, store, &Settings { nested: true, ..settings.clone() }, focus)?;
        if let Some(r) = keep_whole(text, t_in, &inner) {
            return Ok(Some(r));
        }
        if inner.tokens_out < inner.tokens_in {
            let handle = put(store, text)?;
            let out = format!(
                "[pithio: NOTE one JSON object per line ({}), shown as one list; original {t_in} tokens: {}]\n{}",
                crate::formats::text::count(n + 1, "line"),
                more(&handle),
                once_named(&inner.text)
            );
            let t_out = ntok(&out);
            if t_out < t_in {
                return Ok(Some(Outcome {
                    text: out,
                    tokens_in: t_in,
                    tokens_out: t_out,
                    method: format!("ndjson+{}", inner.method),
                }));
            }
        }
    }
    Ok(None)
}

fn build_noise(inp: &Input) -> Res<Option<Outcome>> {
    let Input { text, plain, t_in, store, settings, focus, .. } = *inp;
    if let Some((trimmed, note, from)) = super::commands::build_noise(plain) {
        let numbers = settings.numbers.after(&from);
        let inner = process(&trimmed, store, &Settings { nested: true, numbers, ..settings.clone() }, focus)?;
        if inner.method.contains("outline") {
            return Ok(None);
        }
        if let Some(r) = keep_whole(text, t_in, &inner) {
            return Ok(Some(r));
        }
        let handle = put(store, text)?;
        let out = format!(
            "[pithio: NOTE level 3, focused: {note}; original {t_in} tokens: {}]\n{}",
            more(&handle),
            once_named(&inner.text)
        );
        let t_out = ntok(&out);
        if t_out < t_in {
            return Ok(Some(Outcome {
                text: out,
                tokens_in: t_in,
                tokens_out: t_out,
                method: format!("build+{}", inner.method),
            }));
        }
    }
    Ok(None)
}
