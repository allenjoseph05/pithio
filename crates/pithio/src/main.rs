//! pithio command line: the hook, the shell entry point (`run`), the MCP gateway (`serve`), recovery (`more`),
//! setup (`init`) and savings (`stats`).


mod cli;
#[cfg(feature = "dev")]
mod dev;
mod dashboard;
mod diagnose;
mod proxy;
mod doctor;
mod gateway;
mod gain;
mod post_hook;
mod remote;
mod shell_hook;
mod shell_wrap;
mod hook_agents;
mod plugins;
mod run;
mod trust;


const USAGE: &str = "usage: pithio run [--focus TEXT] -- COMMAND [ARG ...] | serve [--config FILE] | hook | more HANDLE | stats | gain | show [HANDLE [--original]] | audit [--last N] | diagnose [--days N] [--project DIR] [--source sessions|api] [--json] | proxy [--shrink] [--port N] [--upstream URL] | dashboard [--port N] [--no-open] | status | off | on | uninstall --agent NAME [--project DIR] [--write] | forget | init --agent <gemini|copilot|cursor|codex|claude-code> [--project DIR] [--write] | doctor [--project DIR] | rules | --version";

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
        ["--help"] | ["-h"] | ["help"] => println!("{USAGE}"),
        ["--version"] | ["-V"] => println!("pithio {}", env!("CARGO_PKG_VERSION")),
        _ => {
            eprintln!("{USAGE}");
            std::process::exit(2);
        }
    }
}
