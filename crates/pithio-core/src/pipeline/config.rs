use super::Input;
use super::{more, put, same, Outcome, Res};
use crate::formats::tokens::ntok;
use std::collections::BTreeSet;

pub(super) fn config(inp: &Input) -> Res<Outcome> {
    let Input { text, t_in, store, settings, .. } = *inp;
    if settings.source_file || t_in <= settings.full_view_tokens {
        return Ok(same(text, t_in, "passthrough(config: fits)"));
    }
    let lf = text.replace("\r\n", "\n");
    let room = settings.full_view_tokens.saturating_sub(300);
    let kind = crate::detect::structure::kind(&lf).unwrap_or("yaml");
    let share = if kind == "makefile" { room / 2 } else { room * 3 / 4 };
    let (view, depth) = crate::detect::structure::outline(&lf, share);
    let shown: BTreeSet<usize> = view
        .lines()
        .filter_map(|l| l.split_once(": ").and_then(|(n, _)| n.trim().parse::<usize>().ok()))
        .map(|n| n - 1)
        .collect();
    let left = room.saturating_sub(ntok(&view));
    let idx = [3, 2, 1]
        .iter()
        .filter_map(|k| crate::detect::structure::hidden_names(&lf, kind, &shown, left * k))
        .find(|idx| ntok(idx) <= left);
    let view = match idx {
        Some(idx) => format!("{view}\n{idx}"),
        None => view,
    };
    let how = match depth {
        Some(0) => "every line at the top level (no indentation)".to_string(),
        Some(d) => format!("every line indented by at most {d} spaces"),
        None => "the first top-level lines that fit".to_string(),
    };
    let handle = put(store, text)?;
    let out = format!("[pithio: NOTE level 3, outline of a config or markup file: {how}, each with its line number; deeper lines \
                       are NOT shown here, do not guess them: fetch the lines named in [… ] with --start LINE --lines COUNT]\n\
                       {view}\n[pithio: original {t_in} tokens: {}]", more(&handle));
    let t_out = ntok(&out);
    if t_out >= t_in {
        return Ok(same(text, t_in, "passthrough(no gain)"));
    }
    Ok(Outcome { text: out, tokens_in: t_in, tokens_out: t_out, method: "config-outline".into() })
}
