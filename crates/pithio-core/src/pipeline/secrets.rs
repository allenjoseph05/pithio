use super::ci::ci_detect;
use super::Input;
use super::{process, same, Outcome, Res};
use crate::detect::detect;
use crate::formats::tokens::ntok;
use crate::store::Store;
use regex::Regex;
use std::sync::OnceLock;

pub(super) fn keep_secret_lines(inp: &Input, strong: bool, why: &str) -> Res<Option<Outcome>> {
    let Input { text, plain, t_in, store, settings, focus, .. } = *inp;
    if settings.nested || settings.in_ci_log || strong {
        return Ok(None);
    }
    let check = |s: &str| {
        if strong {
            crate::pipeline::safety::sensitive_strong(s)
        } else {
            crate::pipeline::safety::sensitive(s)
        }
    };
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
    out = format!(
        "[pithio: NOTE {n} line{} that look{} like {} a secret {} shown exactly as {}; the stored copy has \
{} removed]\n{out}",
        if n == 1 { "" } else { "s" },
        if n == 1 { "s" } else { "" },
        if n == 1 { "it holds" } else { "they hold" },
        if n == 1 { "is" } else { "are" },
        if n == 1 { "it is" } else { "they are" },
        if n == 1 { "it" } else { "them" }
    );
    let t_out = ntok(&out);
    if t_out >= t_in {
        return Ok(None);
    }
    Ok(Some(Outcome {
        text: out,
        tokens_in: t_in,
        tokens_out: t_out,
        method: format!("{}+kept-secret-lines({why})", r.method),
    }))
}

pub(super) fn guard(inp: &Input) -> Res<Option<Outcome>> {
    let Input { text, plain, t_in, store: _, settings, focus, .. } = *inp;
    let verdict = if settings.in_ci_log || ci_detect(plain) {
        crate::pipeline::safety::sensitive_strong(plain)
    } else {
        crate::pipeline::safety::sensitive(plain)
    };
    if let Some(why) = verdict {
        if ["html", "records", "single", "doctree"].contains(&detect(text)) {
            let r = process(text, &Store::unstored(), settings, focus)?;
            if r.tokens_out < r.tokens_in {
                static UNSTORED: OnceLock<Regex> = OnceLock::new();
                let re = UNSTORED
                    .get_or_init(|| Regex::new(r"pithio_more\(handle='unstored'(, start_line=[0-9]+)?\)").unwrap());
                let out = re
                    .replace_all(&r.text, "no copy kept (this output looks like it holds a secret, so pithio stored nothing); fetch the source again for the full text")
                    .into_owned();
                let t_out = ntok(&out);
                if t_out < t_in {
                    return Ok(Some(Outcome {
                        text: out,
                        tokens_in: t_in,
                        tokens_out: t_out,
                        method: format!("{}+unstored({why})", r.method),
                    }));
                }
            }
        }
        let strong = settings.in_ci_log || ci_detect(plain);
        if let Some(r) = keep_secret_lines(inp, strong, why)? {
            return Ok(Some(r));
        }
        return Ok(Some(same(text, t_in, &format!("safe({why})"))));
    }
    Ok(None)
}
