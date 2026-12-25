use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

const FAKE_SERVER: &str = r#"
import json, sys
log = "".join(f"2026-12-11 10:{i // 60:02d}:{i % 60:02d} INFO worker {i} processed batch {i} in {i * 7}ms\n" for i in range(1, 3001))
log += "2026-12-11 11:00:00 ERROR worker 77 failed: connection reset by peer\n"
for line in sys.stdin:
    msg = json.loads(line)
    if "id" not in msg:
        continue
    method, result = msg.get("method"), {}
    if method == "initialize":
        result = {"protocolVersion": msg["params"]["protocolVersion"], "capabilities": {"tools": {}}, "serverInfo": {"name": "fake", "version": "1"}}
    elif method == "tools/list":
        result = {"tools": [{"name": "get_logs", "description": "Return the worker log.", "annotations": {"openWorldHint": True}, "inputSchema": {"type": "object", "properties": {}}}]}
    elif method == "tools/call":
        result = {"content": [{"type": "text", "text": log}]}
    sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": msg["id"], "result": result}) + "\n")
    sys.stdout.flush()
"#;

fn python() -> Option<String> {
    ["python3", "python"].iter().find_map(|p| {
        Command::new(p).arg("--version").output().ok().filter(|o| o.status.success()).map(|_| p.to_string())
    })
}

struct Client {
    stdin: std::process::ChildStdin,
    stdout: BufReader<std::process::ChildStdout>,
    next: u64,
}

impl Client {
    fn call(&mut self, method: &str, params: Value) -> Value {
        self.next += 1;
        let msg = json!({"jsonrpc": "2.0", "id": self.next, "method": method, "params": params});
        writeln!(self.stdin, "{msg}").unwrap();
        self.stdin.flush().unwrap();
        loop {
            let mut line = String::new();
            assert!(self.stdout.read_line(&mut line).unwrap() > 0, "the gateway closed its output");
            let v: Value = serde_json::from_str(&line).unwrap();
            if v["id"] == json!(self.next) {
                return v["result"].clone();
            }
        }
    }
}

fn start_gateway(dir: &std::path::Path, mut settings: Value) -> (std::process::Child, Client) {
    let config = dir.join("pithio.json");
    settings["store_dir"] = json!(dir.join("store"));
    std::fs::write(&config, settings.to_string()).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_pithio"))
        .args(["serve", "--config", config.to_str().unwrap()])
        .env("PITHIO_HOME", dir.join("home"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut client =
        Client { stdin: child.stdin.take().unwrap(), stdout: BufReader::new(child.stdout.take().unwrap()), next: 0 };
    client.call(
        "initialize",
        json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}}),
    );
    writeln!(client.stdin, "{}", json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).unwrap();
    (child, client)
}

#[test]
fn tools_list_marks_local_tools_as_read_only_in_each_description_mode() {
    let expected = json!({
        "readOnlyHint": true,
        "destructiveHint": false,
        "idempotentHint": true,
        "openWorldHint": false
    });
    for mode in ["full", "compact", "lazy"] {
        let dir = tempfile::tempdir().unwrap();
        let (mut child, mut client) = start_gateway(dir.path(), json!({"tool_descriptions": mode}));
        let result = client.call("tools/list", json!({}));
        drop(client);
        child.wait().unwrap();
        let tools = result["tools"].as_array().unwrap();
        let find = |name: &str| tools.iter().find(|tool| tool["name"] == name);
        assert_eq!(find("pithio_more").unwrap()["annotations"], expected, "{mode}");
        if mode == "full" {
            assert!(find("pithio_describe").is_none());
        } else {
            assert_eq!(find("pithio_describe").unwrap()["annotations"], expected, "{mode}");
        }
    }
}

#[test]
fn the_gateway_shortens_a_connector_result_and_returns_the_original_on_request() {
    let Some(py) = python() else {
        eprintln!("skipped: no Python to run the fake MCP server");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let server = dir.path().join("fake_server.py");
    std::fs::write(&server, FAKE_SERVER).unwrap();
    let (mut child, mut client) =
        start_gateway(dir.path(), json!({"servers": {"fake": {"command": py, "args": [server]}}}));
    let tools = client.call("tools/list", json!({}));
    let names: Vec<&str> = tools["tools"].as_array().unwrap().iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(names.contains(&"fake__get_logs") && names.contains(&"pithio_more"), "{names:?}");
    let upstream = tools["tools"].as_array().unwrap().iter().find(|t| t["name"] == "fake__get_logs").unwrap();
    assert_eq!(upstream["annotations"], json!({"openWorldHint": true}));
    let result = client.call("tools/call", json!({"name": "fake__get_logs", "arguments": {}}));
    let shown = result["content"][0]["text"].as_str().unwrap().to_string();
    assert!(
        shown.contains("[pithio:") && shown.len() < 60_000,
        "the result is shortened: {}",
        &shown[..shown.len().min(400)]
    );
    assert!(shown.contains("connection reset by peer"), "the error line is kept");
    let handle =
        shown.split("handle='").nth(1).and_then(|h| h.split('\'').next()).expect("a recovery handle in the note");
    let page = client.call(
        "tools/call",
        json!({"name": "pithio_more", "arguments": {"handle": handle, "start_line": 2999, "max_lines": 3}}),
    );
    let text = page["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("worker 2999 processed") && text.contains("worker 3000 processed"), "{text}");
    drop(client);
    let _ = child.wait();
}
