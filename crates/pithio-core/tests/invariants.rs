use pithio_core::formats::tokens::ntok;
use pithio_core::pipeline::{process, Settings};
use pithio_core::store::Store;
use std::panic::{catch_unwind, AssertUnwindSafe};

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        items[self.below(items.len())]
    }
}

const WORDS: &[&str] = &[
    "error",
    "request",
    "user",
    "timeout",
    "proxy",
    "config",
    "value",
    "the",
    "is",
    "a",
    "with",
    "failed",
    "build",
    "version",
    "ünïcödé",
    "日本語",
    "path/to/file.rs",
    "0x7ffde4",
    "192.168.0.12",
    "\"quoted\"",
    "{",
    "}",
    "[",
    "]",
];

fn sentence(r: &mut Rng) -> String {
    (0..3 + r.below(14)).map(|_| r.pick(WORDS)).collect::<Vec<_>>().join(" ")
}

fn records(r: &mut Rng) -> String {
    let rows: Vec<String> = (0..20 + r.below(400))
        .map(|i| {
            format!(
                r#"{{"id": {i}, "name": "{}", "status": "{}", "score": {}.{}, "tags": ["{}", "{}"], "note": null}}"#,
                r.pick(WORDS).replace('"', ""),
                r.pick(&["open", "closed", "failed"]),
                r.below(100),
                r.below(10),
                r.pick(&["a", "b", "c"]),
                r.pick(&["x", "y"])
            )
        })
        .collect();
    format!("[{}]", rows.join(", "))
}

fn logs(r: &mut Rng) -> String {
    (0..50 + r.below(900))
        .map(|i| {
            format!(
                "2026-12-0{} 10:{:02}:{:02} {} worker-{} {}",
                1 + r.below(9),
                r.below(60),
                i % 60,
                r.pick(&["INFO", "INFO", "INFO", "WARN", "ERROR", "DEBUG"]),
                r.below(4),
                sentence(r)
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn table(r: &mut Rng) -> String {
    let d = r.pick(&[",", ";", "\t", "|"]);
    let mut lines = vec![["id", "name", "city", "amount"].join(d)];
    for i in 0..30 + r.below(500) {
        lines.push(
            [
                i.to_string(),
                r.pick(WORDS).replace(d, " "),
                r.pick(&["Berlin", "Delhi", "Lima"]).into(),
                r.below(999).to_string(),
            ]
            .join(d),
        );
    }
    lines.join("\n")
}

fn document(r: &mut Rng) -> String {
    (0..10 + r.below(120))
        .map(|i| {
            if i % 7 == 0 {
                format!("## Section {i}")
            } else {
                (0..2 + r.below(5)).map(|_| sentence(r)).collect::<Vec<_>>().join(". ")
            }
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn noise(r: &mut Rng) -> String {
    let chars = ['a', 'Z', '0', ' ', '\n', '\t', '{', '"', ':', ',', '\u{1b}', '[', 'm', '\r', 'é', '😀', '\\', '/'];
    (0..400 + r.below(6000)).map(|_| chars[r.below(chars.len())]).collect()
}

fn wrapped(r: &mut Rng, inner: String) -> String {
    match r.below(6) {
        0 => inner.replace('\n', "\r\n"),
        1 => inner.lines().map(|l| format!("\u{1b}[32m{l}\u{1b}[0m")).collect::<Vec<_>>().join("\n"),
        2 => format!("$ some-command --flag\nfetching...\n{inner}\ndone in 2.1s"),
        3 => format!("{}{}", "x".repeat(20_000 + r.below(20_000)), inner),
        4 => {
            let secret = ["-----BEGIN ", "RSA PRIVATE KEY-----"].concat();
            match inner.split_once('\n') {
                Some((head, rest)) => format!("{head}\n  \"pem\": \"{secret}\"\n{rest}"),
                None => format!("{secret}\n{inner}"),
            }
        }
        _ => inner,
    }
}

fn input(r: &mut Rng) -> String {
    let inner = match r.below(6) {
        0 => records(r),
        1 => logs(r),
        2 => table(r),
        3 => document(r),
        4 => noise(r),
        _ => format!("{}\n{}", logs(r), records(r)),
    };
    wrapped(r, inner)
}

fn handles(text: &str) -> Vec<String> {
    text.match_indices("pithio_more(handle='")
        .filter_map(|(at, m)| {
            let rest = &text[at + m.len()..];
            rest.find('\'').map(|end| rest[..end].to_string())
        })
        .filter(|h| h != "unstored")
        .collect()
}

#[test]
fn shortening_never_grows_empties_varies_or_loses_the_original() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path()).unwrap();
    let settings = [
        Settings::default(),
        Settings { prose: true, full_view_tokens: 1500, ..Settings::default() },
        Settings { complete_max_tokens: 20_000, source_file: true, ..Settings::default() },
    ];
    let focus = [None, Some("why did the build fail with a timeout")];
    let mut r = Rng(0x9e37_79b9_7f4a_7c15);
    let mut failures = Vec::new();
    let cases = if cfg!(debug_assertions) { 40 } else { 240 };
    for case in 0..cases {
        let text = input(&mut r);
        let s = &settings[case % settings.len()];
        let f = focus[case % 2];
        let run = || catch_unwind(AssertUnwindSafe(|| process(&text, &store, s, f)));
        let Ok(first) = run() else {
            failures.push(format!("case {case}: panicked"));
            continue;
        };
        let Ok(out) = first else { continue };
        let m = &out.method;
        if out.tokens_out > out.tokens_in {
            failures.push(format!("case {case} ({m}): output larger than input"));
        }
        if out.tokens_in != ntok(&text) || out.tokens_out != ntok(&out.text) {
            failures.push(format!("case {case} ({m}): sizes miscounted"));
        }
        if out.text.trim().is_empty() && !text.trim().is_empty() {
            failures.push(format!("case {case} ({m}): empty output"));
        }
        if run().ok().and_then(Result::ok).map(|again| again.text) != Some(out.text.clone()) {
            failures.push(format!("case {case} ({m}): not deterministic"));
        }
        let named = handles(&out.text);
        if m.contains("+kept-secret-lines(") {
            let stored: Vec<String> = named.iter().filter_map(|h| store.original_text(h)).collect();
            let lines = text.split('\n').count();
            if stored.is_empty()
                || stored.iter().any(|s| pithio_core::pipeline::safety::sensitive(s).is_some())
                || !stored.iter().any(|s| s.split('\n').count() == lines)
            {
                failures
                    .push(format!("case {case} ({m}): the stored copy is missing, holds the secret or moves lines"));
            }
        } else if out.text != text
            && !named.is_empty()
            && !named.iter().any(|h| store.original_text(h).as_deref() == Some(&text))
        {
            failures.push(format!("case {case} ({m}): no handle holds the original"));
        }
    }
    assert!(
        failures.is_empty(),
        "{} failures:
{}",
        failures.len(),
        failures.join(
            "
"
        )
    );
}
