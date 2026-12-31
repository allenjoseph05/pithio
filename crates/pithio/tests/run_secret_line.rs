use std::path::Path;
use std::process::{Command, Output};

const SECRET: &str = "k8Jq2mZx91LpQwRt7Vb3";

fn pithio(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_pithio")).env("PITHIO_HOME", home).args(args).output().unwrap()
}

fn printed_by_run(home: &Path, file: &Path) -> String {
    let file = file.to_str().unwrap();
    let print = if cfg!(windows) { &["cmd", "/C", "type", file][..] } else { &["cat", file] };
    let out = pithio(home, &[&["run", "--"], print].concat());
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

fn stored_files(dir: &Path) -> Vec<String> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        if entry.path().is_dir() {
            found.extend(stored_files(&entry.path()));
        } else {
            found.push(String::from_utf8_lossy(&std::fs::read(entry.path()).unwrap()).into_owned());
        }
    }
    found
}

#[test]
fn a_log_with_one_secret_looking_line_is_shortened_by_run_and_the_line_is_never_stored() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let mut lines: Vec<String> = (0..900)
        .map(|i| format!("2026-12-01 10:{:02}:{:02} INFO request served id={i} status=200", i / 60, i % 60))
        .collect();
    let secret_line = format!("2026-12-01 10:07:30 INFO session opened, auth token: {SECRET}");
    lines.insert(450, secret_line.clone());
    let log = lines.join("\n") + "\n";
    let file = dir.path().join("server.log");
    std::fs::write(&file, &log).unwrap();

    let view = printed_by_run(&home, &file);
    assert!(view.len() * 4 < log.len(), "{} of {} bytes", view.len(), log.len());
    assert!(view.contains(&secret_line), "{view}");

    let handle =
        view.split("more ").filter_map(|rest| rest.get(..16)).find(|h| h.bytes().all(|b| b.is_ascii_hexdigit()));
    let more = pithio(&home, &["more", handle.unwrap_or_else(|| panic!("no handle in {view}")), "--grep", "id=700 "]);
    assert!(String::from_utf8_lossy(&more.stdout).contains(&lines[701]), "{more:?}");

    let stored = stored_files(&home);
    assert!(stored.iter().any(|text| text.contains(&lines[701])), "the copy without the line is stored");
    assert!(stored.iter().all(|text| !text.contains(SECRET)), "the line is not stored");
}
