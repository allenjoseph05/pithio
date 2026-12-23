use super::records::{bm25_keep, facets_within, not_shown};
use super::Input;
use super::{more, put, same, Outcome, Res, LEVEL1};
use crate::error::Error;
use crate::formats::json::Val;
use crate::formats::text;
use crate::formats::tokens::ntok;
use crate::store::Store;
use indexmap::IndexMap;
use std::collections::HashSet;

fn group_keys(rows: &[Vec<String>]) -> Option<Vec<usize>> {
    let width = rows.first()?.len();
    if rows.iter().any(|r| r.len() != width) {
        return None;
    }
    let keys: Vec<usize> = (0..width)
        .filter(|&c| {
            let runs = 1 + rows.windows(2).filter(|w| w[0][c] != w[1][c]).count();
            rows.len() >= 3 * runs
        })
        .collect();
    if keys.is_empty() || keys.len() == width {
        None
    } else {
        Some(keys)
    }
}

fn group_index(header: &[String], body: &[Vec<String>], delim: char, cap: usize) -> Option<String> {
    let keys = group_keys(body)?;
    let mut groups: Vec<(Vec<String>, usize, usize)> = Vec::new();
    for (i, r) in body.iter().enumerate() {
        let k: Vec<String> = keys.iter().map(|&c| r[c].clone()).collect();
        match groups.last_mut() {
            Some(g) if g.0 == k => g.2 = i + 1,
            _ => groups.push((k, i + 1, i + 1)),
        }
    }
    if groups.len() < 2 {
        return None;
    }
    let names =
        keys.iter().map(|&c| header.get(c).cloned().unwrap_or_else(|| format!("column {}", c + 1))).collect::<Vec<_>>();
    let mut list = String::new();
    let mut listed = 0;
    for (k, a, b) in &groups {
        let item = format!("{} (rows {a}-{b})", crate::formats::csv::write_row(k, delim));
        if text::len(&list) + text::len(&item) > cap {
            break;
        }
        if !list.is_empty() {
            list.push_str("; ");
        }
        list.push_str(&item);
        listed += 1;
    }
    let rest = if listed < groups.len() {
        format!("; and {}", text::count(groups.len() - listed, "more group"))
    } else {
        String::new()
    };
    Some(format!("rows come in {} groups of consecutive rows sharing {}: {list}{rest}", groups.len(), names.join(", ")))
}

fn row_names(header: &[String], body: &[Vec<String>], shown: &[usize], cap: usize) -> Option<String> {
    let width = body.first()?.len();
    let col = (0..width).find(|&c| {
        let names: Vec<&str> = body.iter().map(|r| r.get(c).map(String::as_str).unwrap_or("")).collect();
        let distinct: HashSet<&str> = names.iter().copied().filter(|s| !s.is_empty()).collect();
        let avg = names.iter().map(|s| text::len(s)).sum::<usize>() / names.len().max(1);
        let numeric = names.iter().filter(|s| s.parse::<f64>().is_ok()).count() * 2 > names.len();
        let h = header.get(c).map(|h| h.to_ascii_lowercase()).unwrap_or_default();
        let id_like = c == 0
            || ["id", "no", "number", "num", "code", "key"]
                .iter()
                .any(|w| h == *w || h.ends_with(&format!("_{w}")) || h.ends_with(w) && h.len() > w.len() && *w == "id");
        distinct.len() * 10 >= names.len() * 9 && avg <= 40 && avg > 0 && (!numeric || id_like)
    })?;
    let names: Vec<&str> = body.iter().map(|r| r.get(col).map(String::as_str).unwrap_or("")).collect();
    let shown: HashSet<usize> = shown.iter().copied().collect();
    let (mut list, mut listed, mut hidden) = (String::new(), 0, 0);
    for (i, s) in names.iter().enumerate().filter(|(i, _)| !shown.contains(i)) {
        hidden += 1;
        let item = format!("{s} ({})", i + 1);
        if text::len(&list) + text::len(&item) <= cap {
            if !list.is_empty() {
                list.push_str(", ");
            }
            list.push_str(&item);
            listed += 1;
        }
    }
    let rest = if listed < hidden { format!(", and {} more", hidden - listed) } else { String::new() };
    let name = header.get(col).cloned().unwrap_or_else(|| format!("column {}", col + 1));
    Some(format!("the rows NOT shown, by '{name}' with their row number: {list}{rest}"))
}

fn regroup(lines: &[&str], delim: char) -> Option<(String, Vec<usize>, usize)> {
    let rows: Vec<Vec<&str>> =
        lines.iter().map(|l| crate::formats::csv::raw_fields(l, delim)).collect::<Option<_>>()?;
    let width = rows.first()?.len();
    if rows.len() < 6 || width < 2 || rows.iter().any(|r| r.len() != width) {
        return None;
    }
    let owned: Vec<Vec<String>> = rows.iter().map(|r| r.iter().map(|f| f.to_string()).collect()).collect();
    let keys = group_keys(&owned)?;
    let d = delim.to_string();
    let part = |r: &[&str], key: bool| -> String {
        (0..width).filter(|c| keys.contains(c) == key).map(|c| r[c]).collect::<Vec<_>>().join(&d)
    };
    let mut out: Vec<String> = Vec::with_capacity(rows.len() + rows.len() / 3);
    let mut groups = 0;
    let mut prev: Option<String> = None;
    for r in &rows {
        let k = part(r, true);
        if prev.as_ref() != Some(&k) {
            out.push(format!("> {k}"));
            groups += 1;
            prev = Some(k);
        }
        let rest = part(r, false);
        if rest.starts_with('>') {
            return None;
        }
        out.push(rest);
    }
    let mut cur: Vec<&str> = Vec::new();
    let mut back: Vec<String> = Vec::with_capacity(rows.len());
    for l in &out {
        if let Some(g) = l.strip_prefix("> ") {
            cur = crate::formats::csv::raw_fields(g, delim)?;
            continue;
        }
        let rest = crate::formats::csv::raw_fields(l, delim)?;
        if cur.len() + rest.len() != width {
            return None;
        }
        let (mut ki, mut ri) = (cur.iter(), rest.iter());
        let row: Vec<&str> =
            (0..width).map(|c| if keys.contains(&c) { ki.next() } else { ri.next() }.copied().unwrap_or("")).collect();
        back.push(row.join(&d));
    }
    if back.len() != lines.len() || back.iter().zip(lines).any(|(a, b)| a != b) {
        return None;
    }
    Some((out.join("\n"), keys, groups))
}

pub(super) fn table(inp: &Input) -> Res<Outcome> {
    let Input { text, t_in, store, settings, focus, .. } = *inp;
    let stripped = text.trim_matches('\n');
    let lines: Vec<&str> = stripped.split('\n').collect();
    let quoted = crate::detect::quoted_records(&lines);
    let (delim, pre, lines, rows) = if let Some(d) = quoted {
        (d, String::new(), lines.clone(), crate::formats::csv::read(stripped, d).map_err(Error::Input)?)
    } else {
        let (mut best, mut delim) = (0usize, ',');
        for d in [',', '\t', ';', '|'] {
            let (count, n) = crate::formats::csv::usual_count(&lines[..lines.len().min(30)], d);
            if count > 0 && n > best {
                best = n;
                delim = d;
            }
        }
        let (usual, _) = crate::formats::csv::usual_count(&lines[..lines.len().min(30)], delim);
        let skip = lines
            .iter()
            .take(10)
            .take_while(|l| text::strip(l).is_empty() || crate::detect::sep_count(l, delim) != usual)
            .count();
        let pre = if skip == 0 { String::new() } else { format!("{}\n", lines[..skip].join("\n")) };
        let lines: Vec<&str> = lines[skip..].to_vec();
        let stripped = &stripped[stripped.len() - lines.join("\n").len()..];
        let rows = crate::formats::csv::read(stripped, delim).map_err(Error::Input)?;
        (delim, pre, lines, rows)
    };
    if rows.len() < 2 {
        return Ok(same(text, t_in, "passthrough(table)"));
    }
    if let Some((grouped, keys, groups)) = regroup(&lines, delim).filter(|_| quoted.is_none()) {
        let cols = |key: bool| {
            (0..rows[0].len())
                .filter(|c| keys.contains(c) == key)
                .map(|c| (c + 1).to_string())
                .collect::<Vec<_>>()
                .join(", ")
        };
        let named = |list: String| format!("column{} {list}", if list.contains(',') { "s" } else { "" });
        let handle = put(store, text)?;
        let out = format!("[pithio: {LEVEL1}: every row is shown; {} {} written once on each \"> \" line for the rows \
                           under it ({}), and each row line gives {}{}]\n{pre}{grouped}\n[pithio: original {t_in} tokens: {}]",
                          named(cols(true)), if keys.len() == 1 { "is" } else { "are" }, text::count(groups, "group"), named(cols(false)), if text.ends_with('\n') { "; trailing line ending omitted" } else { "" }, more(&handle));
        let t_out = ntok(&out);
        if t_out * 100 <= t_in * 85 && t_out <= settings.full_view_tokens {
            return Ok(Outcome {
                text: out,
                tokens_in: t_in,
                tokens_out: t_out,
                method: "table-grouped(lossless)".into(),
            });
        }
    }
    let header = rows[0].clone();
    let body: Vec<Vec<String>> = rows[1..].to_vec();
    let n = body.len();
    if n <= settings.max_rows || t_in <= settings.full_view_tokens {
        return Ok(same(text, t_in, "passthrough(table: fits)"));
    }
    let dicts: Vec<Val> = body
        .iter()
        .map(|r| {
            let mut d = IndexMap::new();
            for (h, v) in header.iter().zip(r) {
                d.insert(h.clone(), Val::Str(v.clone()));
            }
            Val::Dict(d)
        })
        .collect();
    let budget = settings.full_view_tokens;
    let f = facets_within(&dicts, budget * 3 / 10)?;
    let idx_chars = budget / 5 * 3;
    let per_row = (t_in / n.max(1)).max(1);
    let d = delim.to_string();
    let min_rows = settings.max_rows.min(5);
    let mut room = budget.saturating_sub(ntok(&f) + budget / 5 + 300);
    let handle = put(store, text)?;
    loop {
        let max_rows = (room / per_row).clamp(min_rows, settings.max_rows);
        let (keep, how): (Vec<usize>, &str) = match focus.filter(|f| !f.is_empty()) {
            Some(fo) => (
                bm25_keep(&body.iter().map(|r| r.join(" ")).collect::<Vec<_>>(), fo, max_rows),
                "most relevant to the focus",
            ),
            None => ((0..max_rows).collect(), "first"),
        };
        let numbered = how != "first";
        let kept = if lines.len() == n + 1 {
            let mut kl: Vec<String> =
                if numbered { vec![format!("row#{d}{}", lines[0])] } else { vec![lines[0].to_string()] };
            for &i in &keep {
                kl.push(if numbered { format!("{}{d}{}", i + 1, lines[i + 1]) } else { lines[i + 1].to_string() });
            }
            kl.join("\n")
        } else {
            let (hdr, bdy): (Vec<String>, Vec<Vec<String>>) = if numbered {
                (
                    std::iter::once("row#".to_string()).chain(header.iter().cloned()).collect(),
                    body.iter()
                        .enumerate()
                        .map(|(i, r)| std::iter::once((i + 1).to_string()).chain(r.iter().cloned()).collect())
                        .collect(),
                )
            } else {
                (header.clone(), body.clone())
            };
            let mut buf = vec![crate::formats::csv::write_row(&hdr, delim)];
            for &i in &keep {
                buf.push(crate::formats::csv::write_row(&bdy[i], delim));
            }
            (buf.join("\n") + "\n").trim_end_matches('\n').to_string()
        };
        let mut note = format!(
            "{n} rows in total; showing only {} ({how}){}; {}",
            keep.len(),
            if numbered { "; row# = original row number (1 = first data row)" } else { "" },
            not_shown("rows", n, keep.len(), how == "first")
        );
        if !f.is_empty() {
            note.push_str(&format!("; {f}"));
        }
        if let Some(names) = row_names(&header, &body, &keep, idx_chars) {
            note.push_str(&format!("; {names}"));
        } else if let Some(index) = group_index(&header, &body, delim, idx_chars) {
            note.push_str(&format!("; {index}"));
        }
        let out = format!(
            "[pithio: NOTE level 3, focused: {note}]\n{pre}{kept}\n[pithio: original {t_in} tokens: {}]",
            more(&handle)
        );
        let t_out = ntok(&out);
        if t_out <= budget || max_rows <= min_rows {
            if t_out >= t_in {
                return Ok(same(text, t_in, "passthrough(no gain)"));
            }
            return Ok(Outcome { text: out, tokens_in: t_in, tokens_out: t_out, method: "table-capped".into() });
        }
        room = room * 2 / 3;
    }
}

fn joined(header: &[String], rows: &[(usize, Vec<String>)]) -> String {
    std::iter::once(header).chain(rows.iter().map(|(_, r)| &r[..])).map(|r| r.join("|")).collect::<Vec<_>>().join("\n")
}

#[allow(clippy::type_complexity)]
pub(crate) fn aligned_rows(text: &str) -> Option<(Vec<&str>, usize, Vec<String>, Vec<(usize, Vec<String>)>)> {
    let lines: Vec<&str> = text.trim_end().split('\n').map(|l| l.trim_end_matches('\r')).collect();
    let rule = |l: &str| {
        let t = l.trim();
        t.len() >= 3 && t.chars().all(|c| matches!(c, '-' | '=' | ' ')) && t.split_whitespace().count() >= 2
    };
    let caps = |l: &str| {
        let cols: Vec<&str> = l.split("  ").map(str::trim).filter(|c| !c.is_empty()).collect();
        cols.len() >= 3
            && !l.starts_with(' ')
            && cols.iter().all(|c| {
                c.chars().any(|ch| ch.is_ascii_uppercase())
                    && c.chars().all(|ch| ch.is_ascii_uppercase() || ch.is_ascii_digit() || " %-_/()".contains(ch))
            })
    };
    let starts = |l: &str, gap: usize| -> Vec<usize> {
        let cs: Vec<char> = l.chars().collect();
        (0..cs.len())
            .filter(|&i| cs[i] != ' ' && (i == 0 || (i >= gap && cs[i - gap..i].iter().all(|c| *c == ' '))))
            .collect()
    };
    let (h, cols, first_row) = (0..lines.len().min(10)).find_map(|i| {
        if i + 1 < lines.len() && !lines[i].trim().is_empty() && rule(lines[i + 1]) {
            Some((i, starts(lines[i + 1], 1), i + 2))
        } else if caps(lines[i]) {
            Some((i, starts(lines[i], 2), i + 1))
        } else {
            None
        }
    })?;
    let numbered: Vec<(usize, &str)> =
        lines.iter().copied().enumerate().skip(first_row).filter(|(_, l)| !l.trim().is_empty()).collect();
    let rows: Vec<&str> = numbered.iter().map(|(_, l)| *l).collect();
    if cols.len() < 2 || rows.len() < 5 {
        return None;
    }
    let grid: Vec<Vec<char>> =
        std::iter::once(lines[h]).chain(rows.iter().copied()).map(|l| l.chars().collect()).collect();
    let blank = |p: usize| grid.iter().all(|cs| p >= cs.len() || cs[p] == ' ');
    let mut cols = cols;
    for k in 1..cols.len() {
        let (lo, mut p) = (cols[k - 1] + 1, cols[k]);
        while p > lo && !blank(p - 1) {
            p -= 1;
        }
        if !blank(p - 1) {
            return None;
        }
        cols[k] = p;
    }
    let split = |l: &str| -> Option<Vec<String>> {
        let cs: Vec<char> = l.chars().collect();
        let mut out = Vec::with_capacity(cols.len());
        for (k, &p) in cols.iter().enumerate() {
            if p > 0 && p <= cs.len() && cs[p - 1] != ' ' {
                return None;
            }
            let end = cols.get(k + 1).copied().unwrap_or(cs.len()).min(cs.len());
            let f: String = if p < cs.len() { cs[p..end.max(p)].iter().collect() } else { String::new() };
            if f.contains('|') {
                return None;
            }
            out.push(f.trim().to_string());
        }
        let squeeze = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
        if squeeze(l) != squeeze(&out.concat()) {
            return None;
        }
        Some(out)
    };
    let header = split(lines[h])?;
    let mut out = Vec::with_capacity(rows.len());
    for (i, r) in &numbered {
        out.push((*i, split(r)?));
    }
    Some((lines, h, header, out))
}

pub(super) fn aligned_view(inp: &Input) -> Res<Option<Outcome>> {
    let Input { text, plain, t_in, store, .. } = *inp;
    if let Some((lines, h, header, rows)) = aligned_rows(plain) {
        let (pre, table_text) = (lines[..h].join("\n"), joined(&header, &rows));
        let inner = table(&Input {
            text: &table_text,
            plain: &table_text,
            t_in: ntok(&table_text),
            store: &Store::unstored(),
            ..*inp
        })?;
        let handle = put(store, text)?;
        let pre = if pre.trim().is_empty() { String::new() } else { format!("{pre}\n") };
        let mut end = String::new();
        if rows[0].0 > h + 1 {
            end.push_str("; the rule under the header omitted");
        }
        let after = plain.trim_end_matches('\n').split('\n').skip(h + 1);
        if after.filter(|l| l.trim().is_empty()).count() > 0 {
            end.push_str("; blank lines omitted");
        }
        if text.ends_with('\n') {
            end.push_str("; trailing line ending omitted");
        }
        let (out, method) = if inner.text == table_text {
            (format!("[pithio: {LEVEL1}: a space-aligned table, its columns written with | between them; every value as shown{end}]\n\
                      {pre}{table_text}\n[pithio: original {t_in} tokens: {}]", more(&handle)), "aligned-table(lossless)".to_string())
        } else {
            let t = inner
                .text
                .replace("pithio_more(handle='unstored')", &more(&handle))
                .replace(&format!("original {} tokens", inner.tokens_in), &format!("original {t_in} tokens"));
            (
                format!("[pithio: NOTE a space-aligned table, its columns written with | between them{end}]\n{pre}{t}"),
                format!("aligned+{}", inner.method),
            )
        };
        let t_out = ntok(&out);
        if t_out * 100 <= t_in * 90 {
            return Ok(Some(Outcome { text: out, tokens_in: t_in, tokens_out: t_out, method }));
        }
        return Ok(Some(same(text, t_in, "passthrough(aligned table: fits)")));
    }
    Ok(None)
}
