use serde_json::{json, Value};
use std::io::Write;
use std::process::{Command, Stdio};

fn hook(home: &std::path::Path, event: &Value) -> Value {
    let mut child = Command::new(env!("CARGO_BIN_EXE_pithio"))
        .arg("hook")
        .env("PITHIO_HOME", home)
        .env_remove("PITHIO_HOOK_RECORD")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(event.to_string().as_bytes()).unwrap();
    serde_json::from_slice(&child.wait_with_output().unwrap().stdout).unwrap()
}

#[test]
fn an_event_piped_in_by_hand_is_shortened_but_never_counted_as_savings() {
    let dir = tempfile::tempdir().unwrap();
    let log: String = (0..400)
        .map(|i| format!("2026-12-01 10:{:02}:{:02} INFO request served id={i} status=200\n", i / 60, i % 60))
        .collect();
    let mut event = json!({"hook_event_name": "PostToolUse", "tool_name": "Bash",
        "tool_input": {"command": "kubectl logs api"},
        "tool_response": {"stdout": log, "stderr": "", "interrupted": false, "isImage": false}});
    let savings = dir.path().join("savings.jsonl");
    let by_hand = hook(dir.path(), &event);
    let view = by_hand["hookSpecificOutput"]["updatedToolOutput"]["stdout"].as_str().unwrap();
    assert!(view.len() < log.len() && view.contains("[pithio:"), "{view}");
    assert!(!savings.exists(), "{}", std::fs::read_to_string(&savings).unwrap_or_default());
    event["session_id"] = json!("s1");
    assert_eq!(hook(dir.path(), &event), by_hand);
    assert_eq!(std::fs::read_to_string(&savings).unwrap().lines().count(), 1);
}
