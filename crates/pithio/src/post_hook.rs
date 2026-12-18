//! After-tool hooks for clients that let a hook replace the result the model sees.
//!
//! GitHub Copilot CLI: `postToolUse` receives the tool's result (`toolResult.textResultForLlm`) and may return
//! `modifiedResult` with a replacement text. pithio shortens the result of read-type tools with the same engine as the
//! Claude Code hook, stores the original and explains recovery in `additionalContext`. Failed calls, edits and
//! results pithio already shortened (a command wrapped by `pithio run`) are left alone.

use pithio_core::hook::{self, Ctx};
use pithio_core::store::Store;
use pithio_core::usage::meter::Meter;
use serde_json::{json, Value};
use std::io::{self, Read, Write};

fn shell_command(event: &Value) -> Option<String> {
    let args = event.get("toolArgs").or_else(|| event.get("tool_args")).or_else(|| event.get("tool_input"))?;
    let args = match args {
        Value::String(s) => serde_json::from_str::<Value>(s).ok()?,
        other => other.clone(),
    };
    args.get("command").and_then(Value::as_str).map(str::to_string)
}

fn asked(
    event: &Value,
    command: Option<&str>,
    settings: &pithio_core::pipeline::Settings,
) -> Option<pithio_core::pipeline::Settings> {
    let q = event
        .get("sessionId")
        .or_else(|| event.get("session_id"))
        .and_then(Value::as_str)
        .and_then(crate::run::focus_file)
        .and_then(|f| std::fs::read_to_string(f).ok())
        .filter(|q| !q.trim().is_empty())?;
    Some(pithio_core::pipeline::Settings {
        question: Some(
            [command.unwrap_or(""), &q]
                .join(
                    "
",
                )
                .trim()
                .to_string(),
        ),
        ..settings.clone()
    })
}

const READ_TOOLS: &[&str] = &["bash", "powershell", "view", "grep", "glob", "web_fetch", "web_search"];
const MAX_INPUT: usize = 9 * 1024 * 1024;

fn copilot_result(event: &Value) -> Option<(String, String)> {
    let tool = event.get("toolName").or_else(|| event.get("tool_name"))?.as_str()?.to_string();
    let result = event.get("toolResult").or_else(|| event.get("tool_result"))?;
    let kind = result.get("resultType").or_else(|| result.get("result_type"))?.as_str()?;
    let text = result.get("textResultForLlm").or_else(|| result.get("text_result_for_llm"))?.as_str()?;
    let mcp = tool.contains("__") || tool.contains('/');
    if kind != "success" || !(READ_TOOLS.contains(&tool.as_str()) || mcp) || text.contains("[pithio:") {
        return None;
    }
    Some((tool, text.to_string()))
}

/// The reply for one event, or None to keep the original result.
pub fn copilot_reply(
    event: &Value,
    store: &Store,
    settings: &pithio_core::pipeline::Settings,
    more_cmd: &str,
) -> (Option<Value>, Vec<hook::Note>) {
    let Some((tool, text)) = copilot_result(event) else { return (None, vec![]) };
    if text.len() < settings.min_tokens {
        return (None, vec![]);
    }
    let command = shell_command(event);
    let asked = asked(event, command.as_deref(), settings);
    let settings = asked.as_ref().unwrap_or(settings);
    let mut ctx = Ctx { store, settings, notes: Vec::new() };
    let Ok(Some(out)) = hook::trim_from(&text, &tool, command.as_deref(), &mut ctx) else { return (None, ctx.notes) };
    let mut reply = json!({"modifiedResult": {"resultType": "success", "textResultForLlm": out}});
    if ctx.notes.iter().any(hook::Note::shortened) {
        reply["additionalContext"] = json!(hook::context_note(&ctx.notes, more_cmd));
    }
    (Some(reply), ctx.notes)
}

/// `pithio copilot-prompt-hook`: keeps the user's prompt by session for the post-tool hook; prints `{}`, exits 0.
pub fn copilot_prompt_main() -> i32 {
    let mut raw = String::new();
    if io::stdin().take(1 << 20).read_to_string(&mut raw).is_ok() {
        if let Ok(event) = serde_json::from_str::<Value>(&raw) {
            let session = event.get("sessionId").or_else(|| event.get("session_id")).and_then(Value::as_str);
            let prompt = event.get("prompt").and_then(Value::as_str).filter(|p| !p.trim().is_empty());
            if let (Some(file), Some(prompt)) = (session.and_then(crate::run::focus_file), prompt) {
                if file.parent().and_then(|d| std::fs::create_dir_all(d).ok()).is_some() {
                    let _ = std::fs::write(file, prompt.chars().take(1000).collect::<String>());
                }
            }
        }
    }
    println!("{{}}");
    0
}

/// `pithio copilot-post-hook`: fail open (print `{}` and exit 0 on anything unexpected).
pub fn copilot_main() -> i32 {
    main_with("copilot-cli", copilot_reply)
}

const GEMINI_READ_TOOLS: &[&str] = &[
    "run_shell_command",
    "read_file",
    "read_many_files",
    "glob",
    "search_file_content",
    "grep",
    "list_directory",
    "web_fetch",
    "google_web_search",
];

fn gemini_result(event: &Value) -> Option<(String, String)> {
    if event.get("hook_event_name").and_then(Value::as_str) != Some("AfterTool") {
        return None;
    }
    let tool = event.get("tool_name")?.as_str()?.to_string();
    let resp = event.get("tool_response")?;
    if resp.get("error").is_some_and(|e| !e.is_null()) {
        return None;
    }
    let text = match resp.get("llmContent")? {
        Value::String(s) => s.clone(),
        Value::Array(parts) => {
            parts.iter().filter_map(|p| p.get("text").and_then(Value::as_str)).collect::<Vec<_>>().join("\n")
        }
        _ => return None,
    };
    if !(GEMINI_READ_TOOLS.contains(&tool.as_str()) || tool.starts_with("mcp_")) || text.contains("[pithio:") {
        return None;
    }
    Some((tool, text))
}

/// Gemini CLI replaces a tool's result only through `decision: "deny"` with the replacement as `reason`; the
/// recovery note goes in `additionalContext`.
///
/// Not registered by `init`: in Gemini CLI 0.71.1 the model receives the replacement as the tool's error
/// (`{"error": "<untrusted_context>..."}`) and the additional context is not delivered, so a model may treat a
/// successful read as a failure. Kept for a client version that delivers it as output.
pub fn gemini_reply(
    event: &Value,
    store: &Store,
    settings: &pithio_core::pipeline::Settings,
    more_cmd: &str,
) -> (Option<Value>, Vec<hook::Note>) {
    let Some((tool, text)) = gemini_result(event) else { return (None, vec![]) };
    if text.len() < settings.min_tokens {
        return (None, vec![]);
    }
    let command = shell_command(event);
    let asked = asked(event, command.as_deref(), settings);
    let settings = asked.as_ref().unwrap_or(settings);
    let mut ctx = Ctx { store, settings, notes: Vec::new() };
    let Ok(Some(out)) = hook::trim_from(&text, &tool, command.as_deref(), &mut ctx) else { return (None, ctx.notes) };
    let mut reply = json!({"decision": "deny", "reason": out});
    if ctx.notes.iter().any(hook::Note::shortened) {
        reply["hookSpecificOutput"] = json!({"hookEventName": "AfterTool",
                                             "additionalContext": hook::context_note(&ctx.notes, more_cmd)});
    }
    (Some(reply), ctx.notes)
}

type ReplyFn = fn(&Value, &Store, &pithio_core::pipeline::Settings, &str) -> (Option<Value>, Vec<hook::Note>);

fn main_with(agent: &str, reply_for: ReplyFn) -> i32 {
    let reply = std::panic::catch_unwind(|| {
        let mut data = Vec::new();
        if io::stdin().take(MAX_INPUT as u64 + 1).read_to_end(&mut data).is_err() || data.len() > MAX_INPUT {
            return None;
        }
        if crate::cli::paused_for(agent) {
            return None;
        }
        let event: Value = serde_json::from_slice(&data).ok()?;
        let home = crate::cli::home();
        let store = Store::new(&home).ok()?;
        let settings = crate::cli::settings();
        let (reply, notes) = reply_for(&event, &store, &settings, &crate::cli::more_command());
        if !notes.is_empty() {
            let meter = Meter::new(&home);
            for n in &notes {
                meter.record(agent, &n.tool, n.tokens_in, n.tokens_out, &n.method, n.handle.as_deref());
            }
        }
        reply
    })
    .unwrap_or_else(|_| {
        crate::cli::record_panic(agent);
        None
    });
    let _ = serde_json::to_writer(io::stdout().lock(), &reply.unwrap_or_else(|| json!({})));
    let _ = io::stdout().flush();
    0
}

fn antigravity_result(event: &Value) -> Option<(String, Option<String>)> {
    if event.get("hookEventName").and_then(Value::as_str) != Some("PostToolUse") {
        return None;
    }
    let call = event.get("toolCall")?;
    if call.get("name").and_then(Value::as_str) != Some("run_command") {
        return None;
    }
    if event.get("error").and_then(Value::as_str).is_some_and(|e| !e.is_empty()) {
        return None;
    }
    let text = event.get("result")?.as_str()?;
    if text.contains("[pithio:") {
        return None;
    }
    let command = call.get("args").and_then(|a| a.get("CommandLine")).and_then(Value::as_str).map(str::to_string);
    Some((text.to_string(), command))
}

/// Antigravity's `PostToolUse` receives a command's output in `result` and the user's request in `lastUserInput`, and
/// replaces the output the model sees with `overwriteResult`.
pub fn antigravity_reply(
    event: &Value,
    store: &Store,
    settings: &pithio_core::pipeline::Settings,
    _more_cmd: &str,
) -> (Option<Value>, Vec<hook::Note>) {
    let Some((text, command)) = antigravity_result(event) else { return (None, vec![]) };
    if text.len() < settings.min_tokens {
        return (None, vec![]);
    }
    let request = event.get("lastUserInput").and_then(Value::as_str).filter(|q| !q.trim().is_empty());
    let asked = request.map(|q| pithio_core::pipeline::Settings {
        question: Some([command.as_deref().unwrap_or(""), q].join("\n").trim().to_string()),
        ..settings.clone()
    });
    let settings = asked.as_ref().unwrap_or(settings);
    let mut ctx = Ctx { store, settings, notes: Vec::new() };
    let Ok(Some(out)) = hook::trim_from(&text, "Bash", command.as_deref(), &mut ctx) else { return (None, ctx.notes) };
    (Some(json!({"overwriteResult": out})), ctx.notes)
}

/// `pithio antigravity-hook`: fail open (print `{}` and exit 0 on anything unexpected).
pub fn antigravity_main() -> i32 {
    main_with("antigravity", antigravity_reply)
}

/// `pithio gemini-post-hook`.
pub fn gemini_main() -> i32 {
    main_with("gemini-cli", gemini_reply)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(tool: &str, kind: &str, text: &str) -> Value {
        json!({"sessionId": "s", "timestamp": 0, "cwd": ".", "toolName": tool, "toolArgs": {},
               "toolResult": {"resultType": kind, "textResultForLlm": text}})
    }

    fn csv() -> String {
        let mut t = String::from("id,name,status,owner,updated\n");
        for i in 0..400 {
            t.push_str(&format!(
                "{i},item-{i},{},team-{},2026-11-{:02}\n",
                if i % 7 == 0 { "failed" } else { "ok" },
                i % 5,
                i % 28 + 1
            ));
        }
        t
    }

    #[test]
    fn read_tool_results_are_replaced_and_everything_else_kept() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let s = pithio_core::pipeline::Settings::default();
        let (reply, notes) = copilot_reply(&event("bash", "success", &csv()), &store, &s, "pithio more");
        let reply = reply.expect("a large CSV from bash is shortened");
        let out = reply["modifiedResult"]["textResultForLlm"].as_str().unwrap();
        assert_eq!(reply["modifiedResult"]["resultType"], "success");
        assert!(out.len() < csv().len() && reply["additionalContext"].as_str().unwrap().contains("pithio more"));
        assert_eq!(notes.len(), 1);
        let snake = json!({"hook_event_name": "PostToolUse", "tool_name": "view",
                           "tool_result": {"result_type": "success", "text_result_for_llm": csv()}});
        assert!(copilot_reply(&snake, &store, &s, "pithio more").0.is_some());
        for e in [
            event("bash", "failure", &csv()),
            event("edit", "success", &csv()),
            event("bash", "success", &format!("[pithio: NOTE x]\n{}", csv())),
            event("bash", "success", "ok\n"),
        ] {
            assert!(copilot_reply(&e, &store, &s, "pithio more").0.is_none(), "{e}");
        }
    }
}
