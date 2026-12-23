use super::Input;
use super::{more, put, same, Outcome, Res, LEVEL1};
use crate::formats::text;
use crate::formats::tokens::ntok;

fn match_count(n: usize) -> String {
    format!("{n} match{}", if n == 1 { "" } else { "es" })
}

pub(super) fn search_results(inp: &Input) -> Res<Outcome> {
    let Input { text, plain, t_in, store, settings, .. } = *inp;
    let lf = plain.replace("\r\n", "\n");
    let budget = settings.full_view_tokens;
    if let Some((view, files, matches)) = crate::detect::search::grouped(&lf) {
        let handle = put(store, text)?;
        let out = format!("[pithio: {LEVEL1}: {} in {}, grouped by file: each file's path once, then its \
                           matches as 'line: text' ('line- text' for context lines), CRLF rendered as LF and trailing line endings omitted]\n{view}\n[pithio: original {t_in} tokens: {}]", match_count(matches), text::count(files, "file"), more(&handle));
        let t_out = ntok(&out);
        if t_out * 100 <= t_in * 90 && t_out <= budget {
            return Ok(Outcome {
                text: out,
                tokens_in: t_in,
                tokens_out: t_out,
                method: "search-grouped(lossless)".into(),
            });
        }
    }
    if t_in <= budget {
        return Ok(same(text, t_in, "passthrough(search results: fit)"));
    }
    let Some((view, shown, listed, files)) = crate::detect::search::focused(&lf, budget.saturating_sub(300)) else {
        return Ok(same(text, t_in, "passthrough(search results)"));
    };
    let handle = put(store, text)?;
    let listed_note = if listed < files {
        format!("{listed} of the {files} files listed")
    } else {
        format!("every file listed ({files})")
    };
    let out = format!("[pithio: NOTE level 3, focused: search results; {listed_note} with the number of matches and their line numbers; \
                       {}; the other matches are NOT shown here, do not guess them: fetch them with --grep TEXT \
                       (or read the file at the line numbers listed)]\n{view}\n[pithio: original {t_in} tokens: {}]", if shown == 0 { "no matching line is shown".to_string() } else { format!("{} shown exactly", match_count(shown)) }, more(&handle));
    let t_out = ntok(&out);
    if t_out >= t_in {
        return Ok(same(text, t_in, "passthrough(no gain)"));
    }
    Ok(Outcome { text: out, tokens_in: t_in, tokens_out: t_out, method: "search-focused".into() })
}
