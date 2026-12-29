use pithio_core::{formats::tokens::ntok, pipeline, pipeline::safety::sensitive, store::Store};
use serde_json::value::RawValue;
use serde_json::Value;

#[derive(Default)]
pub(super) struct Savings {
    pub level1: usize,
    pub level2: usize,
    pub level3: usize,
    /// Each shortened tool result: tokens before, tokens after, method.
    pub items: Vec<(usize, usize, String)>,
    /// Each result sent again as it was shortened in an earlier request: the original and the text sent.
    pub replayed: Vec<(String, String)>,
}

impl Savings {
    pub(super) fn replayed_tokens(&self) -> usize {
        self.replayed.iter().map(|(original, view)| ntok(original).saturating_sub(ntok(view))).sum()
    }
}

struct Target<'a> {
    raw: &'a RawValue,
    call: String,
    part: usize,
    newest: bool,
}

fn add_targets<'a>(out: &mut Vec<Target<'a>>, content: Option<&&'a RawValue>, call: Option<String>, newest: bool) {
    let Some(content) = content else { return };
    let call = call.unwrap_or_default();
    let parts = texts(content).into_iter().enumerate();
    out.extend(parts.map(|(part, raw)| Target { raw, call: call.clone(), part, newest }));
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

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Format {
    Anthropic,
    Chat,
    Responses,
}

impl Format {
    pub(super) fn of(path: &str) -> Option<Format> {
        match path.split('?').next().unwrap_or("") {
            "/v1/messages" => Some(Format::Anthropic),
            "/v1/chat/completions" | "/chat/completions" => Some(Format::Chat),
            "/v1/responses" | "/responses" => Some(Format::Responses),
            _ => None,
        }
    }
}

type Obj<'a> = std::collections::HashMap<std::borrow::Cow<'a, str>, &'a RawValue>;

fn obj(raw: &RawValue) -> Option<Obj<'_>> {
    serde_json::from_str(raw.get()).ok()
}

fn list<'a>(raw: Option<&&'a RawValue>) -> Vec<&'a RawValue> {
    raw.and_then(|r| serde_json::from_str::<Vec<&RawValue>>(r.get()).ok()).unwrap_or_default()
}

fn str_of(o: &Obj, key: &str) -> Option<String> {
    o.get(key).and_then(|r| serde_json::from_str::<String>(r.get()).ok())
}

fn texts(content: &RawValue) -> Vec<&RawValue> {
    if content.get().starts_with('"') {
        return vec![content];
    }
    let mut out: Vec<&RawValue> = Vec::new();
    for part in list(Some(&content)) {
        if let Some(p) = obj(part) {
            if matches!(str_of(&p, "type").as_deref(), Some("text" | "input_text" | "output_text")) {
                if let Some(t) = p.get("text") {
                    out.push(t);
                }
            }
        }
    }
    out
}

fn targets(body: &[u8], format: Format) -> Option<Vec<Target<'_>>> {
    let top: Obj = serde_json::from_slice(body).ok()?;
    let mut out = Vec::new();
    let items = list(top.get(if format == Format::Responses { "input" } else { "messages" }));
    let items: Vec<Option<Obj>> = items.into_iter().map(obj).collect();
    let is = |item: &Option<Obj>, key: &str, value: &str| {
        item.as_ref().is_some_and(|o| str_of(o, key).as_deref() == Some(value))
    };
    let (key, value, id, content) = match format {
        Format::Anthropic => {
            for (i, item) in items.iter().enumerate().filter(|(_, m)| is(m, "role", "user")) {
                let blocks = item.as_ref().map(|m| list(m.get("content"))).unwrap_or_default();
                for block in blocks.into_iter().filter_map(obj) {
                    if str_of(&block, "type").as_deref() == Some("tool_result") {
                        let call = str_of(&block, "tool_use_id");
                        add_targets(&mut out, block.get("content"), call, i + 1 == items.len());
                    }
                }
            }
            return (!out.is_empty()).then_some(out);
        }
        Format::Chat => ("role", "tool", "tool_call_id", "content"),
        Format::Responses => ("type", "function_call_output", "call_id", "output"),
    };
    let newest = items.len() - items.iter().rev().take_while(|item| is(item, key, value)).count();
    for (i, item) in items.iter().enumerate().filter(|(_, item)| is(item, key, value)) {
        if let Some(o) = item {
            add_targets(&mut out, o.get(content), str_of(o, id), i >= newest);
        }
    }
    (!out.is_empty()).then_some(out)
}

fn offers_shell(body: &Value, format: Format) -> bool {
    body["tools"].as_array().into_iter().flatten().any(|t| {
        let name = match format {
            Format::Chat => t["function"]["name"].as_str(),
            _ => t["name"].as_str().or_else(|| t["type"].as_str()),
        };
        name.is_some_and(|n| {
            let n = n.to_ascii_lowercase();
            ["bash", "shell", "exec", "terminal", "run_command", "execute", "powershell", "cmd"]
                .iter()
                .any(|k| n.contains(k))
        })
    })
}

fn question(body: &Value, format: Format) -> Option<String> {
    let items = match format {
        Format::Responses => body["input"].as_array(),
        _ => body["messages"].as_array(),
    }?;
    items.iter().rev().filter(|m| m["role"] == "user").find_map(|m| {
        let text = match &m["content"] {
            Value::String(t) => t.clone(),
            Value::Array(parts) => parts
                .iter()
                .filter(|p| matches!(p["type"].as_str(), Some("text" | "input_text")))
                .filter_map(|p| p["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n"),
            _ => String::new(),
        };
        let text = text.trim();
        (!text.is_empty() && !text.starts_with('<')).then(|| text.chars().take(1000).collect())
    })
}

#[cfg(test)]
fn request(body: &[u8]) -> Option<(Vec<u8>, Savings)> {
    let dir = tempfile::tempdir().ok()?;
    request_as(body, Format::Anthropic, &Store::new(dir.path()).ok()?, None)
}

pub(super) fn request_as(
    body: &[u8],
    format: Format,
    store: &Store,
    more_cmd: Option<&str>,
) -> Option<(Vec<u8>, Savings)> {
    let targets = targets(body, format)?;
    let parsed: Value = serde_json::from_slice(body).ok()?;
    match more_cmd.filter(|_| offers_shell(&parsed, format)) {
        Some(more_cmd) => {
            let settings = pipeline::Settings {
                complete_max_tokens: 40_000,
                question: question(&parsed, format),
                ..crate::cli::settings()
            };
            rewrite_targets(
                body,
                &targets,
                store,
                |text| {
                    let draft = store.draft();
                    let out = pipeline::process(text, &draft, &settings, None).ok()?;
                    let handle = Store::handle(text);
                    let reference = format!("pithio_more(handle='{handle}')");
                    let text = out.text.replace(&reference, &format!("{more_cmd} {handle}"));
                    let tokens_out = ntok(&text);
                    if tokens_out < out.tokens_in {
                        draft.keep_named(&text).ok()?;
                    }
                    Some(pipeline::Outcome { tokens_out, text, ..out })
                },
                true,
            )
        }
        None => rewrite_targets(
            body,
            &targets,
            store,
            |text| {
                pipeline::process(
                    text,
                    &Store::unstored(),
                    &pipeline::Settings { complete_max_tokens: 40_000, ..Default::default() },
                    None,
                )
                .ok()
            },
            false,
        ),
    }
}

#[cfg(test)]
fn rewrite(
    body: &[u8],
    store: &Store,
    compress: impl Fn(&str) -> Option<pipeline::Outcome>,
) -> Option<(Vec<u8>, Savings)> {
    let targets = targets(body, Format::Anthropic)?;
    rewrite_targets(body, &targets, store, compress, false)
}

fn shorten(
    text: &str,
    compress: impl Fn(&str) -> Option<pipeline::Outcome>,
    any_level: bool,
) -> Option<(String, pipeline::Outcome)> {
    if sensitive(text).is_some() {
        return None;
    }
    let out = compress(text)?;
    if out.tokens_out >= out.tokens_in {
        return None;
    }
    let view = if any_level {
        out.text.clone()
    } else {
        approved_level(&out)?;
        out.text.replace("pithio_more(handle='unstored')", "no copy kept")
    };
    (ntok(&view) < out.tokens_in).then_some((view, out))
}

fn rewrite_targets(
    body: &[u8],
    targets: &[Target],
    store: &Store,
    compress: impl Fn(&str) -> Option<pipeline::Outcome>,
    any_level: bool,
) -> Option<(Vec<u8>, Savings)> {
    let mut spans: Vec<(usize, usize, String)> = Vec::new();
    let mut savings = Savings::default();
    for Target { raw, call, part, newest } in targets {
        let Ok(text) = serde_json::from_str::<String>(raw.get()) else { continue };
        if text.contains("[pithio:") {
            continue;
        }
        let start = raw.get().as_ptr() as usize - body.as_ptr() as usize;
        let end = start + raw.get().len();
        let before = store.kept_view(call, *part, &text);
        if !newest {
            if let Some(view) = before {
                spans.push((start, end, serde_json::to_string(&view).ok()?));
                savings.replayed.push((text, view));
            }
            continue;
        }
        let shortened = shorten(&text, &compress, any_level)
            .and_then(|(view, out)| Some((store.keep_view(call, *part, &text, &view).ok()?, out)));
        let Some((view, out)) = shortened else {
            store.drop_view(call, *part, &text);
            continue;
        };
        spans.push((start, end, serde_json::to_string(&view).ok()?));
        if before.as_ref() == Some(&view) {
            savings.replayed.push((text, view));
            continue;
        }
        let saved = out.tokens_in.saturating_sub(ntok(&view));
        match approved_level(&out) {
            Some(1) => savings.level1 += saved,
            Some(2) => savings.level2 += saved,
            _ => savings.level3 += saved,
        }
        savings.items.push((out.tokens_in, out.tokens_in - saved, out.method.clone()));
    }
    if spans.is_empty() {
        return None;
    }
    spans.sort_by_key(|s| s.0);
    let mut output = Vec::with_capacity(body.len());
    let mut copied = 0;
    for (start, end, json) in spans {
        output.extend_from_slice(&body[copied..start]);
        output.extend_from_slice(json.as_bytes());
        copied = end;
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

    fn prose() -> String {
        let who =
            ["Amelia", "Bruno", "Chen", "Dara", "Elif", "Farid", "Greta", "Hiro", "Ines", "Jonas", "Kofi", "Lena"];
        let did = ["reviewed", "rewrote", "tested", "measured", "explained", "documented", "questioned", "simplified"];
        let what = [
            "the invoice export",
            "the staging login",
            "the cache policy",
            "the retry budget",
            "the audit trail",
            "the release checklist",
            "the support rota",
            "the backup schedule",
            "the search index",
            "the theme tokens",
        ];
        let mut text = String::new();
        for i in 0..240 {
            if i == 131 {
                text.push_str("Evaluation results: the reranked whole-chunk baseline kept every supporting sentence in 41.9 % of questions.\n\n");
            }
            let name = format!(
                "{}{}",
                ["Ka", "Lo", "Mi", "Ru", "Sa", "Te", "Vo", "Ze"][i % 8],
                ["ra", "den", "lin", "mar", "tis"][(i / 8) % 5]
            );
            let (a, b, c) = (name.as_str(), did[(i / 40) % 8], what[(i * 7) % 10]);
            text.push_str(&format!(
                "{a} {b} {c} on day {} because the team wanted fewer surprises before the next launch. \
                 The notes mention {} open questions and a follow-up with {} next week.\n\n",
                i % 28 + 1,
                i % 5 + 1,
                who[(i + 5) % 12]
            ));
        }
        text
    }

    #[test]
    fn every_format_is_shortened_with_recovery_when_a_shell_is_offered() {
        let doc = prose();
        let ask = "what did the reranked whole-chunk baseline show";
        let bodies = [
            (
                Format::Anthropic,
                json!({"tools": [{"name": "bash"}], "messages": [
                {"role": "user", "content": ask},
                {"role": "assistant", "content": [{"type": "tool_use", "id": "t1", "name": "bash", "input": {"command": "curl -s x"}}]},
                {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t1", "content": doc}]}]}),
            ),
            (
                Format::Chat,
                json!({"tools": [{"type": "function", "function": {"name": "run_shell_command"}}], "messages": [
                {"role": "user", "content": ask},
                {"role": "assistant", "content": null, "tool_calls": [{"id": "c1", "type": "function", "function": {"name": "run_shell_command", "arguments": "{}"}}]},
                {"role": "tool", "tool_call_id": "c1", "content": doc}]}),
            ),
            (
                Format::Responses,
                json!({"tools": [{"type": "function", "name": "exec_command"}], "input": [
                {"role": "user", "content": [{"type": "input_text", "text": ask}]},
                {"type": "function_call", "call_id": "c1", "name": "exec_command", "arguments": "{}"},
                {"type": "function_call_output", "call_id": "c1", "output": doc}]}),
            ),
        ];
        for (format, body) in bodies {
            let dir = tempfile::tempdir().unwrap();
            let store = Store::new(dir.path()).unwrap();
            let raw = body.to_string();
            let (sent, saved) = request_as(raw.as_bytes(), format, &store, Some("pithio more")).unwrap();
            let text = String::from_utf8(sent.clone()).unwrap();
            assert!(text.contains("NOTE level 3") && text.contains("most relevant to the focus"), "{format:?}: {text}");
            assert!(text.contains("41.9 %"), "{format:?}: the asked-for paragraph is kept");
            assert!(text.contains(&format!("pithio more {}", Store::handle(&doc))), "{format:?}");
            assert!(store.original_text(&Store::handle(&doc)).is_some(), "{format:?}: the original is stored");
            assert!(saved.level3 > 0);
            let cut = raw.find(&serde_json::to_string(&doc).unwrap()).unwrap();
            assert_eq!(
                &sent[..cut],
                &raw.as_bytes()[..cut],
                "{format:?}: everything before the newest output is unchanged"
            );
            let again = request_as(raw.as_bytes(), format, &store, Some("pithio more")).unwrap().0;
            assert_eq!(again, sent, "{format:?}: the same request gives the same bytes");
            let no_shell = raw
                .replace("\"bash\"", "\"read_file\"")
                .replace("run_shell_command", "read_file")
                .replace("exec_command", "read_file");
            let other = tempfile::tempdir().unwrap();
            let unused = Store::new(other.path()).unwrap();
            assert!(
                request_as(no_shell.as_bytes(), format, &unused, Some("pithio more"))
                    .is_none_or(|(b, _)| !String::from_utf8(b).unwrap().contains("NOTE level 3")),
                "{format:?}: without a shell no content is cut"
            );
        }
    }

    const FORMATS: [Format; 3] = [Format::Anthropic, Format::Chat, Format::Responses];

    fn says(role: &str, text: &str) -> Value {
        json!({"role": role, "content": text})
    }

    fn turn(format: Format, results: &[(&str, &str)]) -> Vec<Value> {
        match format {
            Format::Anthropic => {
                let calls: Vec<_> = results
                    .iter()
                    .map(|(id, _)| json!({"type": "tool_use", "id": id, "name": "bash", "input": {}}))
                    .collect();
                let blocks: Vec<_> = results
                    .iter()
                    .map(|(id, text)| json!({"type": "tool_result", "tool_use_id": id, "content": text}))
                    .collect();
                vec![json!({"role": "assistant", "content": calls}), json!({"role": "user", "content": blocks})]
            }
            Format::Chat => {
                let calls: Vec<_> = results
                    .iter()
                    .map(|(id, _)| json!({"id": id, "type": "function", "function": {"name": "bash", "arguments": "{}"}}))
                    .collect();
                let first = json!({"role": "assistant", "content": null, "tool_calls": calls});
                let rest =
                    results.iter().map(|(id, text)| json!({"role": "tool", "tool_call_id": id, "content": text}));
                std::iter::once(first).chain(rest).collect()
            }
            Format::Responses => {
                let calls = results
                    .iter()
                    .map(|(id, _)| json!({"type": "function_call", "call_id": id, "name": "bash", "arguments": "{}"}));
                let outputs = results
                    .iter()
                    .map(|(id, text)| json!({"type": "function_call_output", "call_id": id, "output": text}));
                calls.chain(outputs).collect()
            }
        }
    }

    fn call(format: Format, tool: &str, history: &[Value], store: &Store) -> (Vec<String>, Savings) {
        let tools = match format {
            Format::Chat => json!([{"type": "function", "function": {"name": tool}}]),
            _ => json!([{"name": tool}]),
        };
        let items = if format == Format::Responses { "input" } else { "messages" };
        let mut body = json!({"tools": tools});
        body[items] = json!(history);
        let body = body.to_string().into_bytes();
        let (sent, savings) =
            request_as(&body, format, store, Some("pithio more")).unwrap_or_else(|| (body, Savings::default()));
        let results = targets(&sent, format).unwrap();
        (results.iter().map(|t| serde_json::from_str(t.raw.get()).unwrap()).collect(), savings)
    }

    fn log() -> String {
        (0..1500).map(|i| format!("2026-12-29T10:{:02}:{:02}Z INFO job {i} finished\n", i / 60, i % 60)).collect()
    }

    #[test]
    fn shortened_results_stay_the_same_in_later_requests() {
        let (doc, log) = (prose(), log());
        for format in FORMATS {
            let dir = tempfile::tempdir().unwrap();
            let store = Store::new(dir.path()).unwrap();
            let mut history = vec![says("user", "what did the reranked whole-chunk baseline show")];
            history.extend(turn(format, &[("a", &doc), ("b", &log), ("c", "short"), ("d", &doc)]));
            let (first, saved) = call(format, "bash", &history, &store);
            assert!(first[0].len() < doc.len() && first[1].len() < log.len(), "{format:?}");
            assert_eq!((first[2].as_str(), &first[3]), ("short", &first[0]), "{format:?}");
            assert_eq!((saved.items.len(), saved.replayed.len()), (3, 0), "{format:?}");

            history.extend(turn(format, &[("e", "done")]));
            let (second, saved) = call(format, "bash", &history, &store);
            assert_eq!(second[..4], first, "{format:?}");
            assert_eq!((saved.items.len(), saved.replayed.len()), (0, 3), "{format:?}: a replay is no new saving");
            assert_eq!(saved.level1 + saved.level2 + saved.level3, 0, "{format:?}");
            assert!(saved.replayed_tokens() > 0, "{format:?}");

            history.extend([says("assistant", "ok"), says("user", "who measured the invoice export")]);
            assert_eq!(call(format, "bash", &history, &store).0[..4], first, "{format:?}: after a new question");

            let restarted = Store::new(dir.path()).unwrap();
            history.extend(turn(format, &[("f", &doc)]));
            let (last, saved) = call(format, "bash", &history, &restarted);
            assert_eq!(last[..4], first, "{format:?}: after a restart");
            assert_ne!(last[5], first[0], "{format:?}: a new call is shortened for the new question");
            assert_eq!((saved.items.len(), saved.replayed.len()), (1, 3), "{format:?}");
        }
    }

    #[test]
    fn the_newest_result_is_shortened_for_its_own_question_when_a_call_id_is_used_again() {
        let doc = prose();
        let paragraph = doc.split("\n\n").nth(57).unwrap();
        let words: Vec<&str> = paragraph.split(' ').take(5).collect();
        for format in FORMATS {
            let dir = tempfile::tempdir().unwrap();
            let store = Store::new(dir.path()).unwrap();
            let ask = |question: &str, id: &str| {
                std::iter::once(says("user", question)).chain(turn(format, &[(id, &doc)])).collect::<Vec<_>>()
            };
            let old = ask("what did the reranked whole-chunk baseline show", "functions.bash:0");
            let (first, _) = call(format, "bash", &old, &store);
            assert!(!first[0].contains(paragraph), "{format:?}");
            let mut new = ask(&words.join(" "), "functions.bash:0");
            let (second, saved) = call(format, "bash", &new, &store);
            assert!(second[0].contains(paragraph), "{format:?}: {}", second[0]);
            assert_eq!((saved.items.len(), saved.replayed.len()), (1, 0), "{format:?}");
            let (again, saved) = call(format, "bash", &new, &store);
            assert_eq!((&again, saved.items.len(), saved.replayed.len()), (&second, 0, 1), "{format:?}");
            new.extend(turn(format, &[("functions.bash:1", "short")]));
            assert_eq!(call(format, "bash", &new, &store).0[0], second[0], "{format:?}");
        }
    }

    #[test]
    fn a_newest_result_sent_whole_stays_whole_although_its_call_id_had_a_kept_text() {
        let doc = prose();
        for format in FORMATS {
            let dir = tempfile::tempdir().unwrap();
            let store = Store::new(dir.path()).unwrap();
            let mut history = turn(format, &[("a", &doc)]);
            assert!(call(format, "bash", &history, &store).0[0].contains("NOTE level 3"), "{format:?}");
            assert_eq!(call(format, "read_file", &history, &store).0[0], doc, "{format:?}");
            history.extend(turn(format, &[("b", "short")]));
            assert_eq!(call(format, "read_file", &history, &store).0[0], doc, "{format:?}");
        }
    }

    #[test]
    fn a_request_without_a_shell_still_carries_the_focused_text_of_earlier_results() {
        let doc = prose();
        for format in FORMATS {
            let dir = tempfile::tempdir().unwrap();
            let store = Store::new(dir.path()).unwrap();
            let mut history = turn(format, &[("a", &doc)]);
            let (first, _) = call(format, "bash", &history, &store);
            assert!(first[0].contains("NOTE level 3"), "{format:?}");
            history.push(says("user", "summarise the conversation"));
            assert_eq!(call(format, "read_file", &history, &store).0, first, "{format:?}");
        }
    }

    #[test]
    fn an_empty_kept_file_never_gives_an_empty_result() {
        let doc = prose();
        for format in FORMATS {
            let dir = tempfile::tempdir().unwrap();
            let store = Store::new(dir.path()).unwrap();
            let mut history = turn(format, &[("a", &doc)]);
            let (first, _) = call(format, "bash", &history, &store);
            let empty_the_files = || {
                for file in std::fs::read_dir(store.dir.join("views")).unwrap().flatten() {
                    std::fs::write(file.path(), "").unwrap();
                }
            };
            empty_the_files();
            assert_eq!(call(format, "bash", &history, &store).0, first, "{format:?}: the newest is kept again");
            empty_the_files();
            history.extend(turn(format, &[("b", "short")]));
            assert_eq!(call(format, "bash", &history, &store).0[0], doc, "{format:?}: an older one is sent whole");
        }
    }

    #[test]
    fn without_a_shell_the_shortened_result_is_kept_and_the_original_is_not() {
        for format in FORMATS {
            let dir = tempfile::tempdir().unwrap();
            let store = Store::new(dir.path()).unwrap();
            let rows: Vec<_> =
                (0..101).map(|i| json!({"id": i, "name": format!("service {i}"), "region": "eu"})).collect();
            let rows = json!(rows).to_string();
            let mut history = turn(format, &[("a", &rows)]);
            let (first, _) = call(format, "read_file", &history, &store);
            assert!(first[0].starts_with("[pithio: NOTE level 1, lossless"), "{format:?}");
            assert!(store.originals().is_empty(), "{format:?}");
            history.extend(turn(format, &[("b", "short")]));
            let restarted = Store::new(dir.path()).unwrap();
            assert_eq!(call(format, "read_file", &history, &restarted).0[0], first[0], "{format:?}");
        }
    }

    #[test]
    fn a_result_whose_shortened_text_cannot_be_kept_is_sent_whole() {
        let doc = prose();
        let secret = format!("{doc}\nAWS key AKIA{}\n", "ABCDEFGH23456789");
        for format in FORMATS {
            let dir = tempfile::tempdir().unwrap();
            let store = Store::new(dir.path()).unwrap();
            let empty = store.size();
            for tool in ["bash", "read_file"] {
                let (sent, saved) = call(format, tool, &turn(format, &[("a", &secret)]), &store);
                assert_eq!((&sent[0], saved.items.len()), (&secret, 0), "{format:?} {tool}");
            }
            assert_eq!(store.size(), empty, "{format:?}: nothing of an output with a secret is stored");
            std::fs::write(store.dir.join("views"), "in the way").unwrap();
            let (sent, saved) = call(format, "bash", &turn(format, &[("a", &doc)]), &store);
            assert_eq!((&sent[0], saved.items.len()), (&doc, 0), "{format:?}");
        }
    }

    #[test]
    fn earlier_turns_are_never_touched() {
        let doc = prose();
        let body = json!({"tools": [{"name": "bash"}], "messages": [
            {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "old", "content": doc}]},
            {"role": "assistant", "content": "ok"},
            {"role": "user", "content": "thanks"}]})
        .to_string();
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        assert!(request_as(body.as_bytes(), Format::Anthropic, &store, Some("pithio more")).is_none());
    }

    #[test]
    fn core_failure_keeps_original() {
        let body = br#"{"messages":[{"role":"user","content":[{"type":"tool_result","content":"data"}]}]}"#;
        let called = std::cell::Cell::new(false);
        let dir = tempfile::tempdir().unwrap();
        assert!(rewrite(body, &Store::new(dir.path()).unwrap(), |_| {
            called.set(true);
            None
        })
        .is_none());
        assert!(called.get());
    }
}
