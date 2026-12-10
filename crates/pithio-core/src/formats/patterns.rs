//! Text patterns several parts of the engine share, each compiled once.

use regex::Regex;
use std::sync::OnceLock;

macro_rules! pattern {
    ($name:ident, $re:expr) => {
        pub fn $name() -> &'static Regex {
            static R: OnceLock<Regex> = OnceLock::new();
            R.get_or_init(|| Regex::new($re).unwrap())
        }
    };
}

pattern!(terminal_codes, r"\x1b\[[0-9;?]*[ -/]*[@-~]");
pattern!(ipv4, r"\b(?:\d{1,3}\.){3}\d{1,3}\b");
pattern!(
    problem_words,
    r"(?i)fail|error|exception|traceback|panic|fatal|denied|refused|timeout|warn|invalid|illegal|unauthori[sz]ed|forbidden|critical|severe|alert|break-in"
);
pattern!(
    failure_signs,
    r"(?i:exit(?:ed)? (?:with )?(?:code|status):? ?[1-9])|^E\s{2,}\S|Segmentation fault|core dumped|\bKilled\b"
);
pattern!(
    decisive,
    concat!(
        r"##\[error\]|(?i:\berror(?:\[[A-Za-z0-9_]+\])?:)|\bFAILED\b|\bFAIL:|panicked at|",
        r"(?i:exit(?:ed)? (?:with )?(?:code|status):? ?[1-9])|\b[A-Z][A-Za-z]+(?:Error|Exception)\b(?::|$)|^E\s{2,}\S|",
        r"Traceback \(most recent|(?i:\bfatal:)|\bERROR\b|\bFATAL\b|Segmentation fault|core dumped|\bKilled\b"
    )
);
pattern!(
    failure_status,
    r"(?i)^(fail|failed|failing|failure|startup_failure|error|errored|timed[_ -]?out|timeout|crashed|crashloopbackoff|oomkilled|unhealthy)$"
);
pattern!(location, r#"^\s*--> \S|^\s+at \S|^\s*File "[^"\n]+", line [0-9]+"#);
pattern!(variable_parts, r"\b(?:\d{1,3}\.){3}\d{1,3}\b|\b(?:0x)?[0-9a-fA-F]{8,}\b|\d+");
/// A log line names a problem: one of the problem words, or a sign of failure without one (`exit code 1`, a pytest
/// `E   ...` line, `Segmentation fault`, `Killed`).
pub fn names_problem(line: &str) -> bool {
    problem_words().is_match(line) || failure_signs().is_match(line)
}

pattern!(json_integer, r"^-?(0|[1-9][0-9]*)$");
pattern!(json_number, r"^-?(0|[1-9][0-9]*)(\.[0-9]+)?([eE][+-]?[0-9]+)?$");
