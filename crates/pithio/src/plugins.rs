//! Agents reached through a plugin file or a rules file instead of a command hook: `pithio init --agent NAME` writes
//! the file, `pithio uninstall --agent NAME` removes it. Plugins hand every tool result to `pithio filter`, so they
//! shorten file reads, searches and web pages as well as shell output.

use crate::cli;
use std::path::{Path, PathBuf};

const PI_EXTENSION: &str = r#"// pithio: shortens long tool results before the model reads them; the full output stays on this machine and the
import { spawnSync } from "node:child_process";

const PITHIO = __PITHIO__;
const AGENT = __AGENT__;
let lastRequest = "";

export default function (pi) {
  pi.on("input", async (event) => {
    if (event && event.source !== "extension" && typeof event.text === "string" && event.text.trim()) lastRequest = event.text;
  });
  pi.on("tool_result", async (event) => {
    if (event.isError || !Array.isArray(event.content) || event.content.length === 0) return;
    if (!event.content.every((b) => b && b.type === "text" && typeof b.text === "string")) return;
    const text = event.content.map((b) => b.text).join("\n");
    if (text.length < 1200) return;
    const args = ["filter", "--agent", AGENT, "--tool", String(event.toolName || "tool")];
    const input = event.input || {};
    if (typeof input.command === "string") args.push("--command", input.command);
    else if (typeof input.path === "string") args.push("--command", "cat " + input.path);
    if (lastRequest) args.push("--focus", lastRequest.slice(0, 1000));
    const r = spawnSync(PITHIO, args, { input: text, encoding: "utf8", maxBuffer: 128 * 1024 * 1024, timeout: 30000, windowsHide: true });
    if (r.error || r.status !== 0 || typeof r.stdout !== "string" || r.stdout.length === 0 || r.stdout === text) return;
    return { content: [{ type: "text", text: r.stdout }] };
  });
}
"#;

const OPENCODE_PLUGIN: &str = r#"// pithio: shortens long tool results before the model reads them; the full output stays on this machine and the
import { spawnSync } from "node:child_process";

const PITHIO = __PITHIO__;

function shorten(tool, input, text) {
  if (typeof text !== "string" || text.length < 1200) return null;
  const args = ["filter", "--agent", "opencode", "--tool", String(tool || "tool")];
  if (input && typeof input.command === "string") args.push("--command", input.command);
  else if (input && typeof input.filePath === "string") args.push("--command", "cat " + input.filePath);
  const r = spawnSync(PITHIO, args, { input: text, encoding: "utf8", maxBuffer: 128 * 1024 * 1024, timeout: 30000, windowsHide: true });
  if (r.error || r.status !== 0 || typeof r.stdout !== "string" || r.stdout.length === 0 || r.stdout === text) return null;
  return r.stdout;
}

export default {
  id: "pithio",
  async setup(ctx) {
    await ctx.tool.hook("execute.after", (event) => {
      if (event.status !== "completed" || !event.result) return;
      const c = event.result.content;
      if (typeof c === "string") {
        const s = shorten(event.tool, event.input, c);
        if (s) event.result = { ...event.result, content: s };
      } else if (Array.isArray(c) && c.length > 0 && c.every((b) => b && b.type === "text" && typeof b.text === "string")) {
        const s = shorten(event.tool, event.input, c.map((b) => b.text).join("\n"));
        if (s) event.result = { ...event.result, content: [{ type: "text", text: s }] };
      }
    });
  },
  async server() {
    return {
      "shell.env": async (input, output) => {
        if (input && input.sessionID && output && output.env) output.env.PITHIO_SESSION_ID = input.sessionID;
      },
      "experimental.session.compacting": async (input, output) => {
        if (!input || !input.sessionID || !output || !Array.isArray(output.context)) return;
        const r = spawnSync(PITHIO, ["recall-note", input.sessionID], { encoding: "utf8", timeout: 10000, windowsHide: true });
        if (r.status === 0 && r.stdout) output.context.push(r.stdout);
      },
      "tool.execute.after": async (input, output) => {
        if (!output || typeof output.output !== "string") return;
        const s = shorten(input && input.tool, input && input.args, output.output);
        if (s) output.output = s;
      },
    };
  },
};
"#;

const HERMES_PLUGIN: &str = r##""""pithio: shortens long tool results before the model reads them; the full output stays on this machine and the
note in each shortened result says how to fetch any part of it. Written by `pithio init`; remove it with
`pithio uninstall --agent hermes` (or delete this folder)."""
import subprocess

PITHIO = __PITHIO__


def _shorten(tool_name=None, args=None, result=None, **kwargs):
    if not isinstance(result, str) or len(result) < 1200:
        return None
    cmd = [PITHIO, "filter", "--agent", "hermes", "--tool", str(tool_name or "tool")]
    if isinstance(args, dict) and isinstance(args.get("command"), str):
        cmd += ["--command", args["command"]]
    try:
        # bytes, not text mode: text mode on Windows would turn every line ending into CRLF on the way in
        r = subprocess.run(cmd, input=result.encode("utf-8"), capture_output=True, timeout=30)
        out = r.stdout.decode("utf-8")
    except Exception:
        return None
    if r.returncode != 0 or not out or out == result:
        return None
    return out


def register(ctx):
    ctx.register_hook("transform_tool_result", _shorten)
"##;

const HERMES_MANIFEST: &str =
    "name: pithio\nversion: \"1.0\"\ndescription: Shortens long tool results; the full output stays on this machine.\n\
provides_hooks: [transform_tool_result]\n";

/// Agents that read a rules file: (name, project-relative path).
pub const RULES_FILES: &[(&str, &str)] = &[
    ("windsurf", ".windsurfrules"),
    ("cline", ".clinerules/pithio.md"),
    ("roo", ".roo/rules/pithio.md"),
    ("kilocode", ".kilocode/rules/pithio.md"),
    ("antigravity", ".agents/rules/pithio.md"),
    ("kimi", "AGENTS.md"),
    ("continue", ".continue/rules/pithio.md"),
    ("aider", "CONVENTIONS.md"),
    ("goose", ".goosehints"),
    ("agents-md", "AGENTS.md"),
];

const BEGIN: &str = "<!-- pithio:begin -->";
const END: &str = "<!-- pithio:end -->";

fn home_dir() -> PathBuf {
    PathBuf::from(std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")).unwrap_or_else(|_| ".".into()))
}

fn target(agent: &str, project: Option<&Path>) -> Option<(PathBuf, bool)> {
    match (agent, project) {
        ("pi", None) => Some((home_dir().join(".pi").join("agent").join("extensions").join("pithio.ts"), true)),
        ("pi", Some(p)) => Some((p.join(".pi").join("extensions").join("pithio.ts"), true)),
        ("omp", None) => Some((home_dir().join(".omp").join("agent").join("extensions").join("pithio.ts"), true)),
        ("omp", Some(p)) => Some((p.join(".omp").join("extensions").join("pithio.ts"), true)),
        ("hermes", _) => Some((home_dir().join(".hermes").join("plugins").join("pithio").join("__init__.py"), true)),
        ("opencode", None) => {
            Some((home_dir().join(".config").join("opencode").join("plugins").join("pithio.js"), true))
        }
        ("opencode", Some(p)) => Some((p.join(".opencode").join("plugins").join("pithio.js"), true)),
        (a, p) => RULES_FILES.iter().find(|(n, _)| *n == a).map(|(_, rel)| {
            (p.map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from(".")).join(rel), rel.ends_with("/pithio.md"))
        }),
    }
}

fn is_plugin(agent: &str) -> bool {
    matches!(agent, "pi" | "omp" | "opencode" | "hermes")
}

pub fn known(agent: &str) -> bool {
    is_plugin(agent) || RULES_FILES.iter().any(|(n, _)| *n == agent)
}

pub(crate) fn embedded_exe(text: &str) -> Option<String> {
    let at = text.find("PITHIO = ")? + "PITHIO = ".len();
    let rest = text[at..].trim_start();
    serde_json::Deserializer::from_str(rest).into_iter::<String>().next()?.ok()
}

fn content(agent: &str) -> String {
    let exe = crate::shell_hook::hook_exe().unwrap_or_else(|_| "pithio".into());
    if agent == "hermes" {
        return HERMES_PLUGIN.replace("__PITHIO__", &serde_json::to_string(&exe).unwrap());
    }
    if agent == "opencode" {
        return OPENCODE_PLUGIN.replace("__PITHIO__", &serde_json::to_string(&exe).unwrap());
    }
    if agent == "pi" || agent == "omp" {
        return PI_EXTENSION
            .replace("__PITHIO__", &serde_json::to_string(&exe).unwrap())
            .replace("__AGENT__", &serde_json::to_string("pi").unwrap());
    }
    let terse = if cli::terse_on() { format!("- {}\n", cli::TERSE) } else { String::new() };
    format!("{BEGIN}\n{}{terse}{END}\n", cli::RULES)
}

fn parse(args: &[&str]) -> Result<(String, Option<PathBuf>, bool), String> {
    let mut agent = None;
    let (mut project, mut write) = (None, false);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match *a {
            "--agent" => agent = it.next().map(|s| s.to_string()),
            "--project" => project = Some(PathBuf::from(it.next().ok_or("--project needs a folder")?)),
            "--write" => write = true,
            other => return Err(format!("unknown option {other}")),
        }
    }
    Ok((agent.ok_or("--agent is required")?, project, write))
}

fn scope(agent: &str, project: Option<&Path>) -> Option<PathBuf> {
    match project {
        Some(p) => Some(p.to_path_buf()),
        None if is_plugin(agent) => None,
        None => Some(PathBuf::from(".")),
    }
}

/// The file pithio writes for the agent: a plugin for every project when `project` is None, else the project's file.
pub fn path_for(agent: &str, project: Option<&Path>) -> Option<PathBuf> {
    let project = scope(agent, project);
    target(agent, project.as_deref()).map(|(p, _)| p)
}

/// Writes the agent's plugin or rules block, keeping the rest of a shared rules file. Returns the file written.
pub fn install_at(agent: &str, project: Option<&Path>) -> Result<PathBuf, String> {
    let project = scope(agent, project);
    let (path, whole) = target(agent, project.as_deref()).ok_or_else(|| format!("unknown agent {agent}"))?;
    let body = content(agent);
    let new = match (std::fs::read_to_string(&path).ok(), whole) {
        (Some(old), false) => replace_block(&old, &body),
        _ => body,
    };
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    std::fs::write(&path, new).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    if agent == "hermes" {
        std::fs::write(path.with_file_name("plugin.yaml"), HERMES_MANIFEST).map_err(|e| e.to_string())?;
    }
    Ok(path)
}

fn ours(agent: &str, project: Option<&Path>) -> Option<(PathBuf, bool, String)> {
    let project = scope(agent, project);
    let (path, whole) = target(agent, project.as_deref())?;
    let old = std::fs::read_to_string(&path).ok()?;
    let mine = if whole { old.contains("pithio") } else { old.contains(BEGIN) };
    mine.then_some((path, whole, old))
}

/// Removes the agent's plugin or rules block. Returns the file it was removed from, or None when there was none.
pub fn remove_at(agent: &str, project: Option<&Path>) -> Result<Option<PathBuf>, String> {
    let Some((path, whole, old)) = ours(agent, project) else { return Ok(None) };
    let result = if agent == "hermes" {
        std::fs::remove_dir_all(path.parent().unwrap_or(&path))
    } else if whole {
        std::fs::remove_file(&path)
    } else {
        let kept = replace_block(&old, "");
        if kept.trim().is_empty() {
            std::fs::remove_file(&path)
        } else {
            std::fs::write(&path, kept)
        }
    };
    result.map(|_| Some(path)).map_err(|e| e.to_string())
}

/// Rules files must be project files; plugins default to the user's (all projects).
pub fn init(args: &[&str]) -> i32 {
    let (agent, project, write) = match parse(args) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("pithio: {e}");
            return 2;
        }
    };
    if !write {
        let project = scope(&agent, project.as_deref());
        let Some((path, whole)) = target(&agent, project.as_deref()) else {
            eprintln!("pithio: unknown agent {agent}");
            return 2;
        };
        println!(
            "Would write {} ({}). Rerun with --write:\n\n{}",
            path.display(),
            if whole { "a file of its own" } else { "a marked block; the rest of the file is kept" },
            content(&agent)
        );
        return 0;
    }
    let path = match install_at(&agent, project.as_deref()) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("pithio: {e}");
            return 1;
        }
    };
    if agent == "hermes" {
        println!(
            "wrote pithio to {}. Enable it with `hermes plugins enable pithio`, then restart Hermes.",
            path.parent().unwrap_or(&path).display()
        );
        return 0;
    }
    let next = if is_plugin(&agent) {
        format!("Restart {agent} (or run /reload) to load it.")
    } else {
        format!("{agent} reads it in new sessions.")
    };
    println!("wrote pithio to {}. {next}", path.display());
    0
}

fn replace_block(old: &str, block: &str) -> String {
    match (old.find(BEGIN), old.find(END)) {
        (Some(a), Some(b)) if b > a => {
            format!("{}{block}{}", &old[..a], old[b + END.len()..].trim_start_matches(['\r', '\n']))
        }
        _ => format!("{}{}\n{block}", old, if old.ends_with('\n') || old.is_empty() { "" } else { "\n" }),
    }
}

pub fn uninstall(args: &[&str]) -> i32 {
    let (agent, project, write) = match parse(args) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("pithio: {e}");
            return 2;
        }
    };
    if !known(&agent) {
        eprintln!("pithio: unknown agent {agent}");
        return 2;
    }
    if !write {
        match ours(&agent, project.as_deref()) {
            Some((path, _, _)) => println!("Would remove pithio from {} (rerun with --write).", path.display()),
            None => println!("no pithio file for {agent}"),
        }
        return 0;
    }
    match remove_at(&agent, project.as_deref()) {
        Ok(Some(path)) => {
            println!("removed pithio from {}.", path.display());
            0
        }
        Ok(None) => {
            println!("no pithio file for {agent}");
            0
        }
        Err(e) => {
            eprintln!("pithio: {e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_block_is_added_kept_apart_and_removed() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().display().to_string();
        let file = dir.path().join("CONVENTIONS.md");
        std::fs::write(&file, "# Our conventions\n\nUse tabs.\n").unwrap();
        assert_eq!(init(&["--agent", "aider", "--project", &p, "--write"]), 0);
        assert_eq!(init(&["--agent", "aider", "--project", &p, "--write"]), 0);
        let t = std::fs::read_to_string(&file).unwrap();
        assert!(t.starts_with("# Our conventions") && t.matches(BEGIN).count() == 1 && t.contains("pithio run"));
        assert_eq!(uninstall(&["--agent", "aider", "--project", &p, "--write"]), 0);
        assert_eq!(std::fs::read_to_string(&file).unwrap().trim(), "# Our conventions\n\nUse tabs.");
        assert_eq!(init(&["--agent", "cline", "--project", &p, "--write"]), 0);
        assert!(dir.path().join(".clinerules").join("pithio.md").exists());
        assert_eq!(uninstall(&["--agent", "cline", "--project", &p, "--write"]), 0);
        assert!(!dir.path().join(".clinerules").join("pithio.md").exists());
    }

    #[test]
    fn pi_extension_names_this_binary_and_the_agent() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().display().to_string();
        assert_eq!(init(&["--agent", "pi", "--project", &p, "--write"]), 0);
        let t = std::fs::read_to_string(dir.path().join(".pi").join("extensions").join("pithio.ts")).unwrap();
        assert!(t.contains("pi.on(\"tool_result\"") && !t.contains("__PITHIO__") && t.contains("const AGENT = \"pi\""));
        assert_eq!(uninstall(&["--agent", "pi", "--project", &p, "--write"]), 0);
        assert!(!dir.path().join(".pi").join("extensions").join("pithio.ts").exists());
    }
}
