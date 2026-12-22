//! When a line is a repeat of another: the same event again, so that hiding it hides no value (ADR 14).

use crate::formats::patterns::names_problem;
use regex::{Captures, Regex};
use std::sync::OnceLock;

const CLOCK: &str = concat!(
    r"(?:\d{4}[-/]\d{2}[-/]\d{2}|\d{2}/\d{2}/\d{2,4}|(?:[A-Z][a-z]{2},? )?(?:[A-Z][a-z]{2} +\d{1,2}|\d{1,2} [A-Z][a-z]{2})(?: \d{4})?)?",
    r"[T ,]*\d{1,2}:\d{2}:\d{2}(?:[.,:]\d+)?(?: ?(?:Z|UTC|[+-]\d{2}:?\d{2})\b| \d{4}\b)?"
);

macro_rules! pattern {
    ($name:ident, $re:expr) => {
        fn $name() -> &'static Regex {
            static R: OnceLock<Regex> = OnceLock::new();
            R.get_or_init(|| Regex::new($re).unwrap())
        }
    };
}

pattern!(clock, &format!(r"^.{{0,40}}?(?P<at>{CLOCK})"));
pattern!(process_id, r"(?P<name>[A-Za-z][\w./-]*)\[\d+\]");
pattern!(
    levelled,
    r"^.{0,40}?(?:\b(?:TRACE|DEBUG|INFO|NOTICE|WARN|WARNING|ERROR|FATAL)\b|\[(?:trace|debug|info|notice|warn|warning|error|fatal)\]|\blevel=\w)"
);
pattern!(
    passing,
    concat!(
        r"^\s*(?:test .+ \.\.\. ok|\S*::\S.* PASSED(?: +\[ *\d+%\])?|ok \d+\b.*|--- PASS: .+|=== (?:RUN|PAUSE|CONT|NAME) .+",
        r"|(?:✓|✔|√) \S.*)\s*$"
    )
);
pattern!(
    progress,
    concat!(
        r"^\s*(?:[0-9a-f]{12}: (?:Pulling fs layer|Waiting|Verifying Checksum|Download complete|Pull complete|Already exists)",
        r"|(?:remote: )?[A-Z][a-z]+ [a-z]+: +\d+% \(\d+/\d+\).*|Received \d+ of \d+ \(.*|\(Reading database \.\.\. ?\d*%?)\s*$"
    )
);
pattern!(amounts, r"^\s*[0-9a-f]{12}:| *\d+(?:\.\d+)*");
pattern!(
    values,
    concat!(
        r#"(?i)(?P<code>\b(?:status|code|exit|exited|state|signal|errno|rc)\b["']?\s*(?:code|with|:|=)?\s*["']?\d+)"#,
        r"|\[ *\d+%\]|\b(?:\d{1,3}\.){3}\d{1,3}\b|\b[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}\b",
        r"|\b\d+(?:\.\d+)?\s?(?:ms|us|µs|ns|s|secs?|seconds?|mins?|minutes?)\b",
        r"|(?P<decimal>\d+(?:\.\d+)+)|\b(?:0x)?[0-9a-f]{8,}\b|\d+"
    )
);

fn reads_as_a_message(line: &str) -> bool {
    let (mut words, mut previous_number) = (0, false);
    for cell in line.split([' ', '\t', '|', ',', ';']).filter(|c| !c.is_empty()) {
        let cell = cell.trim_matches(|c: char| !c.is_alphanumeric());
        let number = !cell.is_empty() && cell.chars().all(|c| c.is_ascii_digit() || c == '.');
        if number && previous_number {
            return false;
        }
        previous_number = number;
        words += usize::from(cell.chars().count() >= 2 && cell.chars().all(char::is_alphabetic));
    }
    words >= 2
}

/// What a line says once the parts that only name the occurrence are set aside. Two lines with the same key are
/// repeats of one event; `None` means the line is data or text and is never a repeat. `ci` is for the lines of a CI log
/// whose timestamps were already taken off.
pub fn key(line: &str, ci: bool) -> Option<String> {
    if progress().is_match(line) {
        return Some(amounts().replace_all(line, "#").into_owned());
    }
    if passing().is_match(line) {
        return Some(without_values(line));
    }
    let at = clock().captures(line).and_then(|c| c.name("at"));
    if !ci && at.is_none() && !levelled().is_match(line) {
        return None;
    }
    let (undated, message) = match at {
        Some(m) => (format!("{}@{}", &line[..m.start()], &line[m.end()..]), reads_as_a_message(&line[m.end()..])),
        None => (line.to_string(), reads_as_a_message(line)),
    };
    if message && !names_problem(line) {
        return Some(without_values(&undated));
    }
    if !ci && !message {
        return None;
    }
    Some(process_id().replace_all(&undated, "$name[@]").into_owned())
}

fn without_values(line: &str) -> String {
    values()
        .replace_all(line, |c: &Captures| {
            c.name("code").or(c.name("decimal")).map_or("#".to_string(), |kept| kept.as_str().to_string())
        })
        .into_owned()
}

#[cfg(test)]
mod tests {
    use super::key;

    fn repeat(a: &str, b: &str) -> bool {
        key(a, false).is_some() && key(a, false) == key(b, false)
    }

    #[test]
    fn one_event_logged_again_is_a_repeat() {
        for (a, b) in [
            (
                "2026-12-01 10:00:01 INFO worker 3 processed batch 7 in 12 ms",
                "2026-12-01 10:00:09 INFO worker 5 processed batch 8 in 9.5 ms",
            ),
            (
                "2026-11-27T10:00:31Z INFO request id=151 path=/api/items/15 status=200 ms=61",
                "2026-11-27T10:00:37Z INFO request id=277 path=/api/items/5 status=200 ms=7",
            ),
            (
                "web_1  | 2026-11-27 10:00:31,120 [info] cache refreshed for tenant 4",
                "web_1  | 2026-11-27 10:02:00,001 [info] cache refreshed for tenant 19",
            ),
            (
                "Dec  5 10:59:29 host app[2411]: session opened for user 17",
                "Dec 15 01:09:02 host app[977]: session opened for user 4",
            ),
            ("test tests::case_1 ... ok", "test tests::case_22 ... ok"),
            ("tests/test_mod1.py::test_case_1 PASSED [  1%]", "tests/test_mod7.py::test_case_9 PASSED [ 50%]"),
            ("--- PASS: TestAdd/case_1 (0.00s)", "--- PASS: TestAdd/case_2 (1.25s)"),
            ("fa8181c2cd96: Pull complete", "0e73c2a5d3a2: Pull complete"),
            (
                "Received 16777216 of 307478068 (5.5%), 8.0 MBs/sec",
                "Received 33554432 of 307478068 (10.9%), 16.0 MBs/sec",
            ),
        ] {
            assert!(repeat(a, b), "{a}\n{b}\n{:?}\n{:?}", key(a, false), key(b, false));
        }
    }

    #[test]
    fn data_that_differs_only_in_its_numbers_is_never_a_repeat() {
        for (a, b) in [
            ("100  up    1  0.081  0.088  0.061", "200  up    1  0.040  0.021  0.003"),
            ("model_1: accuracy 91 f1 88", "model_2: accuracy 47 f1 12"),
            ("scored tx-2 risk=0.2", "scored tx-61 risk=0.7"),
            ("sandbox.2026-06-08.log", "sandbox.2026-06-09.log"),
            ("0.037192", "-0.000648"),
            ("| 1 | 20 | 300 |", "| 2 | 21 | 999 |"),
            ("eeb6a3d4ade21087c0f7bd560192e4bfb8357670", "f7290b005924cc0275706e08146d9765600c054e"),
            ("2026-12-01 10:00:00 100 34", "2026-12-01 11:00:00 200 12"),
            (
                "2026-12-01 10:00:00     5766 reports/file_001.json",
                "2026-12-01 10:00:07     9120 reports/file_002.json",
            ),
            (
                "-rw-r--r-- 1 me me 5766 2026-12-22 19:10:00 a1.log",
                "-rw-r--r-- 1 me me 9120 2026-12-22 19:11:00 a2.log",
            ),
            ("  display: flex;", "  display: flex;"),
        ] {
            assert!(!repeat(a, b), "{a}\n{b}");
        }
    }

    #[test]
    fn a_measurement_or_a_status_that_differs_is_a_different_event() {
        for (a, b) in [
            ("10:00:01 INFO epoch 3 finished with loss 0.231", "10:04:01 INFO epoch 4 finished with loss 0.871"),
            ("10:00:01 INFO processed order id=78 total=46.00", "10:00:02 INFO processed order id=79 total=323.00"),
            ("10:00:01 INFO request served id=1 status=200", "10:00:02 INFO request served id=2 status=500"),
            ("10:00:01 INFO task finished with code 0", "10:00:02 INFO task finished with code 3"),
            ("10:00:01 INFO upgraded service to 1.4.2", "10:00:02 INFO upgraded service to 1.5.0"),
        ] {
            assert!(!repeat(a, b), "{a}\n{b}\n{:?}", key(a, false));
        }
    }

    #[test]
    fn a_problem_repeats_only_when_nothing_but_its_moment_differs() {
        assert!(repeat("10:00:01 ERROR connection to db-1 refused", "10:09:44 ERROR connection to db-1 refused"));
        assert!(repeat(
            "Dec  5 10:59:29 host sshd[24200]: Failed password for root",
            "Dec  5 11:07:02 host sshd[24388]: Failed password for root"
        ));
        assert!(!repeat("10:00:01 ERROR connection to db-1 refused", "10:09:44 ERROR connection to db-2 refused"));
        assert!(!repeat("10:00:01 WARN batch 7 failed", "10:00:01 WARN batch 8 failed"));
        assert!(!repeat("ERROR backup of 2026-11-30 failed", "ERROR backup of 2026-12-01 failed"));
    }

    #[test]
    fn lines_of_a_ci_log_are_events_and_its_tables_are_not() {
        let same = |a: &str, b: &str| key(a, true).is_some() && key(a, true) == key(b, true);
        assert!(same("with:", "with:") && same("Processing 40 check runs", "Processing 12 check runs"));
        assert!(!same("suite_a  120  4  96", "suite_b  130  9  91") && !same("bench 1  120  4", "bench 2  130  9"));
        assert!(!same("Error: step 3 failed", "Error: step 4 failed"));
    }
}
