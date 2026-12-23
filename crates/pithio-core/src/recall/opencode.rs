//! OpenCode keeps its conversations in one SQLite database; it is opened for reading only.

use super::read::{minute, Builder};
use super::Who;
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use std::path::Path;

fn open(path: &Path) -> Result<Connection, String> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let db = Connection::open_with_flags(path, flags).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    db.busy_timeout(std::time::Duration::from_secs(5)).map_err(|e| e.to_string())?;
    Ok(db)
}

pub(super) struct Session {
    pub(super) id: String,
    pub(super) folder: String,
    pub(super) changed_ms: i64,
}

pub(super) fn sessions(path: &Path) -> Result<Vec<Session>, String> {
    let db = open(path)?;
    let mut q = db
        .prepare("SELECT id, directory, time_updated FROM session ORDER BY time_updated DESC, id")
        .map_err(|e| format!("this version of OpenCode saves its sessions in a form pithio does not know ({e})"))?;
    let rows = q
        .query_map([], |r| Ok(Session { id: r.get(0)?, folder: r.get(1)?, changed_ms: r.get(2)? }))
        .map_err(|e| e.to_string())?;
    Ok(rows.flatten().collect())
}

pub(super) fn read(path: &Path, id: &str, b: &mut Builder) -> Result<(), String> {
    let db = open(path)?;
    let unknown = |e| format!("this version of OpenCode saves its sessions in a form pithio does not know ({e})");
    let mut q = db
        .prepare(
            "SELECT m.data, p.data, p.time_created FROM part p JOIN message m ON m.id = p.message_id \
             WHERE p.session_id = ?1 ORDER BY m.time_created, m.id, p.id",
        )
        .map_err(unknown)?;
    let rows = q
        .query_map([id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?)))
        .map_err(|e| e.to_string())?;
    for (message, part, at) in rows.flatten() {
        let (Ok(m), Ok(p)) = (serde_json::from_str::<Value>(&message), serde_json::from_str::<Value>(&part)) else {
            continue;
        };
        let time = minute(&Value::from(at));
        match p["type"].as_str() {
            Some("compaction") => b.summary(),
            Some("text") if p["synthetic"] != true && p["ignored"] != true => {
                let who = match (m["role"].as_str(), m["summary"] == true) {
                    (_, true) => Who::Summary,
                    (Some("user"), _) => Who::User,
                    _ => Who::Agent,
                };
                b.add(&time, who, "", p["text"].as_str().unwrap_or("").to_string());
            }
            Some("tool") => {
                let call = p["callID"].as_str().unwrap_or("");
                let state = &p["state"];
                b.call(&time, call, p["tool"].as_str().unwrap_or("tool"), &state["input"]);
                let said = state["output"].as_str().or(state["error"].as_str()).unwrap_or("");
                b.result(&time, call, said.to_string());
            }
            _ => {}
        }
    }
    Ok(())
}
