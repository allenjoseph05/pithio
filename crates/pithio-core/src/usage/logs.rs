//! Readers for the call logs companies already keep (gateways, tracing tools): each logged model call becomes the
//! request body, the provider's reply with its usage, the call's time and a conversation id, so `bill::record` can
//! describe it without keeping any text. Formats: LiteLLM's StandardLoggingPayload, OpenTelemetry GenAI spans in
//! OTLP JSON (usage, model and time; the messages are not read), and generic JSON Lines of
//! `{"request": ..., "response": ...}`.

use serde_json::{json, Value};

/// One logged model call.
pub struct Call {
    pub request: Value,
    pub reply: Value,
    pub ts: f64,
    pub conv: Option<String>,
    pub content: bool,
    pub cost: Option<f64>,
    pub format: &'static str,
    /// The request's make-up when the reader already worked it out (long sessions), so `request` holds only the model.
    pub composed: Option<crate::usage::bill::Composition>,
}

/// What a log held: the calls read, and the records that were not model calls or could not be read.
pub struct Read {
    pub calls: Vec<Call>,
    pub skipped: usize,
    pub failed: usize,
}

/// The model calls of one Codex session file (`~/.codex/sessions/**/rollout-*.jsonl`): each `token_count` event with
/// usage is one call, its request the conversation items written before the model's reply to it began.
pub fn codex_session(text: &str) -> Vec<Call> {
    use crate::usage::bill::Incremental;
    let mut calls = Vec::new();
    let mut conv = Incremental::with_estimates();
    let mut request = None;
    let (mut instructions, mut model, mut session) = (String::new(), Value::Null, None);
    let mut replying = false;
    for line in text.lines() {
        let Ok(r) = serde_json::from_str::<Value>(line) else { continue };
        let p = &r["payload"];
        match r["type"].as_str() {
            Some("session_meta") => {
                session = text_id(p.get("id"));
                instructions = p.pointer("/base_instructions/text").and_then(Value::as_str).unwrap_or("").to_string();
                conv.set_fixed(&instructions);
            }
            Some("turn_context") => {
                if let Some(m) = p.get("model").filter(|m| m.is_string()) {
                    model = m.clone();
                }
            }
            Some("compacted") => {
                conv = Incremental::with_estimates();
                conv.set_fixed(&instructions);
                for item in p["replacement_history"].as_array().into_iter().flatten().filter_map(codex_item) {
                    conv.push(&item);
                }
                replying = false;
            }
            Some("response_item") => {
                let Some(item) = codex_item(p) else { continue };
                let from_model = item["role"] == "assistant" || item["type"] == "function_call";
                if from_model && !replying {
                    request = Some(conv.snapshot());
                }
                replying = from_model;
                conv.push(&item);
            }
            Some("event_msg") if p["type"] == "token_count" => {
                let Some(u) = p.pointer("/info/last_token_usage") else { continue };
                let n = |k: &str| u.get(k).and_then(Value::as_f64).unwrap_or(0.0);
                calls.push(Call {
                    request: json!({"model": model}),
                    reply: json!({"model": model, "usage": {"input_tokens": n("input_tokens"),
                        "input_tokens_details": {"cached_tokens": n("cached_input_tokens")},
                        "output_tokens": n("output_tokens")}}),
                    ts: r.get("timestamp").and_then(seconds).unwrap_or(0.0),
                    conv: session.clone(),
                    content: true,
                    cost: None,
                    format: "codex",
                    composed: Some(request.take().unwrap_or_else(|| conv.snapshot())),
                });
                replying = false;
            }
            _ => {}
        }
    }
    calls
}

fn codex_item(p: &Value) -> Option<Value> {
    match p["type"].as_str()? {
        "message" => Some(json!({"type": "message", "role": p["role"], "content": p["content"]})),
        "function_call" | "custom_tool_call" => Some(json!({"type": "function_call", "name": p["name"],
            "call_id": p["call_id"], "arguments": p.get("arguments").or_else(|| p.get("input")).cloned().unwrap_or(Value::Null)})),
        "function_call_output" | "custom_tool_call_output" => {
            Some(json!({"type": "function_call_output", "call_id": p["call_id"], "output": p["output"]}))
        }
        "reasoning" => {
            let summary: Vec<&str> =
                p["summary"].as_array().into_iter().flatten().filter_map(|s| s["text"].as_str()).collect();
            Some(json!({"type": "message", "role": "assistant", "content": summary.join("\n")}))
        }
        _ => None,
    }
}

/// Read a log: JSON Lines, a JSON array, or an API page (`{"data": [...]}`).
pub fn read(text: &str) -> Read {
    let mut out = Read { calls: Vec::new(), skipped: 0, failed: 0 };
    for v in entries(text) {
        if let Some(batches) = v.get("resourceSpans").and_then(Value::as_array) {
            for span in batches
                .iter()
                .filter_map(|b| b.get("scopeSpans").and_then(Value::as_array))
                .flatten()
                .filter_map(|s| s.get("spans").and_then(Value::as_array))
                .flatten()
            {
                match otel(span) {
                    Some(c) => out.calls.push(c),
                    None => out.skipped += 1,
                }
            }
            continue;
        }
        match call(&v) {
            Some(Ok(c)) => out.calls.push(c),
            Some(Err(())) => out.failed += 1,
            None => out.skipped += 1,
        }
    }
    out.calls.sort_by(|a, b| a.ts.total_cmp(&b.ts));
    out
}

fn entries(text: &str) -> Vec<Value> {
    let trimmed = text.trim_start_matches('\u{feff}').trim();
    if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
        return match v {
            Value::Array(a) => a,
            Value::Object(ref o) if o.get("data").is_some_and(Value::is_array) => {
                o["data"].as_array().cloned().unwrap_or_default()
            }
            other => vec![other],
        };
    }
    trimmed.lines().filter(|l| !l.trim().is_empty()).filter_map(|l| serde_json::from_str(l.trim()).ok()).collect()
}

fn call(v: &Value) -> Option<Result<Call, ()>> {
    let v = v.get("standard_logging_object").unwrap_or(v);
    if v.get("messages").is_some() && v.get("response").is_some() && v.get("call_type").is_some() {
        return Some(litellm(v));
    }
    if let (Some(request), Some(reply)) = (v.get("request"), v.get("response").or_else(|| v.get("reply"))) {
        let ts = ["timestamp", "ts", "time", "created_at"].iter().find_map(|k| v.get(*k).and_then(seconds));
        let conv = ["conversation_id", "session_id"].iter().find_map(|k| text_id(v.get(*k)));
        let content = has_content(request);
        return Some(Ok(Call {
            request: request.clone(),
            reply: reply.clone(),
            ts: ts.unwrap_or(0.0),
            conv,
            content,
            cost: ["cost", "cost_usd"].iter().find_map(|k| v.get(*k).and_then(Value::as_f64)),
            format: "pairs",
            composed: None,
        }));
    }
    None
}

fn litellm(v: &Value) -> Result<Call, ()> {
    if v.get("status").and_then(Value::as_str).is_some_and(|s| s != "success") {
        return Err(());
    }
    let mut request = json!({"model": v.get("model").cloned().unwrap_or(Value::Null)});
    if v["messages"].is_array() {
        request["messages"] = v["messages"].clone();
    }
    if let Some(tools) = v.pointer("/model_parameters/tools").filter(|t| t.is_array()) {
        request["tools"] = tools.clone();
    }
    let reply = match v.get("response") {
        Some(r) if r.get("usage").is_some_and(Value::is_object) => r.clone(),
        _ => json!({"model": v.get("model").cloned().unwrap_or(Value::Null), "usage": {
            "prompt_tokens": v.get("prompt_tokens").cloned().unwrap_or(json!(0)),
            "completion_tokens": v.get("completion_tokens").cloned().unwrap_or(json!(0))}}),
    };
    Ok(Call {
        content: has_content(&request),
        request,
        reply,
        ts: v.get("startTime").and_then(seconds).ok_or(())?,
        conv: text_id(v.get("session_id")),
        cost: v.get("response_cost").and_then(Value::as_f64),
        format: "litellm",
        composed: None,
    })
}

fn otel(span: &Value) -> Option<Call> {
    let attrs = span.get("attributes").and_then(Value::as_array)?;
    let attr = |key: &str| {
        attrs.iter().find(|a| a.get("key").and_then(Value::as_str) == Some(key)).and_then(|a| {
            let v = a.get("value")?;
            v.get("stringValue")
                .cloned()
                .or_else(|| {
                    v.get("intValue").and_then(|n| n.as_str().and_then(|s| s.parse::<f64>().ok()).map(Value::from))
                })
                .or_else(|| v.get("intValue").cloned())
                .or_else(|| v.get("doubleValue").cloned())
        })
    };
    let num = |key: &str| attr(key).and_then(|v| v.as_f64());
    let input = num("gen_ai.usage.input_tokens")?;
    let (read, written) = (
        num("gen_ai.usage.cache_read.input_tokens").unwrap_or(0.0),
        num("gen_ai.usage.cache_write.input_tokens").unwrap_or(0.0),
    );
    let model = attr("gen_ai.response.model").or_else(|| attr("gen_ai.request.model")).unwrap_or(Value::Null);
    let ts = span
        .get("startTimeUnixNano")
        .and_then(|t| t.as_str().and_then(|s| s.parse::<f64>().ok()).or_else(|| t.as_f64()))?
        / 1e9;
    let conv = attr("gen_ai.conversation.id")
        .and_then(|v| v.as_str().map(str::to_string))
        .or_else(|| text_id(span.get("traceId")));
    Some(Call {
        request: json!({"model": model}),
        reply: json!({"model": model, "usage": {"input_tokens": (input - read - written).max(0.0),
            "cache_read_input_tokens": read, "cache_creation_input_tokens": written,
            "output_tokens": num("gen_ai.usage.output_tokens").unwrap_or(0.0)}}),
        ts,
        conv,
        content: false,
        cost: None,
        format: "opentelemetry",
        composed: None,
    })
}

fn has_content(request: &Value) -> bool {
    ["messages", "input"].iter().any(|k| request.get(*k).and_then(Value::as_array).is_some_and(|a| !a.is_empty()))
}

fn text_id(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string)
}

/// Seconds since 1970 from a number (seconds, or milliseconds when larger than 1e11) or an RFC 3339 time.
pub fn seconds(v: &Value) -> Option<f64> {
    if let Some(n) = v.as_f64() {
        return Some(if n > 1e11 { n / 1000.0 } else { n });
    }
    let s = v.as_str()?.trim();
    if let Ok(n) = s.parse::<f64>() {
        return seconds(&json!(n));
    }
    let (date, rest) = s.split_at(s.find(['T', ' '])?);
    let mut d = date.split('-').map(|p| p.parse::<i64>().ok());
    let (y, m, day) = (d.next()??, d.next()??, d.next()??);
    let rest = &rest[1..];
    let zone_at = rest.find(['Z', 'z', '+']).or_else(|| rest.rfind('-')).unwrap_or(rest.len());
    let (clock, zone) = rest.split_at(zone_at);
    let mut c = clock.split(':');
    let (h, min) = (c.next()?.parse::<f64>().ok()?, c.next()?.parse::<f64>().ok()?);
    let sec = c.next().map_or(Some(0.0), |x| x.parse::<f64>().ok())?;
    let offset = match zone.chars().next() {
        Some(sign @ ('+' | '-')) => {
            let z = &zone[1..];
            let (zh, zm) = z.split_once(':').unwrap_or((z.get(..2)?, z.get(2..).unwrap_or("0")));
            let o = zh.parse::<f64>().ok()? * 3600.0 + zm.parse::<f64>().unwrap_or(0.0) * 60.0;
            if sign == '+' {
                o
            } else {
                -o
            }
        }
        _ => 0.0,
    };
    let (yy, mm) = if m <= 2 { (y - 1, m + 9) } else { (y, m - 3) };
    let era = yy.div_euclid(400);
    let yoe = yy - era * 400;
    let doy = (153 * mm + 2) / 5 + day - 1;
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468;
    Some(days as f64 * 86_400.0 + h * 3600.0 + min * 60.0 + sec - offset)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_in_every_common_form() {
        assert_eq!(seconds(&json!(1_765_411_200.5)), Some(1_765_411_200.5));
        assert_eq!(seconds(&json!(1_765_411_200_500u64)), Some(1_765_411_200.5));
        assert_eq!(seconds(&json!("1970-01-01T00:00:00Z")), Some(0.0));
        assert_eq!(seconds(&json!("2026-12-11T00:00:00Z")), Some(1_796_947_200.0));
        assert_eq!(seconds(&json!("2026-12-11T01:30:00+01:30")), Some(1_796_947_200.0));
        assert_eq!(seconds(&json!("2026-12-10 22:00:00.250-02:00")), Some(1_796_947_200.25));
        assert_eq!(seconds(&json!("2000-02-29T12:00:00Z")), Some(951_825_600.0));
        assert_eq!(seconds(&json!("not a time")), None);
    }

    #[test]
    fn litellm_payloads_become_requests_with_tools_and_usage() {
        let r = read(include_str!("../../tests/data/litellm_payloads.json"));
        assert_eq!((r.calls.len(), r.skipped, r.failed), (2, 0, 0));
        for c in &r.calls {
            assert_eq!(c.format, "litellm");
            assert!(c.content && c.conv.is_none() && c.ts > 1.7e9);
            assert_eq!(c.request["messages"].as_array().unwrap().len(), 4);
            assert_eq!(c.request["tools"][0]["function"]["name"], "grep");
            let rec = crate::usage::bill::record(
                &c.request,
                &c.reply,
                &crate::usage::bill::CallInfo { client: "litellm", status: 200, ms: 0, stream: false, betas: "" },
            );
            let parts: Vec<&str> = rec["parts"].as_array().unwrap().iter().map(|p| p[0].as_str().unwrap()).collect();
            assert_eq!(parts, ["fixed", "user", "own", "tool:search"]);
            assert_eq!(rec["usage"], json!({"input": 10.0, "w5": 0.0, "w1": 0.0, "read": 0.0, "output": 20.0}));
            assert!(!rec.to_string().contains("handler_42") && !rec.to_string().contains("checkout"));
        }
        let anthropic_via_litellm = json!({"prompt_tokens": 1000, "completion_tokens": 5,
            "cache_creation_input_tokens": 200, "cache_read_input_tokens": 700,
            "prompt_tokens_details": {"cached_tokens": 700, "cache_creation_tokens": 200}});
        assert_eq!(
            crate::usage::bill::usage(&anthropic_via_litellm),
            json!({"input": 100.0, "w5": 200.0, "w1": 0.0, "read": 700.0, "output": 5.0})
        );
        let failed = json!({"call_type": "completion", "status": "failure", "messages": [], "response": {}});
        assert_eq!(read(&failed.to_string()).failed, 1);
    }

    #[test]
    fn opentelemetry_spans_give_usage_model_and_time_without_content() {
        let r = read(include_str!("../../tests/data/otlp_genai_spans.jsonl"));
        assert_eq!((r.calls.len(), r.skipped), (2, 0));
        let c = &r.calls[0];
        assert_eq!((c.format, c.content), ("opentelemetry", false));
        assert_eq!(c.reply["model"], "gpt-5-2026");
        assert!(c.ts > 1.7e9 && c.conv.is_some());
        let u = crate::usage::bill::usage(&c.reply["usage"]);
        assert_eq!(u, json!({"input": 1200.0, "w5": 0.0, "w1": 0.0, "read": 0.0, "output": 30.0}));
        let span = json!({"resourceSpans": [{"scopeSpans": [{"spans": [{"traceId": "t", "startTimeUnixNano": "1796980850669759800",
            "attributes": [
                {"key": "gen_ai.request.model", "value": {"stringValue": "claude-sonnet-5-5"}},
                {"key": "gen_ai.conversation.id", "value": {"stringValue": "conv-9"}},
                {"key": "gen_ai.usage.input_tokens", "value": {"intValue": "1000"}},
                {"key": "gen_ai.usage.cache_read.input_tokens", "value": {"intValue": "700"}},
                {"key": "gen_ai.usage.cache_write.input_tokens", "value": {"intValue": "200"}},
                {"key": "gen_ai.usage.output_tokens", "value": {"intValue": 5}}]},
            {"name": "http GET", "attributes": []}]}]}]});
        let r = read(&span.to_string());
        assert_eq!((r.calls.len(), r.skipped), (1, 1));
        assert_eq!(r.calls[0].conv.as_deref(), Some("conv-9"));
        let u = crate::usage::bill::usage(&r.calls[0].reply["usage"]);
        assert_eq!(u, json!({"input": 100.0, "w5": 200.0, "w1": 0.0, "read": 700.0, "output": 5.0}));
    }

    #[test]
    fn pairs_and_pages_are_read_and_other_records_skipped() {
        let line = json!({"timestamp": "2026-12-11T00:00:00Z", "conversation_id": "c1",
            "request": {"model": "m", "messages": [{"role": "user", "content": "hi"}]},
            "response": {"model": "m", "usage": {"input_tokens": 10, "output_tokens": 2}}});
        let page = json!({"data": [line, {"event": "startup"}]}).to_string();
        let r = read(&page);
        assert_eq!((r.calls.len(), r.skipped, r.failed), (1, 1, 0));
        assert_eq!(r.calls[0].conv.as_deref(), Some("c1"));
        assert!(r.calls[0].content);
        let jsonl = format!("{line}\n\n{}\n", json!({"request": {"model": "m"}, "response": {"usage": {}}, "ts": 5}));
        let r = read(&jsonl);
        assert_eq!(r.calls.len(), 2);
        assert_eq!(r.calls[0].ts, 5.0);
        assert!(!r.calls[0].content);
    }
}
