//! Where each agent saves its conversations, and which one is meant.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const NEWEST: usize = 300;

/// The folders and files agents save conversations in.
#[derive(Clone, Debug, Default)]
pub struct Places {
    /// Claude Code's `projects` folders.
    pub claude: Vec<PathBuf>,
    /// Codex's `sessions` and `archived_sessions` folders.
    pub codex: Vec<PathBuf>,
    /// Cursor's `projects` folders.
    pub cursor: Vec<PathBuf>,
    /// OpenCode's databases.
    pub opencode: Vec<PathBuf>,
}

/// One saved conversation, not read yet.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub agent: &'static str,
    pub id: String,
    pub path: PathBuf,
    pub modified: SystemTime,
}

fn entries(dir: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
    out.sort();
    out
}

fn found(agent: &'static str, id: &str, path: PathBuf) -> Option<Found> {
    let modified = std::fs::metadata(&path).ok().filter(|m| m.is_file())?.modified().unwrap_or(UNIX_EPOCH);
    Some(Found { agent, id: id.to_string(), path, modified })
}

/// Whether `id` can be a session id: letters, digits, `-` and `_` only, so never a path or part of a command.
pub fn is_id(id: &str) -> bool {
    (4..=128).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn session_files(dir: &Path, out: &mut Vec<PathBuf>, depth: usize) {
    for p in entries(dir) {
        if p.extension().is_some_and(|x| x == "jsonl") {
            out.push(p);
        } else if depth > 0 && p.is_dir() {
            session_files(&p, out, depth - 1);
        }
    }
}

fn plain(dir: &Path) -> String {
    let full = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let s = full.display().to_string();
    s.strip_prefix(r"\\?\").unwrap_or(&s).trim_end_matches(['/', '\\']).to_string()
}

fn same_folder(a: &str, b: &str) -> bool {
    let norm = |s: &str| {
        let s = s.replace('\\', "/");
        let s = s.trim_end_matches('/').to_string();
        if cfg!(windows) {
            s.to_lowercase()
        } else {
            s
        }
    };
    norm(a) == norm(b)
}

fn dashed(folder: &str) -> String {
    folder.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect()
}

fn codex_id(path: &Path) -> Option<String> {
    let stem = path.file_stem()?.to_str()?;
    let from = stem.len().checked_sub(36)?;
    stem.get(from..).filter(|id| is_id(id)).map(String::from)
}

fn codex_folder(path: &Path) -> Option<String> {
    let mut line = String::new();
    BufReader::new(std::fs::File::open(path).ok()?).read_line(&mut line).ok()?;
    let first: serde_json::Value = serde_json::from_str(&line).ok()?;
    first["payload"]["cwd"].as_str().map(String::from)
}

impl Places {
    /// The places on this computer, as the agents' own settings give them.
    pub fn of_this_computer() -> Places {
        let var = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
        let home = var("USERPROFILE").or_else(|| var("HOME")).unwrap_or_else(|| ".".into());
        let codex = var("CODEX_HOME").unwrap_or_else(|| home.join(".codex"));
        let data = var("XDG_DATA_HOME").unwrap_or_else(|| home.join(".local").join("share"));
        let claude = match var("CLAUDE_CONFIG_DIR") {
            Some(dir) => vec![dir.join("projects")],
            None => vec![home.join(".claude").join("projects"), home.join(".config").join("claude").join("projects")],
        };
        Places {
            claude,
            codex: vec![codex.join("sessions"), codex.join("archived_sessions")],
            cursor: vec![home.join(".cursor").join("projects")],
            opencode: vec![data.join("opencode").join("opencode.db")],
        }
    }

    /// The conversation with this id, whichever agent saved it. An id is a name, never a path.
    pub fn by_id(&self, id: &str) -> Option<Found> {
        if !is_id(id) {
            return None;
        }
        let file = format!("{id}.jsonl");
        for project in self.claude.iter().flat_map(|d| entries(d)) {
            if let Some(f) = found("claude-code", id, project.join(&file)) {
                return Some(f);
            }
        }
        for project in self.cursor.iter().flat_map(|d| entries(d)) {
            if let Some(f) = found("cursor", id, project.join("agent-transcripts").join(id).join(&file)) {
                return Some(f);
            }
        }
        let mut files = Vec::new();
        self.codex.iter().for_each(|d| session_files(d, &mut files, 3));
        if let Some(path) = files.into_iter().rev().find(|p| codex_id(p).as_deref() == Some(id)) {
            return found("codex", id, path);
        }
        self.opencode
            .iter()
            .find(|db| super::opencode::sessions(db).is_ok_and(|all| all.iter().any(|s| s.0 == id)))
            .and_then(|db| found("opencode", id, db.clone()))
    }

    /// The conversations held in `dir`, or in the nearest folder above it that has any, newest first.
    pub fn held_in(&self, dir: &Path) -> Vec<Found> {
        let start = PathBuf::from(plain(dir));
        let mut codex = Vec::new();
        self.codex.iter().for_each(|d| session_files(d, &mut codex, 3));
        codex.sort_by(|a, b| b.file_name().cmp(&a.file_name()));
        codex.truncate(NEWEST);
        let codex: Vec<(PathBuf, String)> =
            codex.into_iter().filter_map(|p| codex_folder(&p).map(|c| (p, c))).collect();
        let opencode: Vec<(&PathBuf, Vec<(String, String, i64)>)> =
            self.opencode.iter().filter_map(|db| super::opencode::sessions(db).ok().map(|s| (db, s))).collect();
        for folder in start.ancestors().filter(|a| a.parent().is_some() || *a == start) {
            let folder = folder.display().to_string();
            let name = dashed(&folder);
            let mut out = Vec::new();
            for project in self.claude.iter().flat_map(|d| entries(d)) {
                if !project.file_name().and_then(|n| n.to_str()).is_some_and(|n| same_folder(n, &name)) {
                    continue;
                }
                for p in entries(&project).into_iter().filter(|p| p.extension().is_some_and(|x| x == "jsonl")) {
                    let id = p.file_stem().and_then(|s| s.to_str()).unwrap_or("").to_string();
                    out.extend(found("claude-code", &id, p));
                }
            }
            for project in self.cursor.iter().flat_map(|d| entries(d)) {
                let named = project.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if !same_folder(&joined(named), &joined(&name)) {
                    continue;
                }
                for talk in entries(&project.join("agent-transcripts")) {
                    let id = talk.file_name().and_then(|s| s.to_str()).unwrap_or("").to_string();
                    out.extend(found("cursor", &id, talk.join(format!("{id}.jsonl"))));
                }
            }
            for (p, _) in codex.iter().filter(|(_, cwd)| same_folder(cwd, &folder)) {
                out.extend(codex_id(p).and_then(|id| found("codex", &id, p.clone())));
            }
            for (db, all) in &opencode {
                for (id, _, at) in all.iter().filter(|s| same_folder(&s.1, &folder)) {
                    let modified = UNIX_EPOCH + Duration::from_millis(u64::try_from(*at).unwrap_or(0));
                    out.push(Found { agent: "opencode", id: id.clone(), path: db.to_path_buf(), modified });
                }
            }
            if !out.is_empty() {
                out.sort_by(|a, b| b.modified.cmp(&a.modified).then_with(|| a.id.cmp(&b.id)));
                return out;
            }
        }
        Vec::new()
    }
}

fn joined(name: &str) -> String {
    name.split('-').filter(|p| !p.is_empty()).collect::<Vec<_>>().join("-")
}
