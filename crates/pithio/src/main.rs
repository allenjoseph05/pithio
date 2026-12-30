//! pithio command line: the hook, the shell entry point (`run`), the MCP gateway (`serve`), recovery (`more`),
//! setup (`setup`, `remove`) and savings (`stats`).

mod antigravity;
mod cli;
mod codex_rules;
mod codex_sandbox;
mod codex_script;
mod commands;
mod dashboard;
#[cfg(feature = "dev")]
mod dev;
mod diagnose;
mod diagnose_html;
mod doctor;
mod gain;
mod gateway;
mod hook_agents;
mod plugins;
mod post_hook;
mod proxy;
mod recall;
mod remote;
mod run;
mod setup;
mod shell_hook;
mod shell_reads;
mod shell_wrap;
mod trust;

#[cfg(test)]
pub(crate) fn one_server_test_at_a_time() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

const HELP: &str = "pithio: shorter tool output for AI agents; removed text stays on your machine

Usage: pithio <command> [options]

Set up
  setup [AGENT ...]               Connect every agent found, or those named
  remove [AGENT ...]              Disconnect them again
  init --agent NAME [--write]     Show the settings for one agent, or save them
  uninstall --agent NAME [--write]
  doctor                          Check that the setup works
  on | off | status               Turn shortening on or off

Use
  run -- COMMAND                  Run a command and shorten its output
  more HANDLE                     Read a stored original, page by page
  q HANDLE [QUERY]                Exact answers over a stored original
  grep [HANDLE] TEXT              Matching lines from a stored original
  recall QUESTION                 Find the exact earlier text of a session
  proxy [--shrink] [--port N]     Log API calls; --shrink shortens tool output
  serve                           Run the MCP gateway

See what it did
  gain | stats                    Tokens saved
  dashboard                       Local dashboard in the browser
  show [HANDLE]                   An output before and after
  audit [--last N]                Check stored outputs against their notes
  diagnose [--days N]             Where your tokens and money go
  forget                          Delete the stored originals
  rules                           Print instructions for agents without hooks

Run `pithio <command> --help` for a command's options.";

const USAGE: &str = "usage: pithio setup [AGENT ...] [--project DIR] | remove [AGENT ...] [--project DIR] | run [--focus TEXT] -- COMMAND [ARG ...] | serve [--config FILE] | hook | more HANDLE | recall QUESTION | stats | gain | show [HANDLE [--original]] | audit [--last N] | diagnose [--days N] [--project DIR] [--source sessions|api] [--json] [--html FILE [--hide-projects]] | proxy [--shrink] [--port N] [--upstream URL] | dashboard [--port N] [--no-open] | status | off | on | forget | doctor [--project DIR] | rules | --version";

fn main() {
    let mut os_args = std::env::args_os().skip(1).peekable();
    if os_args.peek().is_some_and(|arg| arg == "run") {
        std::process::exit(run::main(&os_args.skip(1).collect::<Vec<_>>()));
    }
    let args: Vec<String> = os_args.map(|s| s.to_string_lossy().into_owned()).collect();
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    if let Some(code) = cli::dispatch(&a) {
        std::process::exit(code);
    }
    #[cfg(feature = "dev")]
    if dev::main(&a) {
        return;
    }
    match a.as_slice() {
        ["--help"] | ["-h"] | ["help"] => println!("{HELP}"),
        ["--version"] | ["-V"] => println!("pithio {}", env!("CARGO_PKG_VERSION")),
        [] => {
            eprintln!("{HELP}");
            std::process::exit(2);
        }
        _ => {
            eprintln!("{}", commands::unknown(&a).unwrap_or_else(|| USAGE.into()));
            std::process::exit(2);
        }
    }
}
