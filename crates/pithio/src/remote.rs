//! Remote MCP connectors over Streamable HTTP (client side), for the gateway.
//!
//! Each JSON-RPC request is one POST; the server answers with `application/json` (one message) or a
//! `text/event-stream` that carries the response, possibly after its own requests and notifications. The session id
//! from `initialize` (`Mcp-Session-Id`) and the negotiated `MCP-Protocol-Version` go on every later request.
//! Timeouts follow the official MCP SDK: 30 s to connect, 300 s to read. Redirects are not followed.
//! Not supported: the optional GET stream for server-initiated messages, resuming a broken stream, and re-creating
//! a session the server expired (the call then fails with the server's HTTP status).

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

pub struct HttpConn {
    agent: ureq::Agent,
    url: String,
    headers: Vec<(String, String)>,
    session: Mutex<Option<String>>,
    version: Mutex<Option<String>>,
    next: AtomicU64,
}

fn excerpt(r: ureq::Response) -> String {
    let mut body = String::new();
    let _ = r.into_reader().take(300).read_to_string(&mut body);
    body.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn reply_of(msg: &Value) -> Result<Value, String> {
    match msg.get("error") {
        Some(e) => Err(e.get("message").and_then(Value::as_str).unwrap_or("error").to_string()),
        None => Ok(msg.get("result").cloned().unwrap_or(Value::Null)),
    }
}

impl HttpConn {
    pub fn new(url: &str, headers: Option<&serde_json::Map<String, Value>>) -> HttpConn {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(30))
            .timeout_read(Duration::from_secs(300))
            .timeout_write(Duration::from_secs(30))
            .redirects(0)
            .try_proxy_from_env(true)
            .build();
        let headers = headers
            .map(|h| {
                h.iter()
                    .map(|(k, v)| (k.clone(), v.as_str().map(String::from).unwrap_or_else(|| v.to_string())))
                    .collect()
            })
            .unwrap_or_default();
        HttpConn {
            agent,
            url: url.to_string(),
            headers,
            session: Mutex::new(None),
            version: Mutex::new(None),
            next: AtomicU64::new(1),
        }
    }

    fn post(&self, msg: &Value, timeout: Option<Duration>) -> Result<ureq::Response, String> {
        let mut req = self
            .agent
            .post(&self.url)
            .set("Content-Type", "application/json")
            .set("Accept", "application/json, text/event-stream");
        for (k, v) in &self.headers {
            req = req.set(k, v);
        }
        if let Some(s) = self.session.lock().unwrap().as_deref() {
            req = req.set("Mcp-Session-Id", s);
        }
        if let Some(v) = self.version.lock().unwrap().as_deref() {
            req = req.set("MCP-Protocol-Version", v);
        }
        if let Some(t) = timeout {
            req = req.timeout(t);
        }
        match req.send_string(&msg.to_string()) {
            Ok(r) => Ok(r),
            Err(ureq::Error::Status(code, r)) => Err(format!("HTTP {code} from {}: {}", self.url, excerpt(r))),
            Err(e) => Err(format!("cannot reach {}: {e}", self.url)),
        }
    }

    fn answer(&self, msg: &Value) {
        if let (Some(m), Some(id)) = (msg.get("method"), msg.get("id")) {
            let reply = if m == "ping" {
                json!({"jsonrpc": "2.0", "id": id, "result": {}})
            } else {
                json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "Method not found"}})
            };
            let _ = self.post(&reply, Some(Duration::from_secs(30)));
        }
    }

    pub fn request(&self, method: &str, params: Value, timeout: Option<Duration>) -> Result<Value, String> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let resp = self.post(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}), timeout)?;
        if method == "initialize" {
            if let Some(s) = resp.header("mcp-session-id") {
                *self.session.lock().unwrap() = Some(s.to_string());
            }
        }
        let is_ours = |m: &Value| m.get("method").is_none() && m.get("id").and_then(Value::as_u64) == Some(id);
        let result = if resp.content_type() == "text/event-stream" {
            let mut data = String::new();
            let mut found = None;
            for line in BufReader::new(resp.into_reader()).lines() {
                let line = line.map_err(|e| format!("stream from {} broke: {e}", self.url))?;
                let line = line.strip_suffix('\r').unwrap_or(&line);
                if line.is_empty() {
                    if let Ok(m) = serde_json::from_str::<Value>(&data) {
                        if is_ours(&m) {
                            found = Some(reply_of(&m));
                            break;
                        }
                        self.answer(&m);
                    }
                    data.clear();
                } else if let Some(d) = line.strip_prefix("data:") {
                    if !data.is_empty() {
                        data.push('\n');
                    }
                    data.push_str(d.strip_prefix(' ').unwrap_or(d));
                }
            }
            found.unwrap_or_else(|| Err(format!("{} closed the stream without answering {method}", self.url)))
        } else {
            let mut body = String::new();
            resp.into_reader().read_to_string(&mut body).map_err(|e| format!("reading {} failed: {e}", self.url))?;
            let v: Value = serde_json::from_str(&body).map_err(|e| format!("{} sent invalid JSON: {e}", self.url))?;
            let msgs = match v {
                Value::Array(a) => a,
                m => vec![m],
            };
            let mut found = None;
            for m in &msgs {
                if is_ours(m) {
                    found = Some(reply_of(m));
                } else {
                    self.answer(m);
                }
            }
            found.unwrap_or_else(|| Err(format!("{} sent no answer to {method}", self.url)))
        };
        if method == "initialize" {
            if let Ok(r) = &result {
                *self.version.lock().unwrap() = r.get("protocolVersion").and_then(Value::as_str).map(String::from);
            }
        }
        result
    }

    pub fn notify(&self, method: &str) -> Result<(), String> {
        self.post(&json!({"jsonrpc": "2.0", "method": method}), Some(Duration::from_secs(30))).map(|_| ())
    }

    /// End the session (best effort), as the official MCP SDK does on close.
    pub fn close(&self) {
        if let Some(s) = self.session.lock().unwrap().as_deref() {
            let mut req = self.agent.delete(&self.url).set("Mcp-Session-Id", s).timeout(Duration::from_secs(5));
            for (k, v) in &self.headers {
                req = req.set(k, v);
            }
            let _ = req.call();
        }
    }
}
