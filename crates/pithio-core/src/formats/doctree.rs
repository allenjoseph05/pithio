//! Rich-text document trees → Markdown (Notion blocks, Atlassian ADF, Slack Block Kit). A tree of an unexpected
//! shape (a `.get` on a non-object, a join over a non-string) returns `ValErr`, and the caller passes it through.

use crate::formats::json::Val;
use crate::formats::text;
use crate::formats::value::{
    self as pv, concat, err, get, get_by, get_or, is_str, iter, join, or, s, to_int, to_text, truthy, ValRes, NONE,
};

fn empty_dict() -> Val {
    Val::Dict(Default::default())
}

fn notion_rt(rt: &Val) -> ValRes<String> {
    let mut out: Vec<Val> = Vec::new();
    let empty = Val::List(vec![]);
    for t in iter(or(rt, &empty))? {
        if !t.is_dict() {
            continue;
        }
        let mut sv: Val = get(&t, "plain_text")?.clone();
        if matches!(sv, Val::Null) {
            let ed = empty_dict();
            let text = or(get(&t, "text")?, &ed).clone();
            sv = get_or(&text, "content", &s(""))?.clone();
        }
        let href = get(&t, "href")?.clone();
        let ed = empty_dict();
        let a = or(get(&t, "annotations")?, &ed).clone();
        if truthy(get(&a, "code")?) {
            sv = s(&format!("`{}`", to_text(&sv)));
        }
        if truthy(get(&a, "bold")?) {
            sv = s(&format!("**{}**", to_text(&sv)));
        }
        if truthy(&href) {
            let inside = match (&sv, &href) {
                (Val::Str(st), Val::Str(h)) => st.contains(h.as_str()),
                (Val::Str(_), _) => return err("'in <string>' requires string as left operand"),
                (Val::List(l), h) => l.iter().any(|x| pv::loose_eq(x, h)),
                (Val::Dict(d), Val::Str(h)) => d.contains_key(h.as_str()),
                (Val::Dict(_), Val::List(_) | Val::Dict(_)) => return err("unhashable type"),
                (Val::Dict(_), _) => false,
                _ => return err("argument of type is not iterable"),
            };
            if !inside {
                sv = s(&format!("[{}]({})", to_text(&sv), to_text(&href)));
            }
        }
        out.push(sv);
    }
    join("", &out)
}

fn notion_prefix(t: &Val) -> ValRes<&'static str> {
    match t {
        Val::List(_) | Val::Dict(_) => err("unhashable type"),
        Val::Str(x) => Ok(match x.as_str() {
            "heading_1" => "# ",
            "heading_2" => "## ",
            "heading_3" => "### ",
            "bulleted_list_item" => "- ",
            "numbered_list_item" => "1. ",
            "quote" => "> ",
            "callout" => "> ",
            "toggle" => "- ",
            _ => "",
        }),
        _ => Ok(""),
    }
}

fn str_in(t: &Val, opts: &[&str]) -> bool {
    matches!(t, Val::Str(x) if opts.contains(&x.as_str()))
}

fn notion_block(b: &Val) -> ValRes<String> {
    let t = get_or(b, "type", &s(""))?.clone();
    let bt = get_by(b, &t)?;
    let body = if bt.is_dict() { bt.clone() } else { empty_dict() };
    if is_str(&t, "divider") {
        return Ok("---".into());
    }
    if str_in(&t, &["child_page", "child_database"]) {
        let tn = to_text(&t).replace('_', " ");
        return Ok(format!(
            "[{}: {}] (id {})",
            tn,
            to_text(get_or(&body, "title", &s(""))?),
            to_text(get_or(b, "id", &s(""))?)
        ));
    }
    if is_str(&t, "code") {
        return Ok(format!(
            "```{}\n{}\n```",
            to_text(get_or(&body, "language", &s(""))?),
            notion_rt(get(&body, "rich_text")?)?
        ));
    }
    if is_str(&t, "to_do") {
        let x = if truthy(get(&body, "checked")?) { "x" } else { " " };
        return Ok(format!("- [{}] {}", x, notion_rt(get(&body, "rich_text")?)?));
    }
    if str_in(&t, &["image", "file", "pdf", "video", "bookmark", "embed"]) {
        let ed = empty_dict();
        let u1 = get(&body, "url")?.clone();
        let src = if truthy(&u1) {
            u1
        } else {
            let ext = or(get(&body, "external")?, &ed).clone();
            let u2 = get(&ext, "url")?.clone();
            if truthy(&u2) {
                u2
            } else {
                let f = or(get(&body, "file")?, &ed).clone();
                get_or(&f, "url", &s(""))?.clone()
            }
        };
        let cap = notion_rt(get(&body, "caption")?)?;
        let capp = if !cap.is_empty() { format!(": {cap}") } else { String::new() };
        return Ok(text::strip(&format!("[{}{}] {}", to_text(&t), capp, to_text(&src))).to_string());
    }
    if is_str(&t, "table_row") {
        let empty = Val::List(vec![]);
        let cells = get_or(&body, "cells", &empty)?.clone();
        let mut parts = Vec::new();
        for c in iter(&cells)? {
            parts.push(notion_rt(&c)?);
        }
        return Ok(format!("| {} |", parts.join(" | ")));
    }
    let text = notion_rt(get(&body, "rich_text")?)?;
    let mut line = format!("{}{}", notion_prefix(&t)?, text);
    if truthy(get(b, "has_children")?) {
        line.push_str(&format!("  (has children: id {})", to_text(get_or(b, "id", &s(""))?)));
    }
    Ok(line)
}

pub fn notion_blocks(obj: &Val) -> ValRes<String> {
    let empty = Val::List(vec![]);
    let mut lines = Vec::new();
    for b in iter(get_or(obj, "results", &empty)?)? {
        if b.is_dict() {
            lines.push(notion_block(&b)?);
        }
    }
    let mut md = lines.join("\n");
    if truthy(get(obj, "has_more")?) {
        md.push_str(&format!("\n[more blocks: next_cursor {}]", to_text(get(obj, "next_cursor")?)));
    }
    Ok(md)
}

fn adf_inline(nodes: &Val) -> ValRes<String> {
    let mut out: Vec<Val> = Vec::new();
    let empty = Val::List(vec![]);
    for n in iter(or(nodes, &empty))? {
        let t = get(&n, "type")?.clone();
        if is_str(&t, "text") {
            let mut sv = get_or(&n, "text", &s(""))?.clone();
            let marks = or(get_or(&n, "marks", &empty)?, &empty).clone();
            for m in iter(&marks)? {
                let mt = get(&m, "type")?.clone();
                if is_str(&mt, "code") {
                    sv = s(&format!("`{}`", to_text(&sv)));
                } else if is_str(&mt, "strong") {
                    sv = s(&format!("**{}**", to_text(&sv)));
                } else if is_str(&mt, "link") {
                    let ed = empty_dict();
                    let attrs = or(get(&m, "attrs")?, &ed).clone();
                    let href = get(&attrs, "href")?.clone();
                    if !(matches!(href, Val::Null) || pv::loose_eq(&href, &sv)) {
                        let h = get(get(&m, "attrs")?, "href")?;
                        sv = s(&format!("[{}]({})", to_text(&sv), to_text(h)));
                    }
                }
            }
            out.push(sv);
        } else if is_str(&t, "hardBreak") {
            out.push(s("\n"));
        } else if str_in(&t, &["mention", "emoji", "status", "date", "inlineCard"]) {
            let ed = empty_dict();
            let a = or(get(&n, "attrs")?, &ed).clone();
            let mut v = NONE.clone();
            for k in ["text", "shortName", "url", "timestamp"] {
                v = get(&a, k)?.clone();
                if truthy(&v) {
                    break;
                }
            }
            out.push(if truthy(&v) { v } else { s("") });
        } else {
            out.push(s(&adf_inline(get(&n, "content")?)?));
        }
    }
    join("", &out)
}

fn adf_block(n: &Val, depth: usize) -> ValRes<Vec<String>> {
    stacker::maybe_grow(64 * 1024, 2 * 1024 * 1024, || adf_block_inner(n, depth))
}

fn adf_block_inner(n: &Val, depth: usize) -> ValRes<Vec<String>> {
    let t = get(n, "type")?.clone();
    let empty = Val::List(vec![]);
    let c = or(get(n, "content")?, &empty).clone();
    let ind = "  ".repeat(depth);
    let ed = empty_dict();
    if is_str(&t, "paragraph") {
        return Ok(vec![format!("{ind}{}", adf_inline(&c)?)]);
    }
    if is_str(&t, "heading") {
        let attrs = or(get(n, "attrs")?, &ed).clone();
        let level = to_int(get_or(&attrs, "level", &Val::Int("1".into()))?)?;
        return Ok(vec![format!("{} {}", "#".repeat(level.max(0) as usize), adf_inline(&c)?)]);
    }
    if is_str(&t, "codeBlock") {
        let attrs = or(get(n, "attrs")?, &ed).clone();
        let lang = or(get_or(&attrs, "language", &s(""))?, &s("")).clone();
        return Ok(vec![format!("```{}", to_text(&lang)), adf_inline(&c)?, "```".into()]);
    }
    if is_str(&t, "blockquote") {
        let mut out = Vec::new();
        for b in iter(&c)? {
            for l in adf_block(&b, 0)? {
                out.push(format!("> {l}"));
            }
        }
        return Ok(out);
    }
    if is_str(&t, "rule") {
        return Ok(vec!["---".into()]);
    }
    if str_in(&t, &["bulletList", "orderedList"]) {
        let mut out = Vec::new();
        for (i, item) in iter(&c)?.iter().enumerate() {
            let mut sub = Vec::new();
            for b in iter(or(get(item, "content")?, &empty))? {
                sub.extend(adf_block(&b, depth + 1)?);
            }
            let mark = if is_str(&t, "bulletList") { "- ".to_string() } else { format!("{}. ", i + 1) };
            if !sub.is_empty() {
                out.push(format!("{ind}{mark}{}", text::strip(&sub[0])));
                out.extend(sub.into_iter().skip(1));
            }
        }
        return Ok(out);
    }
    if is_str(&t, "table") {
        let mut rows = Vec::new();
        for row in iter(&c)? {
            let mut cells = Vec::new();
            for cell in iter(or(get(&row, "content")?, &empty))? {
                let mut ls = Vec::new();
                for b in iter(or(get(&cell, "content")?, &empty))? {
                    for l in adf_block(&b, 0)? {
                        ls.push(text::strip(&l).to_string());
                    }
                }
                cells.push(ls.join(" "));
            }
            rows.push(format!("| {} |", cells.join(" | ")));
        }
        return Ok(rows);
    }
    if str_in(&t, &["panel", "expand", "nestedExpand", "layoutSection", "layoutColumn", "doc", "listItem"]) {
        let mut out = Vec::new();
        for b in iter(&c)? {
            out.extend(adf_block(&b, depth)?);
        }
        return Ok(out);
    }
    if str_in(&t, &["mediaSingle", "mediaGroup", "media"]) {
        return Ok(vec!["[attachment]".into()]);
    }
    if truthy(&c) {
        Ok(vec![format!("{ind}{}", adf_inline(&c)?)])
    } else {
        Ok(vec![])
    }
}

pub fn adf(obj: &Val) -> ValRes<String> {
    Ok(text::strip(&adf_block(obj, 0)?.join("\n")).to_string())
}

fn slack_text(x: &Val) -> ValRes<Val> {
    if let Val::Dict(d) = x {
        if let Some(Val::Str(t)) = d.get("text") {
            return Ok(s(t));
        }
        let ty = get(x, "type")?;
        if is_str(ty, "user") {
            return Ok(s(&format!("<@{}>", to_text(get_or(x, "user_id", &s(""))?))));
        }
        if is_str(ty, "link") {
            let t = get(x, "text")?;
            return Ok(if truthy(t) { t.clone() } else { get_or(x, "url", &s(""))?.clone() });
        }
        if is_str(ty, "emoji") {
            return Ok(s(&format!(":{}:", to_text(get_or(x, "name", &s(""))?))));
        }
        let empty = Val::List(vec![]);
        let mut parts = Vec::new();
        for e in iter(or(get_or(x, "elements", &empty)?, &empty))? {
            parts.push(slack_text(&e)?);
        }
        return Ok(s(&join("", &parts)?));
    }
    Ok(s(""))
}

pub fn slack_blocks(blocks: &Val) -> ValRes<String> {
    let mut out: Vec<Val> = Vec::new();
    let empty = Val::List(vec![]);
    for b in iter(blocks)? {
        let t = get(&b, "type")?.clone();
        if is_str(&t, "header") {
            out.push(s(&concat("## ", &slack_text(get(&b, "text")?)?)?));
        } else if is_str(&t, "section") {
            if truthy(get(&b, "text")?) {
                out.push(slack_text(get(&b, "text")?)?);
            }
            for f in iter(or(get_or(&b, "fields", &empty)?, &empty))? {
                out.push(s(&concat("- ", &slack_text(&f)?)?));
            }
        } else if is_str(&t, "context") {
            let mut parts = Vec::new();
            for e in iter(or(get_or(&b, "elements", &empty)?, &empty))? {
                parts.push(slack_text(&e)?);
            }
            out.push(s(&join(" ", &parts)?));
        } else if is_str(&t, "divider") {
            out.push(s("---"));
        } else if is_str(&t, "rich_text") {
            out.push(slack_text(&b)?);
        } else if is_str(&t, "image") {
            out.push(s(&format!("[image: {}]", to_text(get_or(&b, "alt_text", &s(""))?))));
        } else if is_str(&t, "actions") {
            let mut parts = Vec::new();
            for e in iter(or(get_or(&b, "elements", &empty)?, &empty))? {
                parts.push(slack_text(get(&e, "text")?)?);
            }
            out.push(s(&format!("[buttons: {}]", join(", ", &parts)?)));
        }
    }
    let kept: Vec<Val> = out.into_iter().filter(truthy).collect();
    join("\n", &kept)
}

pub fn is_adf(v: &Val) -> bool {
    v.as_dict().is_some_and(|d| {
        d.get("type").is_some_and(|t| is_str(t, "doc")) && matches!(d.get("content"), Some(Val::List(_)))
    })
}

pub fn is_notion_rich_text(v: &Val) -> bool {
    matches!(v, Val::List(l) if !l.is_empty() && l.iter().all(|t| t.as_dict().is_some_and(|d| d.contains_key("plain_text") && d.contains_key("annotations"))))
}

/// Whole-output conversion; `Ok(None)` if obj is not a known document tree.
pub fn to_markdown(obj: &Val) -> ValRes<Option<String>> {
    if is_adf(obj) {
        return adf(obj).map(Some);
    }
    if let Val::Dict(d) = obj {
        if d.get("object").is_some_and(|o| is_str(o, "list")) {
            if let Some(Val::List(res)) = d.get("results") {
                if !res.is_empty()
                    && res
                        .iter()
                        .take(5)
                        .all(|r| r.as_dict().is_some_and(|rd| rd.get("object").is_some_and(|o| is_str(o, "block"))))
                {
                    return notion_blocks(obj).map(Some);
                }
            }
        }
        if let Some(bl @ Val::List(l)) = d.get("blocks") {
            if !l.is_empty() && l.iter().take(5).all(|b| b.as_dict().is_some_and(|bd| bd.contains_key("type"))) {
                let head: Vec<String> = d
                    .iter()
                    .filter(|(k, v)| {
                        k.as_str() != "blocks" && matches!(v, Val::Str(_) | Val::Int(_) | Val::Float(_) | Val::Bool(_))
                    })
                    .map(|(k, v)| format!("{}: {}", k, to_text(v)))
                    .collect();
                let md = slack_blocks(bl)?;
                let pre = if head.is_empty() { String::new() } else { head.join("\n") + "\n" };
                return Ok(Some(pre + &md));
            }
        }
    }
    Ok(None)
}

/// Inside JSON shaping: ADF doc → Markdown string; Notion rich_text array → plain text with marks.
pub fn inline(v: &Val) -> ValRes<Option<String>> {
    if is_adf(v) {
        return adf(v).map(Some);
    }
    if is_notion_rich_text(v) {
        return notion_rt(v).map(Some);
    }
    Ok(None)
}
