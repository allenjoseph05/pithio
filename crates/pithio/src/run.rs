//! Explicit shell entry point. Only the final stdout intended for the reader is compressed.
use crate::cli;
use pithio_core::{formats::tokens::ntok, pipeline, store::Store, usage::meter::Meter};
use std::ffi::{OsStr, OsString};
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};

const USAGE: &str = "usage: pithio run [--agent NAME] [--focus-from SESSION] [--focus TEXT] -- COMMAND [ARG ...]
       pithio run [--agent NAME] --shell KIND --hex COMMAND";
const BUFFER_LIMIT: usize = 2 * 1024 * 1024;

#[cfg(windows)]
mod codepage {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetConsoleOutputCP() -> u32;
        fn GetOEMCP() -> u32;
        fn MultiByteToWideChar(cp: u32, flags: u32, src: *const u8, n: i32, dst: *mut u16, m: i32) -> i32;
        fn WideCharToMultiByte(
            cp: u32,
            flags: u32,
            src: *const u16,
            n: i32,
            dst: *mut u8,
            m: i32,
            default: *const u8,
            used: *mut i32,
        ) -> i32;
    }

    pub fn current() -> u32 {
        // SAFETY: plain Win32 calls without arguments.
        let cp = unsafe { GetConsoleOutputCP() };
        if cp == 0 {
            unsafe { GetOEMCP() }
        } else {
            cp
        }
    }

    pub fn decode(bytes: &[u8], cp: u32) -> Option<String> {
        if bytes.is_empty() || bytes.len() > i32::MAX as usize || cp == 65001 {
            return None;
        }
        // SAFETY: lengths come from the slices; the first call sizes the buffer for the second.
        let n = unsafe { MultiByteToWideChar(cp, 0, bytes.as_ptr(), bytes.len() as i32, std::ptr::null_mut(), 0) };
        if n <= 0 {
            return None;
        }
        let mut wide = vec![0u16; n as usize];
        let m = unsafe { MultiByteToWideChar(cp, 0, bytes.as_ptr(), bytes.len() as i32, wide.as_mut_ptr(), n) };
        if m != n {
            return None;
        }
        String::from_utf16(&wide).ok()
    }

    pub fn encode(text: &str, cp: u32) -> Option<Vec<u8>> {
        let wide: Vec<u16> = text.encode_utf16().collect();
        if wide.is_empty() || wide.len() > i32::MAX as usize {
            return None;
        }
        // SAFETY: as in decode; no default character, so `used` reports characters the code page cannot hold.
        let n = unsafe {
            WideCharToMultiByte(
                cp,
                0,
                wide.as_ptr(),
                wide.len() as i32,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
                std::ptr::null_mut(),
            )
        };
        if n <= 0 {
            return None;
        }
        let mut out = vec![0u8; n as usize];
        let mut used = 0i32;
        let m = unsafe {
            WideCharToMultiByte(
                cp,
                0,
                wide.as_ptr(),
                wide.len() as i32,
                out.as_mut_ptr(),
                n,
                std::ptr::null(),
                &mut used,
            )
        };
        (m == n && used == 0).then_some(out)
    }
}

fn as_text(bytes: &[u8], console: bool) -> Option<(String, Option<u32>)> {
    if let Ok(t) = std::str::from_utf8(bytes) {
        return Some((t.to_string(), None));
    }
    #[cfg(not(windows))]
    let _ = console;
    #[cfg(windows)]
    if console {
        let cp = codepage::current();
        let text = codepage::decode(bytes, cp)?;
        if codepage::encode(&text, cp)? == bytes {
            return Some((text, Some(cp)));
        }
    }
    None
}

fn to_bytes(text: &str, cp: Option<u32>) -> Option<Vec<u8>> {
    match cp {
        None => Some(text.as_bytes().to_vec()),
        #[cfg(windows)]
        Some(cp) => codepage::encode(text, cp),
        #[cfg(not(windows))]
        Some(_) => None,
    }
}

fn compressed(
    bytes: &[u8],
    focus: Option<&str>,
    console: bool,
    source: bool,
) -> Option<(Vec<u8>, pipeline::Outcome, String)> {
    if cli::paused_for(agent()) {
        return None;
    }
    let (text, cp) = as_text(bytes, console)?;
    let text = text.as_str();
    let settings = pipeline::Settings { source_file: source, ..cli::settings() };
    if bytes.len() < settings.min_tokens || bytes.contains(&0) {
        return None;
    }
    let store = Store::new(&cli::home()).ok()?;
    let focus = focus.or_else(|| FOCUS.get().map(String::as_str));
    let draft = store.draft();
    let mut result = pipeline::process(text, &draft, &settings, focus).ok()?;
    if result.text == text {
        return None;
    }
    let handle = Store::handle(text);
    let reference = format!("pithio_more(handle='{handle}')");
    if !result.text.contains(&reference) {
        return None;
    }
    result.text = result.text.replace(&reference, &format!("{} {handle}", crate::cli::more_command()));
    result.tokens_out = ntok(&result.text);
    if result.tokens_out >= result.tokens_in {
        return None;
    }
    let out = to_bytes(&result.text, cp)?;
    draft.keep_named(&result.text).ok()?;
    store.put_shown(&handle, &result.text);
    Some((out, result, handle))
}

fn relay(
    child: &mut Child,
    program: &OsStr,
    focus: Option<&str>,
    console: bool,
    source: bool,
) -> io::Result<ExitStatus> {
    let mut pipe = child.stdout.take().expect("stdout was piped");
    let mut bytes = Vec::new();
    (&mut pipe).take(BUFFER_LIMIT as u64 + 1).read_to_end(&mut bytes)?;
    let mut out = io::stdout().lock();
    if bytes.len() > BUFFER_LIMIT {
        out.write_all(&bytes)?;
        io::copy(&mut pipe, &mut out)?;
        out.flush()?;
        return child.wait();
    }
    let status = child.wait()?;
    if let Some((shortened, result, handle)) =
        std::panic::catch_unwind(|| compressed(&bytes, focus, console, source)).ok().flatten()
    {
        out.write_all(&shortened)?;
        out.flush()?;
        let tool = Path::new(program).file_name().unwrap_or(program).to_string_lossy();
        Meter::new(&cli::home()).record(
            agent(),
            &tool,
            result.tokens_in,
            result.tokens_out,
            &result.method,
            Some(&handle),
        );
        return Ok(status);
    }
    out.write_all(&bytes)?;
    out.flush()?;
    if !cli::paused_for(agent()) && !bytes.is_empty() {
        let tool = Path::new(program).file_name().unwrap_or(program).to_string_lossy();
        let tokens = if bytes.len() <= 800_000 { ntok(&String::from_utf8_lossy(&bytes)) } else { bytes.len() / 4 };
        let why = if tokens < cli::settings().min_tokens { "passthrough(short)" } else { "passthrough(not shortened)" };
        Meter::new(&cli::home()).record(agent(), &tool, tokens, tokens, why, None);
    }
    Ok(status)
}

fn exit_code(status: ExitStatus) -> i32 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return 128 + signal;
        }
    }
    status.code().unwrap_or(1)
}

fn shell_main(kind: &str, hexed: &str) -> i32 {
    let (Some(shell), Some(command)) = (crate::shell_wrap::Shell::parse(kind), crate::shell_wrap::unhex(hexed)) else {
        eprintln!("{USAGE}");
        return 2;
    };
    let (exe, args) = shell.argv(&command);
    let mut child = match Command::new(exe).args(&args).stdout(Stdio::piped()).spawn() {
        Ok(child) => child,
        Err(e) => {
            eprintln!("pithio run: could not start {exe}: {e}");
            return if e.kind() == io::ErrorKind::NotFound { 127 } else { 126 };
        }
    };
    let first = command.split_whitespace().next().unwrap_or(exe).to_string();
    let console = matches!(shell, crate::shell_wrap::Shell::PowerShell | crate::shell_wrap::Shell::PowerShellNoProfile);
    let source = pithio_core::hook::reads_local_file("Bash", Some(&command));
    match relay(&mut child, OsStr::new(&first), None, console, source) {
        Ok(status) => exit_code(status),
        Err(e) => {
            let _ = child.kill();
            let _ = child.wait();
            eprintln!("pithio run: {e}");
            1
        }
    }
}

static AGENT: std::sync::OnceLock<String> = std::sync::OnceLock::new();
static FOCUS: std::sync::OnceLock<String> = std::sync::OnceLock::new();

pub(crate) fn focus_file(session: &str) -> Option<std::path::PathBuf> {
    let ok = !session.is_empty()
        && session.len() <= 80
        && session.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    ok.then(|| cli::home().join("focus").join(format!("{session}.txt")))
}

fn agent() -> &'static str {
    AGENT.get().map(String::as_str).unwrap_or("shell")
}

pub fn main(args: &[OsString]) -> i32 {
    if args == [OsStr::new("--help")] {
        println!("{USAGE}");
        return 0;
    }
    let args = match args {
        [flag, name, rest @ ..] if flag == "--agent" && name.to_str().is_some_and(|n| cli::APPS.contains(&n)) => {
            let _ = AGENT.set(name.to_string_lossy().into_owned());
            rest
        }
        _ => args,
    };
    let args = match args {
        [flag, id, rest @ ..] if flag == "--focus-from" => {
            if let Some(text) = id.to_str().and_then(focus_file).and_then(|f| std::fs::read_to_string(f).ok()) {
                let _ = FOCUS.set(text);
            }
            rest
        }
        _ => args,
    };
    if let [flag, kind, hex_flag, hexed] = args {
        if flag == "--shell" && hex_flag == "--hex" {
            return shell_main(&kind.to_string_lossy(), &hexed.to_string_lossy());
        }
    }
    let (focus, command) = match args {
        [sep, command @ ..] if sep == "--" => (None, command),
        [flag, value, sep, command @ ..] if flag == "--focus" && sep == "--" && value.to_str().is_some() => {
            (value.to_str(), command)
        }
        _ => {
            eprintln!("{USAGE}");
            return 2;
        }
    };
    let Some((program, arguments)) = command.split_first() else {
        eprintln!("{USAGE}");
        return 2;
    };
    let mut child = match Command::new(program).args(arguments).stdout(Stdio::piped()).spawn() {
        Ok(child) => child,
        Err(e) => {
            eprintln!("pithio run: could not start {}: {e}", program.to_string_lossy());
            return if e.kind() == io::ErrorKind::NotFound { 127 } else { 126 };
        }
    };
    let line: Vec<String> = command.iter().map(|a| a.to_string_lossy().into_owned()).collect();
    let source = pithio_core::hook::reads_local_file("Bash", Some(&line.join(" ")));
    match relay(&mut child, program, focus, false, source) {
        Ok(status) => exit_code(status),
        Err(e) => {
            let _ = child.kill();
            let _ = child.wait();
            eprintln!("pithio run: {e}");
            1
        }
    }
}
