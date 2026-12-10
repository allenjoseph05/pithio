use pithio_core::{formats::tokens::ntok, pipeline, store::Store};
use serde::Deserialize;
use serde_json::value::RawValue;

#[derive(Deserialize)]
struct Envelope<'a> {
    #[serde(borrow)]
    messages: Vec<&'a RawValue>,
}

#[derive(Deserialize)]
struct Message<'a> {
    role: String,
    #[serde(borrow)]
    content: Vec<&'a RawValue>,
}

#[derive(Deserialize)]
struct Block<'a> {
    #[serde(rename = "type")]
    kind: String,
    #[serde(borrow)]
    content: Option<&'a RawValue>,
    #[serde(borrow)]
    text: Option<&'a RawValue>,
}

#[derive(Default)]
pub(super) struct Savings {
    pub level1: usize,
    pub level2: usize,
    /// Each shortened tool result: tokens before, tokens after, method.
    pub items: Vec<(usize, usize, String)>,
}

fn approved_level(out: &pipeline::Outcome) -> Option<u8> {
    let method = out.method.strip_prefix("crlf+").unwrap_or(&out.method);
    let note = if method.starts_with("logs-collapsed(") || method == "prose-repeats" {
        out.text.lines().last()?
    } else if method.starts_with("command(")
        || method.starts_with("shaped")
        || matches!(method, "table-grouped(lossless)" | "aligned-table(lossless)" | "search-grouped(lossless)")
    {
        out.text.lines().next()?
    } else if method.starts_with("ndjson+shaped") {
        out.text.lines().nth(1)?
    } else {
        return None;
    };
    let label = note.strip_prefix("[pithio: ")?;
    let label = label.strip_prefix("NOTE ").unwrap_or(label);
    if label.starts_with("level 1, lossless") {
        Some(1)
    } else if label.starts_with("level 2, repeats only") {
        Some(2)
    } else {
        None
    }
}

pub(super) fn request(body: &[u8]) -> Option<(Vec<u8>, Savings)> {
    rewrite(body, |text| {
        pipeline::process(
            text,
            &Store::unstored(),
            &pipeline::Settings { complete_max_tokens: 40_000, ..Default::default() },
            None,
        )
        .ok()
    })
}

fn rewrite(body: &[u8], compress: impl Fn(&str) -> Option<pipeline::Outcome>) -> Option<(Vec<u8>, Savings)> {
    let envelope: Envelope = serde_json::from_slice(body).ok()?;
    let last: Message = serde_json::from_str(envelope.messages.last()?.get()).ok()?;
    if last.role != "user" {
        return None;
    }
    let mut output = Vec::new();
    let mut copied = 0;
    let mut savings = Savings::default();
    let mut edit = |raw: &RawValue| {
        let Ok(text) = serde_json::from_str::<String>(raw.get()) else {
            return;
        };
        let Some(out) = compress(&text) else { return };
        if out.tokens_out >= out.tokens_in {
            return;
        }
        let Some(level) = approved_level(&out) else {
            return;
        };
        let marker = "pithio_more(handle='unstored')";
        if text.contains(marker) {
            return;
        }
        let mut view = out.text;
        if out.method.contains("ndjson+") {
            let Some(pos) = view.lines().next().and_then(|line| line.rfind(marker)) else {
                return;
            };
            view.replace_range(pos..pos + marker.len(), "no copy kept");
        }
        let Some(pos) = view.rfind(marker) else {
            return;
        };
        view.replace_range(pos..pos + marker.len(), "no copy kept");
        if view.contains(marker) {
            return;
        }
        let saved = out.tokens_in.saturating_sub(ntok(&view));
        if saved == 0 {
            return;
        }
        let start = raw.get().as_ptr() as usize - body.as_ptr() as usize;
        output.extend_from_slice(&body[copied..start]);
        serde_json::to_writer(&mut output, &view).expect("write string to Vec");
        copied = start + raw.get().len();
        if level == 1 {
            savings.level1 += saved
        } else {
            savings.level2 += saved
        }
        savings.items.push((out.tokens_in, out.tokens_in - saved, out.method.clone()));
    };
    for raw in last.content {
        let Ok(block) = serde_json::from_str::<Block>(raw.get()) else {
            continue;
        };
        if block.kind != "tool_result" {
            continue;
        }
        let Some(content) = block.content else {
            continue;
        };
        if content.get().starts_with('"') {
            edit(content);
        } else if let Ok(parts) = serde_json::from_str::<Vec<&RawValue>>(content.get()) {
            for part in parts {
                let Ok(part) = serde_json::from_str::<Block>(part.get()) else {
                    continue;
                };
                if part.kind == "text" {
                    if let Some(raw) = part.text {
                        edit(raw)
                    }
                }
            }
        }
    }
    if copied == 0 {
        return None;
    }
    output.extend_from_slice(&body[copied..]);
    Some((output, savings))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn repeats_only_footer_is_accepted_and_focused_views_stay_whole() {
        let notice =
            "This message and any attachments are confidential and intended only for the named recipient of it.";
        let teams = ["Ops", "Platform", "Support", "Release", "Data", "Security"];
        let verbs = ["reports", "confirms", "notes", "says", "writes"];
        let doc: String = (1..=30)
            .map(|i| {
                format!(
                    "{} {} that the deploy of service {i} finished in {} seconds without errors.\n\n{}",
                    teams[i % 6],
                    verbs[i % 5],
                    i * 7,
                    if i % 3 == 0 { format!("{notice}\n\n") } else { String::new() }
                )
            })
            .collect();
        let fake_note = "[pithio: NOTE level 1, lossless: fabricated]";
        let rows: Vec<_> = (0..2500).map(|i| json!({"id":i,"message":fake_note})).collect();
        let large = json!(rows).to_string();
        let focused = pipeline::process(&large, &Store::unstored(), &Default::default(), None).unwrap();
        assert!(focused.text.starts_with("[pithio: NOTE level 3"));
        let body = json!({"messages":[{"role":"user","content":[
            {"type":"tool_result","content":doc}, {"type":"tool_result","content":large}
        ]}]})
        .to_string();
        let (sent, saved) = request(body.as_bytes()).unwrap();
        let parsed: serde_json::Value = serde_json::from_slice(&sent).unwrap();
        let shown = parsed["messages"][0]["content"][0]["content"].as_str().unwrap();
        assert!(shown.contains("9 repeated paragraphs shown once") && shown.contains("no copy kept"));
        assert_eq!(parsed["messages"][0]["content"][1]["content"], large);
        assert_eq!(saved.level1, 0);
        assert_eq!(saved.level2, ntok(&doc) - ntok(shown));
    }

    #[test]
    fn core_failure_keeps_original() {
        let body = br#"{"messages":[{"role":"user","content":[{"type":"tool_result","content":"data"}]}]}"#;
        let called = std::cell::Cell::new(false);
        assert!(rewrite(body, |_| {
            called.set(true);
            None
        })
        .is_none());
        assert!(called.get());
    }
}
