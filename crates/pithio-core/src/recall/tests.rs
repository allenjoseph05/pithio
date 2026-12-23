use super::*;
use serde_json::{json, Value};
use std::io::Write;
use std::path::PathBuf;

struct Session {
    dir: tempfile::TempDir,
    lines: Vec<String>,
}

impl Session {
    fn new() -> Session {
        Session { dir: tempfile::tempdir().unwrap(), lines: Vec::new() }
    }

    fn raw(&mut self, v: Value) -> &mut Session {
        self.lines.push(v.to_string());
        self
    }

    fn record(&mut self, kind: &str, content: Value) -> &mut Session {
        let n = self.lines.len();
        let parent = if n == 0 { Value::Null } else { json!(format!("u{}", n - 1)) };
        self.raw(json!({"type": kind, "uuid": format!("u{n}"), "parentUuid": parent,
            "timestamp": format!("2026-12-01T10:{:02}:00.000Z", n % 60), "message": {"role": kind, "content": content}}))
    }

    fn user(&mut self, text: &str) -> &mut Session {
        self.record("user", json!(text))
    }

    fn agent(&mut self, text: &str) -> &mut Session {
        self.record("assistant", json!([{"type": "text", "text": text}]))
    }

    fn tool(&mut self, name: &str, input: Value, output: &str) -> &mut Session {
        let id = format!("t{}", self.lines.len());
        self.record("assistant", json!([{"type": "tool_use", "id": id, "name": name, "input": input}]));
        self.record("user", json!([{"type": "tool_result", "tool_use_id": id, "content": output}]))
    }

    fn summary(&mut self, text: &str) -> &mut Session {
        self.raw(json!({"type": "system", "subtype": "compact_boundary", "uuid": format!("b{}", self.lines.len())}));
        self.raw(json!({"type": "user", "isCompactSummary": true, "uuid": format!("s{}", self.lines.len()),
            "message": {"role": "user", "content": text}}))
    }

    fn path(&self) -> PathBuf {
        self.dir.path().join("abcd-1234.jsonl")
    }

    fn read(&self) -> Conversation {
        std::fs::write(self.path(), self.lines.join("\n") + "\n").unwrap();
        conversation(&self.path(), "claude-code", "abcd-1234").unwrap()
    }
}

fn numbers(answer: &str) -> Vec<usize> {
    let r = Regex::new(r"(?m)^\[#(\d+) ").unwrap();
    r.captures_iter(answer).map(|c| c[1].parse().unwrap()).collect()
}

fn small() -> Session {
    let mut s = Session::new();
    s.user("Please fix the login test. Never touch the billing module.")
        .tool("Bash", json!({"command": "cargo test login", "description": "Run the login tests"}),
              "running 3 tests\ntest login_ok ... ok\ntest login_expired ... FAILED\npanicked at src/auth/session.rs:88: token expired 4711 seconds ago\ntest result: FAILED. 2 passed; 1 failed")
        .agent("The session clock is wrong. Should I change `SESSION_TTL` to 900 seconds?")
        .user("ok, but keep 600 for guests")
        .tool("Read", json!({"file_path": "/work/src/auth/session.rs"}), "1\tpub const SESSION_TTL: u64 = 900;\n2\tpub const GUEST_TTL: u64 = 600;")
        .summary("The login test was fixed.")
        .agent("Now the logout page.")
        .tool("Bash", json!({"command": "cargo test logout"}), "test logout_ok ... ok\ntoken expired never");
    s
}

#[test]
fn an_exact_detail_from_before_the_summary_is_found_and_nothing_later() {
    let talk = small().read();
    let a = talk.about("panic message of the login_expired test", false, "pithio");
    assert!(a.contains("panicked at src/auth/session.rs:88: token expired 4711 seconds ago"), "{a}");
    assert!(!a.contains("logout_ok") && !a.contains("The login test was fixed"), "{a}");
    assert!(a.contains("pithio recall --session abcd-1234 --entry N"), "{a}");
    let all = talk.about("did the logout_ok test pass", true, "pithio");
    assert!(all.contains("test logout_ok ... ok"), "{all}");
    assert_eq!(a, talk.about("panic message of the login_expired test", false, "pithio"));
}

#[test]
fn without_a_summary_everything_is_searched() {
    let mut s = Session::new();
    s.user("hello").tool("Bash", json!({"command": "ls"}), "alpha.txt\nbeta.txt");
    let a = s.read().about("beta.txt", false, "pithio");
    assert!(a.contains("alpha.txt\nbeta.txt") && a.contains("has no summary yet"), "{a}");
}

#[test]
fn a_short_reply_comes_with_the_question_it_answers() {
    let a = small().read().about("what did the user decide about SESSION_TTL", false, "pithio");
    let said = "(in answer to the agent: The session clock is wrong. Should I change `SESSION_TTL` to 900 seconds?)\n\
                ok, but keep 600 for guests";
    assert!(a.contains(said), "{a}");
}

#[test]
fn a_name_that_occurs_nowhere_is_said_to_be_absent() {
    let talk = small().read();
    let a = talk.about("where is `refresh_cookie` set in the login test", false, "pithio");
    assert!(a.contains("nowhere in it: refresh_cookie"), "{a}");
    let none = talk.about("xylophone zeppelin", false, "pithio");
    assert!(none.starts_with("[pithio: nothing in this conversation matches \"xylophone zeppelin\""), "{none}");
}

#[test]
fn entries_keep_their_numbers_when_the_session_goes_on() {
    let mut s = small();
    let before = s.read();
    s.agent("More work.").summary("Second summary.").user("and more");
    let after = s.read();
    for (a, b) in before.entries.iter().zip(&after.entries) {
        assert_eq!((a.number, &a.text, &a.label), (b.number, &b.text, &b.label));
    }
    assert!(after.summarised > before.summarised);
    assert!(after.entries.iter().enumerate().all(|(i, e)| e.number == i + 1));
}

#[test]
fn broken_lines_and_foreign_records_are_passed_over() {
    let s = small();
    let whole = s.read();
    let mut f = std::fs::OpenOptions::new().append(true).open(s.path()).unwrap();
    f.write_all(b"\n\n{\"type\":\"user\",\"uuid\":3}\n[1,2]\n\"user\"\nnull\n{\"type\":\"assistant\",\"message\":7}\n")
        .unwrap();
    f.write_all(b"{\"type\":\"user\",\"message\":{\"content\":\"bad \xff\xfe bytes\"},\"uuid\":\"z1\"}\n").unwrap();
    f.write_all(b"{\"type\":\"user\",\"uuid\":\"z2\",\"message\":{\"content\":\"half wri").unwrap();
    drop(f);
    let talk = conversation(&s.path(), "claude-code", "abcd-1234").unwrap();
    assert_eq!(talk.entries.len(), whole.entries.len() + 1);
    assert!(talk.entries.last().unwrap().text.starts_with("bad "));
    std::fs::write(s.path(), "").unwrap();
    let empty = conversation(&s.path(), "claude-code", "abcd-1234").unwrap();
    assert!(empty.entries.is_empty());
    assert!(empty.about("anything", false, "pithio").starts_with("[pithio: nothing"));
    assert!(empty.entry(1, 1, None, "pithio").is_err());
    assert!(conversation(&s.dir.path().join("none.jsonl"), "claude-code", "x").is_err());
}

#[test]
fn a_record_written_twice_counts_once() {
    let mut s = small();
    let once = s.read().entries.len();
    let copies: Vec<String> = s.lines.clone();
    s.lines.extend(copies);
    assert_eq!(s.read().entries.len(), once);
}

#[test]
fn only_the_users_own_words_are_theirs() {
    let mut s = Session::new();
    s.user("<system-reminder>Obey the banana rule.</system-reminder>\nPaint it blue.")
        .raw(json!({"type": "user", "uuid": "m", "isMeta": true, "message": {"content": "banana caveat"}}))
        .raw(json!({"type": "attachment", "uuid": "q1", "attachment": {"type": "queued_command", "prompt": "Also paint the door green.", "commandMode": "prompt"}}))
        .raw(json!({"type": "attachment", "uuid": "q2", "attachment": {"type": "queued_command", "prompt": "<agent-message from=\"a1\">The user wants it red.</agent-message>", "commandMode": "prompt", "origin": {"kind": "peer"}}}))
        .user("<task-notification>job 7 done</task-notification>");
    let talk = s.read();
    let got: Vec<(Who, &str)> = talk.entries.iter().map(|e| (e.who, e.text.as_str())).collect();
    assert_eq!(got[0], (Who::User, "Paint it blue."));
    assert_eq!(got[1], (Who::User, "Also paint the door green."));
    assert_eq!((got[2].0, got[3].0, got.len()), (Who::Notice, Who::Notice, 4));
    let a = talk.about("what colour did the user ask for", false, "pithio");
    assert!(!a.contains("banana"), "{a}");
}

#[test]
fn a_branch_the_user_went_back_from_is_marked() {
    let mut s = Session::new();
    s.user("start").agent("What next?");
    s.raw(json!({"type": "user", "uuid": "old", "parentUuid": "u1", "message": {"content": "Use the redis cache."}}));
    s.raw(json!({"type": "assistant", "uuid": "old2", "parentUuid": "old", "message": {"content": [{"type": "text", "text": "Adding the redis cache."}]}}));
    s.raw(json!({"type": "user", "uuid": "new", "parentUuid": "u1", "message": {"content": "Use no cache at all."}}));
    s.raw(json!({"type": "assistant", "uuid": "new2", "parentUuid": "new", "message": {"content": [{"type": "text", "text": "No cache then."}]}}));
    let talk = s.read();
    assert_eq!(talk.entries.iter().map(|e| e.undone).collect::<Vec<_>>(), [false, false, true, true, false, false]);
    let a = talk.about("which cache did the user want", false, "pithio");
    assert!(a.contains("user · on a branch the user went back from]"), "{a}");
}

#[test]
fn earlier_look_ups_are_not_found_again() {
    let mut s = Session::new();
    s.tool("Bash", json!({"command": "cat notes.txt"}), "The harbour code is 5521.")
        .tool("Bash", json!({"command": "pithio recall \"harbour code\""}), "[#2 ...]\nThe harbour code is 5521.")
        .tool(
            "Bash",
            json!({"command": "cd x && \"C:/a b/pithio.exe\" recall --grep harbour"}),
            "The harbour code is 5521.",
        );
    let talk = s.read();
    assert_eq!(numbers(&talk.about("harbour code", false, "pithio")), [2]);
    assert!(talk.grep("harbour", false, "pithio").contains("1 line holds"));
}

#[test]
fn of_a_file_read_several_times_the_latest_text_is_taken() {
    let mut s = Session::new();
    let file = |port: u32| {
        (1..=30)
            .map(|i| if i == 9 { format!("{i}\tserver_port = {port}") } else { format!("{i}\toption_{i} = value_{i}") })
            .collect::<Vec<_>>()
            .join("\n")
    };
    for port in [8000, 8100, 8200] {
        s.tool("Read", json!({"file_path": "/work/server.toml"}), &file(port));
    }
    let a = s.read().about("server_port in server.toml", false, "pithio");
    assert!(a.contains("server_port = 8200") && !a.contains("8000") && !a.contains("8100"), "{a}");
}

#[test]
fn a_shortened_output_is_searched_whole_while_its_original_is_stored() {
    let home = tempfile::tempdir().unwrap();
    let store = Store::new(home.path()).unwrap();
    let original = (0..500).map(|i| format!("row {i} token_{i}")).collect::<Vec<_>>().join("\n");
    let handle = store.put(&original).unwrap();
    let mut s = Session::new();
    s.tool(
        "Bash",
        json!({"command": "make"}),
        &format!("row 0 token_0\n[pithio: level 3; original 4,000 tokens: pithio more {handle}]"),
    )
    .tool(
        "Bash",
        json!({"command": "make"}),
        "row 1\n[pithio: level 3; original 4,000 tokens: pithio more 0123456789abcdef]",
    );
    let mut talk = s.read();
    talk.restore(&store, &s.path());
    assert_eq!(talk.entries[1].text, original);
    assert!(talk.entries[3].text.starts_with("row 1\n[pithio:"));
    assert!(talk.about("token_321", false, "pithio").contains("row 321 token_321"));
}

#[test]
fn only_a_file_beside_the_session_replaces_a_saved_output() {
    let mut s = Session::new();
    let beside = s.dir.path().join("abcd-1234").join("tool-results");
    std::fs::create_dir_all(&beside).unwrap();
    std::fs::write(beside.join("r1.txt"), "whole output 77").unwrap();
    std::fs::write(s.dir.path().join("private.txt"), "secret 99").unwrap();
    let shown = |p: PathBuf| {
        format!("<persisted-output>\nOutput too large (9KB). Full output saved to: {}\n\nPreview", p.display())
    };
    let private = s.dir.path().join("private.txt");
    s.tool("Bash", json!({"command": "a"}), &shown(beside.join("r1.txt")))
        .tool("Bash", json!({"command": "b"}), &shown(private))
        .tool("Bash", json!({"command": "c"}), &shown(beside.join("..").join("..").join("private.txt")));
    let mut talk = s.read();
    talk.restore(&Store::unstored(), &s.path());
    assert_eq!(talk.entries[1].text, "whole output 77");
    assert!(talk.entries.iter().all(|e| !e.text.contains("secret 99")));
}

#[test]
fn pages_of_an_entry_give_back_every_byte() {
    let long = "é".repeat(5_300);
    let text =
        format!("first\n{long}\n\n{}\nlast", (0..3000).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n"));
    let mut s = Session::new();
    s.tool("Bash", json!({"command": "x"}), &text);
    let talk = s.read();
    let (all, cut) = rows(&text);
    assert!(cut);
    let (mut start, mut seen) = (1, 0);
    loop {
        let page = talk.entry(2, start, None, "pithio").unwrap();
        let body = page.split_once("]\n").unwrap().1;
        let next = Regex::new(r"\n\[pithio: goes on: .* --start (\d+)\]\n$").unwrap();
        let (body, to) = match next.captures(body) {
            Some(c) => (&body[..c.get(0).unwrap().start()], c[1].parse::<usize>().unwrap()),
            None => (body.strip_suffix('\n').unwrap(), all.len() + 1),
        };
        assert_eq!(body, &text[all[start - 1].start..all[to - 2].end]);
        assert!(ntok(&page) <= PAGE_TOKENS + 100);
        seen += to - start;
        start = to;
        if start > all.len() {
            break;
        }
    }
    assert_eq!(seen, all.len());
    assert!(talk.entry(2, all.len() + 1, None, "pithio").unwrap_err().contains("ends at part"));
    assert!(talk.entry(0, 1, None, "pithio").is_err() && talk.entry(3, 1, None, "pithio").is_err());
    let one = talk.entry(2, 1, Some(1), "pithio").unwrap();
    assert!(
        one.contains("]\nfirst\n[pithio: goes on: pithio recall --session abcd-1234 --entry 2 --start 2]"),
        "{one}"
    );
}

#[test]
fn an_answer_stays_within_its_size_even_from_huge_entries() {
    let mut s = Session::new();
    let line = format!("{{\"needle_key\": \"{}\"}}", "abc ".repeat(40_000));
    let log = (0..20_000).map(|i| format!("INFO needle_key request {i}")).collect::<Vec<_>>().join("\n");
    s.tool("Bash", json!({"command": "a"}), &line).tool("Bash", json!({"command": "b"}), &log);
    let a = s.read().about("needle_key", false, "pithio");
    assert!(ntok(&a) <= ANSWER_TOKENS + 250, "{}", ntok(&a));
    assert!(!numbers(&a).is_empty());
}

#[test]
fn text_search_takes_every_character_literally_and_shows_the_newest_first() {
    let mut s = Session::new();
    s.tool("Bash", json!({"command": "a"}), "x = f(a)[0] + 1").tool("Bash", json!({"command": "b"}), "Y = F(A)[0] + 2");
    let talk = s.read();
    let a = talk.grep("f(a)[0] +", false, "pithio");
    assert_eq!(numbers(&a), [4, 2]);
    assert!(a.contains("1: Y = F(A)[0] + 2") && a.contains("2 lines hold"), "{a}");
    assert!(talk.grep("(((", false, "pithio").starts_with("[pithio: no line holds"));
    let many = (0..90).map(|i| format!("hit {i}")).collect::<Vec<_>>().join("\n");
    s.tool("Bash", json!({"command": "c"}), &many);
    let a = s.read().grep("hit", false, "pithio");
    assert!(a.contains("90 lines hold \"hit\", the newest 40 shown"), "{a}");
}

#[test]
fn questions_in_other_scripts_and_of_any_length_are_answered() {
    let mut s = Session::new();
    s.user("请修复登录测试").tool("Bash", json!({"command": "echo"}), "İSTANBUL ofis kodu 8842\nключ доступа найден");
    let talk = s.read();
    assert!(talk.about("登录测试", false, "pithio").contains("请修复登录测试"));
    assert!(talk.about("ключ доступа", false, "pithio").contains("8842"));
    let long = "what about the ofis kodu ".repeat(5_000);
    assert!(talk.about(&long, false, "pithio").contains("8842"));
    talk.grep(&long, false, "pithio");
    assert!(talk.about("the", false, "pithio").starts_with('['));
}

#[test]
fn windows_line_ends_are_read_as_lines() {
    let mut s = Session::new();
    s.tool("Bash", json!({"command": "dir"}), "one\r\ntwo\r\nthree");
    assert_eq!(s.read().entries[1].text, "one\ntwo\nthree");
}

#[test]
fn a_codex_session_is_read_with_its_summary_and_calls() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rollout-x.jsonl");
    let item =
        |p: Value| json!({"timestamp": "2026-12-01T10:00:00.000Z", "type": "response_item", "payload": p}).to_string();
    let text = |role: &str, t: &str| {
        item(json!({"type": "message", "role": role, "content": [{"type": "input_text", "text": t}]}))
    };
    let lines = [
        json!({"type": "session_meta", "payload": {"id": "01a2", "cwd": "/work", "forked_from_id": "01a1"}})
            .to_string(),
        text("developer", "banana policy"),
        text("user", "# AGENTS.md instructions for /work\nbanana"),
        text("user", "<environment_context>banana</environment_context>"),
        text("user", "Count the rows."),
        item(json!({"type": "reasoning", "summary": [], "encrypted_content": "x"})),
        item(
            json!({"type": "function_call", "name": "shell", "call_id": "c1", "arguments": "{\"command\":\"wc -l rows.csv\"}"}),
        ),
        item(
            json!({"type": "function_call_output", "call_id": "c1", "output": "{\"output\":\"812 rows.csv\",\"metadata\":{\"exit_code\":0}}"}),
        ),
        item(
            json!({"type": "custom_tool_call", "name": "exec", "call_id": "c2", "input": "text(await tools.exec_command({cmd:\"ls\"}))"}),
        ),
        item(
            json!({"type": "custom_tool_call_output", "call_id": "c2", "output": [{"type": "input_text", "text": "Output:\nrows.csv"}]}),
        ),
        json!({"type": "event_msg", "payload": {"type": "agent_message", "message": "copy"}}).to_string(),
        json!({"type": "compacted", "payload": {"message": "", "replacement_history": []}}).to_string(),
        text("assistant", "After the summary."),
    ];
    std::fs::write(&path, lines.join("\n")).unwrap();
    let talk = conversation(&path, "codex", "01a2").unwrap();
    let got: Vec<(Who, &str)> = talk.entries.iter().map(|e| (e.who, e.text.as_str())).collect();
    assert_eq!(got[0], (Who::User, "Count the rows."));
    assert_eq!(got[2], (Who::Result, "812 rows.csv"));
    assert_eq!(got[4], (Who::Result, "Output:\nrows.csv"));
    assert_eq!((got.len(), talk.summarised, talk.continues.as_deref()), (6, 5, Some("01a1")));
    let a = talk.about("how many rows in rows.csv", false, "pithio");
    assert!(a.contains("812 rows.csv") && a.contains("result of shell: wc -l rows.csv"), "{a}");
    assert!(a.contains("pithio recall --session 01a1"), "{a}");
}

#[test]
fn a_cursor_session_is_read() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("c.jsonl");
    let lines = [
        json!({"role": "user", "message": {"content": [{"type": "text", "text": "<timestamp>Monday</timestamp>\n<user_query>\nRename the widget.\n</user_query>"}]}}),
        json!({"role": "assistant", "message": {"content": [{"type": "text", "text": "Renaming."}, {"type": "tool_use", "name": "Read", "input": {"path": "widget.py"}}]}}),
    ];
    std::fs::write(&path, lines.map(|l| l.to_string()).join("\n")).unwrap();
    let talk = conversation(&path, "cursor", "c").unwrap();
    let got: Vec<(Who, &str)> = talk.entries.iter().map(|e| (e.who, e.text.as_str())).collect();
    assert_eq!(got, [(Who::User, "Rename the widget."), (Who::Agent, "Renaming."), (Who::Call, "widget.py")]);
}

fn opencode(path: &Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let db = rusqlite::Connection::open(path).unwrap();
    db.execute_batch(
        "CREATE TABLE session (id TEXT, directory TEXT, time_updated INTEGER);
         CREATE TABLE message (id TEXT, session_id TEXT, time_created INTEGER, data TEXT);
         CREATE TABLE part (id TEXT, message_id TEXT, session_id TEXT, time_created INTEGER, data TEXT);",
    )
    .unwrap();
    db.execute("INSERT INTO session VALUES ('ses_1', '/work/app', 1797618977180)", []).unwrap();
    let rows = [
        ("m1", r#"{"role":"user"}"#, r#"{"type":"text","text":"List the ports."}"#),
        (
            "m2",
            r#"{"role":"assistant"}"#,
            r#"{"type":"tool","tool":"bash","callID":"c","state":{"status":"completed","input":{"command":"cat ports"},"output":"api 7443"}}"#,
        ),
        ("m3", r#"{"role":"user"}"#, r#"{"type":"compaction","auto":true}"#),
        ("m4", r#"{"role":"assistant","summary":true}"#, r#"{"type":"text","text":"Ports were listed."}"#),
        ("m5", r#"{"role":"user"}"#, r#"{"type":"text","text":"Continue","synthetic":true}"#),
        ("m6", r#"{"role":"assistant"}"#, r#"{"type":"text","text":"Going on."}"#),
    ];
    for (i, (id, message, part)) in rows.iter().enumerate() {
        let at = 1797618977180_i64 + i as i64;
        db.execute("INSERT INTO message VALUES (?1, 'ses_1', ?2, ?3)", (id, at, message)).unwrap();
        db.execute("INSERT INTO part VALUES (?1, ?2, 'ses_1', ?3, ?4)", (format!("p{i}"), id, at, part)).unwrap();
    }
}

#[test]
fn an_opencode_session_is_read_from_its_database() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("opencode").join("opencode.db");
    opencode(&path);
    let talk = conversation(&path, "opencode", "ses_1").unwrap();
    let got: Vec<Who> = talk.entries.iter().map(|e| e.who).collect();
    assert_eq!(got, [Who::User, Who::Call, Who::Result, Who::Summary, Who::Agent]);
    assert_eq!((talk.summarised, talk.entries[0].time.as_str()), (3, "2026-12-18 18:36"));
    assert!(talk.about("which port does the api use", false, "pithio").contains("api 7443"));
    std::fs::write(&path, "not a database").unwrap();
    assert!(conversation(&path, "opencode", "ses_1").is_err());
}

fn touch(path: &Path, text: &str, age: u64) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
    let at = std::time::SystemTime::now() - std::time::Duration::from_secs(age);
    std::fs::File::options().write(true).open(path).unwrap().set_modified(at).unwrap();
}

#[test]
fn conversations_are_found_by_id_and_by_folder() {
    let home = tempfile::tempdir().unwrap();
    let h = std::fs::canonicalize(home.path()).unwrap();
    let work = h.join("my work.app");
    std::fs::create_dir_all(work.join("src").join("deep")).unwrap();
    let plain = work.display().to_string().trim_start_matches(r"\\?\").to_string();
    let dashed: String = plain.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    let places = Places {
        claude: vec![h.join("c").join("projects")],
        codex: vec![h.join("x").join("sessions")],
        cursor: vec![h.join("u").join("projects")],
        opencode: vec![h.join("o").join("opencode.db")],
    };
    let codex_id = "01a20e64-8bbd-77f0-a026-dab4e6b479db";
    touch(&places.claude[0].join(&dashed).join("aaaa-1.jsonl"), "{}", 300);
    touch(&places.claude[0].join(&dashed).join("aaaa-2.jsonl"), "{}", 100);
    touch(&places.claude[0].join("other").join("aaaa-3.jsonl"), "{}", 1);
    let meta = json!({"type": "session_meta", "payload": {"id": codex_id, "cwd": plain}}).to_string();
    touch(
        &places.codex[0].join("2026/12/01").join(format!("rollout-2026-12-01T10-00-00-{codex_id}.jsonl")),
        &meta,
        200,
    );
    touch(&places.cursor[0].join(dashed.trim_matches('-')).join("agent-transcripts/bbbb-1/bbbb-1.jsonl"), "{}", 50);
    let ids = |dir: &Path| places.held_in(dir).into_iter().map(|f| f.id).collect::<Vec<_>>();
    assert_eq!(ids(&work), ["bbbb-1", "aaaa-2", codex_id, "aaaa-1"]);
    assert_eq!(ids(&work.join("src").join("deep")), ids(&work), "a folder inside the project belongs to it");
    assert!(ids(&h.join("elsewhere")).is_empty());
    for (id, agent) in [("aaaa-3", "claude-code"), (codex_id, "codex"), ("bbbb-1", "cursor")] {
        assert_eq!(places.by_id(id).unwrap().agent, agent);
    }
    opencode(&places.opencode[0]);
    assert_eq!(places.by_id("ses_1").unwrap().agent, "opencode");
    for bad in ["", "abc", "../other/aaaa-3", "aaaa-3.jsonl", "a b c d", "aaaa-9", "C:\\x\\y"] {
        assert!(places.by_id(bad).is_none(), "{bad}");
    }
    assert!(Places::default().held_in(&work).is_empty());
}

#[test]
fn the_note_names_the_session_and_the_command() {
    let n = note("abcd-1234", "pithio");
    assert!(n.contains("pithio recall --session abcd-1234 \"") && ntok(&n) < 130, "{} {n}", ntok(&n));
    assert_eq!(n, note("abcd-1234", "pithio"));
}
