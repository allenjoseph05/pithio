use super::records::{facets, main_list, show_path};
use crate::formats::json::loads;

#[test]
fn tables_with_repeated_leading_values_are_grouped_without_loss() {
    use super::{process, Settings};
    use crate::store::Store;
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path()).unwrap();
    let mut csv = String::from("Country Name,Country Code,Indicator,Year,Value\n");
    for (name, code) in [("Afghanistan", "AFG"), ("\"Korea, Rep.\"", "KOR"), ("Zambia", "ZMB")] {
        for y in 1960..2020 {
            csv.push_str(&format!("{name},{code},GDP (current US$),{y},{}.{}\n", 1_000_000 + y * 7919 % 99991, y % 10));
        }
    }
    let c = process(&csv, &store, &Settings::default(), None).unwrap();
    assert_eq!(c.method, "table-grouped(lossless)");
    assert!(c.text.contains("level 1, lossless") && c.text.contains("> \"Korea, Rep.\",KOR,GDP (current US$)"));
    assert!(c.tokens_out * 100 < c.tokens_in * 70, "{} of {}", c.tokens_out, c.tokens_in);
    for line in csv.lines().skip(1) {
        let value = line.rsplit(',').next().unwrap();
        assert!(
            c.text.contains(&format!("{},{value}", &line[line.len() - value.len() - 5..line.len() - value.len() - 1])),
            "{line}"
        );
    }
}

#[test]
fn windows_line_endings_are_shortened_like_plain_ones() {
    use super::{process, Settings};
    use crate::store::Store;
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path()).unwrap();
    let log: String = (0..300).map(|i| format!("commit {:040x}\nAuthor: Dev <dev@x.test>\nDate:   Mon Nov {} 10:00:00 2026 +0000\n\n    change number {i}\n\n", i, 1 + i % 28)).collect();
    let lf = process(&log, &store, &Settings::default(), None).unwrap();
    assert!(lf.tokens_out < lf.tokens_in, "{}", lf.method);
    let windows = log.replace('\n', "\r\n");
    let c = process(&windows, &store, &Settings::default(), None).unwrap();
    assert_eq!(c.method, format!("crlf+{}", lf.method));
    assert!(c.tokens_out <= lf.tokens_out + 30, "{} vs {}", c.tokens_out, lf.tokens_out);
    let handle = c.text.split("pithio_more(handle='").nth(1).and_then(|r| r.split('\'').next()).unwrap();
    assert_eq!(store.original_text(handle).as_deref(), Some(windows.as_str()), "recovery returns the original bytes");
}

#[test]
fn carriage_returns_render_as_a_terminal_shows_them() {
    use super::render_cr;
    assert_eq!(render_cr("a\r\nb\r\n"), None);
    assert_eq!(render_cr("Progress 10%\rProgress 100%\nDone").unwrap(), "Progress 100%\nDone");
    assert_eq!(render_cr("abcdef\rXY").unwrap(), "XYcdef");
    assert_eq!(
        render_cr("P (1): 3 kB\rP (1): 14 kB    Downloaded from x\r\n").unwrap(),
        "P (1): 14 kB    Downloaded from x\r\n"
    );
}

#[test]
fn a_secret_found_after_a_pre_step_keeps_the_original_whole_and_unstored() {
    let dir = std::env::temp_dir().join(format!("pithio-test-{}", std::process::id()));
    let store = crate::store::Store::new(&dir).unwrap();
    let mut text = String::new();
    for i in 0..60 {
        text.push_str(&format!("deploy\tRun tests\t2026-11-27T11:30:{:02}.1Z step {i} done ok\n", i % 60));
    }
    text.push_str("deploy\tRun tests\t2026-11-27T11:31:00.1Z DB_PASSWORD=Zx81qPw7mN4rT2vY9sKe3\n");
    let raw_flag = crate::pipeline::safety::sensitive(&text);
    let r = super::process(&text, &store, &super::Settings::default(), None).unwrap();
    assert!(r.method.starts_with("safe("), "method {} (raw flagged: {raw_flag:?})", r.method);
    assert_eq!(r.text, text);
    let stored = std::fs::read_dir(dir.join("originals"))
        .map(|d| d.flatten().filter(|e| e.path().extension().is_some_and(|x| x == "txt")).count())
        .unwrap_or(0);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(stored, 0, "nothing may be stored");
}

#[test]
fn people_reduced_to_a_name_are_listed_in_full_once_and_complete_views_need_no_limit() {
    use super::{process, Settings};
    use crate::store::Store;
    let person = |login: &str, id: u64| {
        format!(
            r#"{{"login":"{login}","id":{id},"node_id":"MDQ6VXNlc{id}","avatar_url":"https://avatars.githubusercontent.com/u/{id}","url":"https://api.github.com/users/{login}","html_url":"https://github.com/{login}","followers_url":"https://api.github.com/users/{login}/followers","type":"User","user_view_type":"public","site_admin":false}}"#
        )
    };
    let items: Vec<String> = (0..60).map(|i| {
        let (l, id) = [("ann", 101), ("bob", 202), ("cy", 303)][i % 3];
        format!(r#"{{"sha":"{:040x}","commit":{{"message":"change number {i} with some words to make it longer"}},"author":{},"committer":{}}}"#, i * 7919, person(l, id), person("web-flow", 19864447))
    }).collect();
    let text = format!("[{}]", items.join(","));
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path()).unwrap();
    let short = Settings { full_view_tokens: 2500, ..Settings::default() };
    let o = process(&text, &store, &short, None).unwrap();
    assert!(o.text.contains("in full (every field), once each"), "{}", o.text);
    for v in ["MDQ6VXNlc303", "19864447", "MDQ6VXNlc19864447", "user_view_type", "https://github.com/bob"] {
        assert!(o.text.contains(v), "{v} missing");
    }
    assert!(!o.text.contains("/followers"), "API link templates stay removed");
    let flat: Vec<String> = (0..400)
        .map(|i| {
            format!(
                r#"{{"identifier":{i},"current_state":"{}","measured_count":{},"is_archived":false}}"#,
                ["open", "closed"][i % 2],
                i * 3
            )
        })
        .collect();
    let text = format!("[{}]", flat.join(","));
    let capped = Settings { full_view_tokens: 600, ..Settings::default() };
    assert_ne!(process(&text, &store, &capped, None).unwrap().method, "lossless(complete)");
    let open = Settings { complete_max_tokens: 40_000, ..capped };
    let o = process(&text, &store, &open, None).unwrap();
    assert_eq!(o.method, "lossless(complete)");
    assert!(o.text.contains("1197") && o.text.contains("level 1, lossless"));
}

#[test]
fn json_after_a_preamble_and_cut_off_keeps_every_complete_record() {
    let recs: Vec<String> = (0..5).map(|i| format!("{{\"id\": {i}, \"title\": \"issue {i}\"}}")).collect();
    let full = format!("Contents of https://x/api:\n[{}]\n", recs.join(","));
    let (pre, json, partial, _) = super::records::json_with_preamble(&full).unwrap();
    assert_eq!(pre, "Contents of https://x/api:");
    assert!(json.ends_with("]") && partial.is_empty());
    let cut = format!("Contents of https://x/api:\n[{},{{\"id\": 5, \"title\": \"iss\n\n<error>Content truncated. Call the fetch tool with a start_index of 100000 to get more content.</error>",
                      recs.join(","));
    let (_, json, partial, post) = super::records::json_with_preamble(&cut).unwrap();
    assert!(json.contains("\"id\": 4") && !json.contains("\"id\": 5"), "{json}");
    assert_eq!(partial, "{\"id\": 5, \"title\": \"iss");
    assert!(post.contains("Content truncated"));
    assert_eq!(super::records::json_with_preamble("[1, 2]"), None);
}

#[test]
fn ci_logs_use_the_strong_safety_rules_only() {
    let dir = std::env::temp_dir().join(format!("pithio-test-ci-{}", std::process::id()));
    let store = crate::store::Store::new(&dir).unwrap();
    let log = |extra: &str| {
        let mut t = String::new();
        for i in 0..60 {
            t.push_str(&format!(
                "build\tRun tests\t2026-11-27T11:30:{:02}.1Z step {i} finished without problems\n",
                i % 60
            ));
        }
        t.push_str(&format!("build\tRun tests\t2026-11-27T11:31:00.1Z {extra}\n"));
        t
    };
    let s = super::Settings::default();
    let id = log(&format!("CACHE: Linux-x64-{}", ["q8Rz", "T2vNw7Lk", "P4mXc9Bf", "J6hYd3Gs"].concat()));
    let r = super::process(&id, &store, &s, None).unwrap();
    assert!(r.method.starts_with("ci+"), "a random-looking id no longer blocks a CI log: {}", r.method);
    for secret in ["DB_PASSWORD=Zx81qPw7mN4rT2vY9sKe3".to_string(), format!("aws_key {}{}", "AKIA", "Q3EGRTZKD7NB5X2P")]
    {
        let t = log(&secret);
        let r = super::process(&t, &store, &s, None).unwrap();
        assert!(r.method.starts_with("safe("), "{secret}: {}", r.method);
        assert_eq!(r.text, t);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ci_log_prefixes_become_one_header_per_step() {
    let mut text = String::new();
    for i in 0..12 {
        text.push_str(&format!("build (ubuntu)\tRun tests\t2026-11-27T11:30:{i:02}.1234567Z line {i}\n"));
    }
    for i in 0..12 {
        text.push_str(&format!("build (ubuntu)\tPost Run\t2026-11-27T11:31:{i:02}.1Z FAIL test {i}\n"));
    }
    let (body, ..) = super::ci::ci_log(&text).unwrap();
    assert!(
        body.contains("== build (ubuntu) | Run tests | 2026-11-27 11:30:00-11:30:11 UTC ==\nline 0\nline 1"),
        "{body}"
    );
    assert!(body.contains("== build (ubuntu) | Post Run | 2026-11-27 11:31:00-11:31:11 UTC ==\nFAIL test 0"), "{body}");
    assert_eq!(super::ci::ci_log("plain text\nwithout timestamps\n"), None);
    let app: String =
        (0..40).map(|i| format!("2026-11-27T10:00:{:02}Z INFO processed order id={i}\n", i % 60)).collect();
    assert_eq!(super::ci::ci_log(&app), None);
    let raw_gh = format!("2026-11-27T10:00:00.1Z ##[group]Run tests\n{app}2026-11-27T10:01:00.1Z ##[endgroup]\n");
    assert!(super::ci::ci_log(&raw_gh).is_some());
}

#[test]
fn a_secret_line_is_shown_as_is_and_never_stored_while_the_rest_is_shortened() {
    use super::{Settings, Store};
    let secret = "export DB_PASSWORD=Zx81qPw7mN4/rT2#9q";
    let mut text = String::new();
    for i in 0..300 {
        text.push_str(&format!(
            "2026-11-28 10:00:{:02} INFO worker {} processed batch {} in 12 ms\n",
            i % 60,
            i % 7,
            i
        ));
        if i == 150 {
            text.push_str(secret);
            text.push('\n');
        }
    }
    text.push_str("2026-11-28 10:05:00 ERROR worker 3 failed: connection reset by peer\n");
    assert!(crate::pipeline::safety::sensitive(&text).is_some());
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path()).unwrap();
    let r = super::process(&text, &store, &Settings::default(), None).unwrap();
    assert!(r.method.contains("kept-secret-lines"), "{}", r.method);
    assert!(r.tokens_out < r.tokens_in / 2, "{} -> {}", r.tokens_in, r.tokens_out);
    assert!(r.text.contains(secret) && r.text.contains("ERROR worker 3 failed"), "{}", r.text);
    let handle =
        regex::Regex::new(r"pithio_more\(handle='([0-9a-f]{16})'").unwrap().captures(&r.text).unwrap()[1].to_string();
    let stored = store.get(&handle, 1, 10_000).unwrap();
    assert!(!stored.contains("Zx81qPw7mN4") && stored.contains("<<pithio-kept-line-152>>"), "stored copy leaks");
    assert!(stored.contains("processed batch 299"));
    let key =
        format!("{}-----BEGIN RSA PRIVATE KEY-----\nMIIEow{}\n-----END RSA PRIVATE KEY-----\n", text, "A".repeat(60));
    let r2 = super::process(&key, &store, &Settings::default(), None).unwrap();
    assert!(r2.text == key || r2.text.contains("-----BEGIN RSA PRIVATE KEY-----\nMIIEow"), "{}", r2.method);
}

#[test]
fn a_secret_line_that_the_digest_leaves_out_does_not_stop_the_rest() {
    use super::{Settings, Store};
    let secret = "export DB_PASSWORD=Zx81qPw7mN4/rT2#9q";
    let words = ["alpha", "bravo", "cedar", "delta", "ember", "fjord", "grove", "haven", "inlet", "joker"];
    let word = |n: usize| words[n % 10];
    let mut lines: Vec<String> = (0..3000)
        .map(|i| {
            let (a, b, c, d) = (word(i), word(i / 10), word(i / 100), word(i / 1000));
            format!("Dec 28 10:{:02}:{:02} host {a}{b}[{i}]: {c} {d} finished the {a} step of {b}", i / 60 % 60, i % 60)
        })
        .collect();
    lines[1400] = secret.to_string();
    let text = lines.join("\n") + "\n";
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path()).unwrap();
    let r = super::process(&text, &store, &Settings::default(), None).unwrap();
    assert!(r.method.contains("digest+kept-secret-lines"), "{}", r.method);
    assert!(r.tokens_out < r.tokens_in / 4, "{} -> {}", r.tokens_in, r.tokens_out);
    assert!(r.text.contains(&format!("1401: {secret}")) && !r.text.contains("pithio-kept-line"), "{}", r.text);
    for file in std::fs::read_dir(dir.path().join("originals")).unwrap().flatten() {
        assert!(!std::fs::read_to_string(file.path()).unwrap_or_default().contains("Zx81qPw7mN4"), "{file:?}");
    }
}

#[test]
fn a_secret_is_never_stored_when_it_is_coloured_repeated_or_behind_a_line_number() {
    use super::{Settings, Store};
    let secret = ["Zx81qPw7", "mN4/rT2#9q"].concat();
    let short = &secret[..6];
    let log = |i: usize| format!("2026-11-28 10:{:02}:{:02} INFO worker {} finished batch {i}", i / 60, i % 60, i % 7);
    let build = |i: usize| format!("   Compiling crate_{i} v1.{}.0", i % 20);
    let green = |line: String| format!("\x1b[32m{line}\x1b[0m");
    let cases: [(&str, Vec<String>, Vec<String>); 7] = [
        (
            "coloured line",
            (0..600).map(|i| green(log(i))).collect(),
            vec![format!("\x1b[33mDB_PASSWORD={secret}\x1b[0m")],
        ),
        ("coloured value", (0..600).map(log).collect(), vec![format!("DB_PASSWORD=\x1b[33m{secret}\x1b[0m")]),
        ("left out of the view", (0..600).map(build).collect(), vec![format!("DB_PASSWORD={secret}")]),
        (
            "repeated in a sentence",
            (0..600).map(log).collect(),
            vec![format!("DB_PASSWORD={secret}"), format!("2026-11-28 10:09:00 INFO signed in with {secret} again")],
        ),
        (
            "behind a file name",
            (0..600).map(log).collect(),
            vec![format!("src/settings.py:12:db_password = '{secret}'")],
        ),
        (
            "a quoted name behind a file name",
            (0..600).map(log).collect(),
            vec![format!("config.json:12:  \"db_password\": \"{secret}\"")],
        ),
        (
            "a short value repeated",
            (0..600).map(log).collect(),
            vec![format!("GET /v1/items?api_key={short}&page=2"), format!("retrying with {short} now")],
        ),
    ];
    for (name, mut lines, secret_lines) in cases {
        for (k, line) in secret_lines.iter().enumerate() {
            lines.insert(200 + 150 * k, line.clone());
        }
        let text = lines.join("\n") + "\n";
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let r = super::process(&text, &store, &Settings::default(), None).unwrap();
        assert!(r.tokens_out * 4 < r.tokens_in, "{name}: {} -> {} ({})", r.tokens_in, r.tokens_out, r.method);
        assert!(secret_lines.iter().all(|line| r.text.contains(line.as_str())), "{name}: {}", r.text);
        let handle = store.originals()[0].0.clone();
        store.put_shown(&handle, &r.text);
        assert_eq!(store.shown(&handle), None, "{name}");
        for file in std::fs::read_dir(dir.path().join("originals")).unwrap().flatten() {
            let kept = std::fs::read_to_string(file.path()).unwrap_or_default();
            assert!(!kept.contains(short), "{name}: {file:?}");
        }
    }
}

#[test]
fn a_changed_line_with_a_secret_keeps_its_sign() {
    use super::{Settings, Store};
    let context = |from: usize| {
        (from..from + 40).map(|i| format!("     value_{i} = request.get('field_{i}')\n")).collect::<String>()
    };
    let changed = "+    api_key = 'Zx81qPw7kkQ2mmT5vvB9ssL1'";
    let text = format!(
        "diff --git a/m.py b/m.py\n--- a/m.py\n+++ b/m.py\n@@ -1,81 +1,82 @@\n{}-    return old(value_1)\n+    return new(value_1)\n{changed}\n{}",
        context(0),
        context(40)
    );
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path()).unwrap();
    let r = super::process(&text, &store, &Settings::default(), None).unwrap();
    assert!(r.method.contains("kept-secret-lines"), "{}", r.method);
    assert!(r.text.lines().any(|l| l == changed), "{}", r.text);
}

#[test]
fn many_failed_items_keep_their_first_names_and_say_how_many_more() {
    use super::{Settings, Store};
    let rows: Vec<String> = (0..400)
        .map(|i| {
            let status = if i % 4 == 0 { "failed" } else { "ok" };
            format!(r#"{{"id": {i}, "name": "job-{i}", "status": "{status}", "ms": {}, "host": "h{}"}}"#, i * 7, i % 9)
        })
        .collect();
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path()).unwrap();
    let room = Settings { full_view_tokens: 1500, ..Settings::default() };
    let out = super::process(&rows.join("\n"), &store, &room, None).unwrap();
    assert!(out.text.contains("by kind: job-0 failed x1 (first: item 1), job-4 failed x1"), "{}", &out.text[..800]);
    assert!(out.text.contains("job-116 failed x1") && out.text.contains("and 70 more kinds"), "{}", &out.text[..2000]);
}

#[test]
fn a_capped_list_says_which_items_are_not_shown() {
    use super::{Settings, Store};
    let items: Vec<String> =
        (1..=101).map(|i| format!("{{\"id\":{i},\"name\":\"service {i}\",\"region\":\"eu-{}\"}}", i % 3)).collect();
    let text = format!("[{}]", items.join(","));
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path()).unwrap();
    let short = Settings { full_view_tokens: 600, ..Settings::default() };
    let r = super::process(&text, &store, &short, None).unwrap();
    assert!(
        r.text.starts_with("[pithio: NOTE level 3, focused: 101 items in total"),
        "{}",
        &r.text[..r.text.len().min(200)]
    );
    assert!(
        r.text.contains("showing only 30 (first)")
            && r.text.contains("items 31-101 are NOT shown here; do not guess them"),
        "{}",
        &r.text[..r.text.len().min(400)]
    );
    let r = super::process(&text, &store, &Settings::default(), None).unwrap();
    assert!(
        r.text.starts_with("[pithio: NOTE level 1, lossless: all 101 items are shown below"),
        "{}",
        &r.text[..r.text.len().min(200)]
    );
    assert!(r.text.contains("service 101") && r.tokens_out < r.tokens_in);
}

#[test]
fn a_table_too_large_to_show_names_every_group_with_its_rows() {
    use super::{Settings, Store};
    let mut csv = String::from("country,code,year,value\n");
    for (name, code) in [("Chad", "TCD"), ("Chile", "CHL"), ("China", "CHN")] {
        for y in 1900..2000 {
            csv.push_str(&format!("{name},{code},{y},{}\n", y * 37 % 1000));
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path()).unwrap();
    let r = super::process(&csv, &store, &Settings { full_view_tokens: 500, ..Settings::default() }, None).unwrap();
    assert_eq!(r.method, "table-capped");
    assert!(
        r.text.contains(
            "rows come in 3 groups of consecutive rows sharing country, code: Chad,TCD (rows 1-100); \
                             Chile,CHL (rows 101-200); China,CHN (rows 201-300)"
        ),
        "{}",
        &r.text[..600]
    );
}

#[test]
fn a_very_long_changelog_is_a_document_and_its_whole_output_fits_the_budget() {
    use super::{Settings, Store};
    let words = ["parser", "cache", "router", "build", "server", "client", "plugin", "config", "types", "docs"];
    let mut log = String::new();
    for v in (1..=400).rev() {
        log.push_str(&format!("## {}.{}.0 (2026-{:02}-{:02})\n\n", v / 40, v % 40, 1 + v % 12, 1 + v % 28));
        for k in 0..6 {
            log.push_str(&format!(
                "- Fix the {} when the {} reloads after a {} change ([#{}](https://github.com/x/y/pull/{}))\n",
                words[(v + k) % 10],
                words[(v * 3 + k) % 10],
                words[(v * 7 + k) % 10],
                v * 10 + k,
                v * 10 + k
            ));
        }
        log.push('\n');
    }
    assert_eq!(crate::detect::detect(&log), "prose", "bullets at the margin make a document, whatever they end with");
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path()).unwrap();
    let s = Settings::default();
    let r = super::process(&log, &store, &s, None).unwrap();
    assert_eq!(r.method, "prose-outline");
    assert!(r.tokens_out <= s.full_view_tokens, "{} tokens", r.tokens_out);
}

#[test]
fn a_long_document_without_focus_gets_an_outline_with_the_lines_of_each_part() {
    use super::{Settings, Store};
    let opens = ["Caching", "Requests", "Servers", "Clients", "Browsers", "Proxies"];
    let verbs = ["often", "rarely", "usually", "sometimes", "never"];
    let tails = ["Hence", "So", "Thus", "Therefore", "Again", "Clearly", "Notably"];
    let mut doc = String::new();
    for s in 1..=6 {
        doc.push_str(&format!("## Section {s}\n\n"));
        for p in 1..=4 {
            let k = s * 4 + p;
            doc.push_str(&format!(
                "{} {} the outcome in case {s}.{p}, as measured. It then adds detail number {p} about \
                                   topic {s}, which matters.\n{} {} {s}.{p} deserves a closer look later on.\n\n",
                opens[k % 6],
                verbs[k % 5],
                tails[k % 7],
                verbs[(k + 2) % 5]
            ));
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path()).unwrap();
    let r =
        super::process(&doc, &store, &Settings { full_view_tokens: 900, min_tokens: 50, ..Settings::default() }, None)
            .unwrap();
    assert_eq!(r.method, "prose-outline", "{}", r.text);
    assert!(r.text.starts_with(
        "[pithio: NOTE level 3, outline of 30 blocks: every heading, and every paragraph by its first sentence"
    ));
    for s in 1..=6 {
        assert!(r.text.contains(&format!("## Section {s}")));
    }
    let lines: Vec<&str> = doc.split('\n').collect();
    let l = r.text.lines().find(|l| l.contains("in case 3.2, as measured.")).unwrap();
    let range = l.split("[… lines ").nth(1).unwrap().trim_end_matches(']');
    let (a, z): (usize, usize) =
        (range.split('-').next().unwrap().parse().unwrap(), range.split('-').nth(1).unwrap().parse().unwrap());
    assert!(lines[a - 1].contains("in case 3.2, as measured.") && lines[z - 1].contains("3.2 deserves a closer look"));
    let r = super::process(&doc, &store, &Settings { min_tokens: 50, ..Settings::default() }, None).unwrap();
    assert_eq!(r.text, doc);
}

#[test]
fn repeated_paragraphs_are_shown_once_and_focus_selection_states_its_level() {
    use super::{Settings, Store};
    let notice = "This message and any attachments are confidential and intended only for the named recipient of it.";
    let (who, how) = (
        ["Ops", "Platform", "Support", "Release", "Data", "Security"],
        ["reports", "confirms", "notes", "says", "writes"],
    );
    let doc: String = (1..=30)
        .map(|i| {
            format!(
                "{} {} that the deploy of service {i} finished in {} seconds without errors.\n\n{}",
                who[i % 6],
                how[i % 5],
                i * 7,
                if i % 3 == 0 { format!("{notice}\n\n") } else { String::new() }
            )
        })
        .collect();
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path()).unwrap();
    let r = super::process(&doc, &store, &Settings { min_tokens: 50, ..Settings::default() }, None).unwrap();
    assert_eq!(r.method, "prose-repeats");
    assert!(r.text.contains("level 2, repeats only") && r.text.contains("9 repeated paragraphs shown once"));
    assert!(
        r.text.contains("the deploy of service 30 finished in 210 seconds")
            && r.text.contains("[same paragraph as line 7 above]")
    );
    let s = Settings { min_tokens: 50, full_view_tokens: 300, prose_min_tokens: 0, ..Settings::default() };
    let r = super::process(&doc, &store, &s, Some("service 17 deploy")).unwrap();
    assert!(
        r.text.starts_with("[pithio: NOTE level 3, focused: text: kept") && r.text.contains("service 17 finished"),
        "{}",
        r.text
    );
}

#[test]
fn large_fetched_source_gets_an_outline_but_a_local_file_never_does() {
    use super::{Settings, Store};
    let mut src = String::from("\"\"\"Billing service.\"\"\"\nimport json\nfrom decimal import Decimal\n\n");
    for c in 0..8 {
        src.push_str(&format!("class Account{c}:\n    rate = Decimal(\"0.{c}\")\n\n"));
        for m in 0..6 {
            src.push_str(&format!("    @property\n    def total_{m}(self, items):\n        value = sum(i.price for i in items) * {m}\n\
                                   \x20       if value > {c}00:\n            raise ValueError(\"limit {c}.{m}\")\n        return json.dumps(value)\n\n"));
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path()).unwrap();
    let s = Settings { full_view_tokens: 400, ..Settings::default() };
    let r = super::process(&src, &store, &s, None).unwrap();
    assert_eq!(r.method, "code-outline", "{}", &r.text[..300.min(r.text.len())]);
    let lines: Vec<&str> = src.split('\n').collect();
    let mut listed = 0;
    for l in r.text.lines() {
        if let Some((n, rest)) = l.trim_start().split_once(": ") {
            if let Ok(n) = n.parse::<usize>() {
                assert_eq!(lines[n - 1], rest, "line {n}");
                listed += rest.trim_start().starts_with("def ") as usize;
            }
        }
    }
    assert!(listed == 48 || r.text.contains("NOT listed"), "{listed}");
    assert!(!r.text.contains("raise ValueError"), "bodies are not shown");
    let local = super::process(&src, &store, &Settings { source_file: true, ..s }, None).unwrap();
    assert_eq!(local.text, src, "a local file the agent may edit passes whole");
}

#[test]
fn quoted_csv_with_lines_above_the_header_is_grouped_exactly() {
    use super::{Settings, Store};
    let mut csv =
        String::from("\"Data Source\",\"World Development Indicators\",\n\n\"Last Updated Date\",\"2026-11-30\",\n\n");
    csv.push_str("\"Country Name\",\"Country Code\",\"Indicator Name\",\"Year\",\"Value\",\n");
    for (name, code) in [("Chad", "TCD"), ("Korea, Rep.", "KOR"), ("Peru", "PER")] {
        for y in 1990..2030 {
            csv.push_str(&format!("\"{name}\",\"{code}\",\"Population, total\",\"{y}\",\"{}\",\n", y * 7919 % 100_003));
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path()).unwrap();
    let r = super::process(&csv, &store, &Settings::default(), None).unwrap();
    assert_eq!(r.method, "table-grouped(lossless)", "{}", &r.text[..400.min(r.text.len())]);
    assert!(
        r.text.contains("\"Data Source\",\"World Development Indicators\",\n\n\"Last Updated Date\""),
        "the lines above stay"
    );
    assert!(r.text.contains("> \"Korea, Rep.\",\"KOR\",\"Population, total\""));
    assert!(
        r.text.contains(&format!(
            "
\"2029\",\"{}\"
",
            2029 * 7919 % 100_003
        )),
        "the constant empty last column is grouped too"
    );
}

#[test]
fn json_lines_are_records_and_aligned_tables_lose_only_padding() {
    use super::{Settings, Store};
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path()).unwrap();
    let lines: String = (0..200)
        .map(|i| {
            format!(
                "{{\"ts\":\"2026-11-30T10:{:02}:00Z\",\"status\":{},\"path\":\"/api/item/{i}\",\"ms\":{}}}\n",
                i % 60,
                if i % 17 == 0 { 500 } else { 200 },
                i * 3 % 97
            )
        })
        .collect();
    let r = super::process(&lines, &store, &Settings::default(), None).unwrap();
    assert!(r.method.starts_with("ndjson+"), "{}", r.method);
    assert!(r.text.contains("one JSON object per line (200 lines)") && r.text.contains("/api/item/199"));
    let mut t = String::from("NAME                      READY   STATUS             RESTARTS   AGE\n");
    for i in 0..400 {
        let status = if i % 50 == 7 { "CrashLoopBackOff" } else { "Running" };
        t.push_str(&format!(
            "{:<26}{:<8}{:<19}{:<11}{}d\n",
            format!("web-{i:04x}-ab{}", i % 9),
            "1/1",
            status,
            i % 4,
            i % 30
        ));
    }
    let r = super::process(&t, &store, &Settings::default(), None).unwrap();
    assert_eq!(r.method, "aligned+table-grouped(lossless)", "READY is the same on every row: written once");
    let r = super::process(&t, &store, &Settings { full_view_tokens: 1500, ..Settings::default() }, None).unwrap();
    assert!(r.method.starts_with("aligned+table-capped"), "{}", r.method);
    assert!(
        r.text.contains("NAME|READY|STATUS|RESTARTS|AGE") && r.text.contains("STATUS: Running 392, CrashLoopBackOff 8"),
        "{}",
        &r.text[..600]
    );
    let mut svc = String::from("Status   Name               DisplayName\n------   ----               -----------\n");
    for i in 0..300 {
        let (status, name) = (if i % 3 == 0 { "Stopped" } else { "Running" }, format!("svc{i}"));
        svc.push_str(&format!("{status:<9}{name:<19}Service number {i} host\n"));
    }
    let r = super::process(&svc, &store, &Settings::default(), None).unwrap();
    assert_eq!(r.text, svc, "{}", r.method);
    let r = super::process(&svc, &store, &Settings { full_view_tokens: 800, ..Settings::default() }, None).unwrap();
    assert!(r.text.contains("Running|svc1|Service number 1 host"), "values with spaces stay whole: {}", &r.text[..300]);
}

#[test]
fn right_aligned_number_columns_split_cleanly() {
    use super::{Settings, Store};
    let mut t = format!(
        "{:<4}{:>25}{:>9} {}\n{:<4}{:>25}{:>9} {}\n",
        "Mode", "LastWriteTime", "Length", "Name", "----", "-------------", "------", "----"
    );
    for i in 0..900u64 {
        let size = i * 7919 % 9_999_991 + 1;
        t.push_str(&format!(
            "-a----   {:>2}/{:02}/2026  {:>2}:{:02} PM {:>8} file{i}.dll\n",
            1 + i % 12,
            1 + i % 28,
            1 + i % 12,
            i % 60,
            size
        ));
    }
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path()).unwrap();
    let r = super::process(&t, &store, &Settings::default(), None).unwrap();
    assert!(r.method.starts_with("aligned+"), "{}", r.method);
    let size = 7919 * 5 + 1;
    assert!(r.text.contains(&format!("|{size}|file5.dll")), "{}", &r.text[..r.text.len().min(800)]);
}

#[test]
fn a_log_too_large_for_its_repeats_view_gets_a_digest_within_the_budget() {
    use super::{Settings, Store};
    let mut log = String::new();
    for i in 0..1500u32 {
        let req = format!(
            "{:08x}-{:04x}-4{:03x}-8{:03x}-{:012x}",
            i.wrapping_mul(2654435761),
            i % 65535,
            i % 4095,
            (i * 7) % 4095,
            u64::from(i) * 977
        );
        let path = ["servers/detail", "flavors", "images", "os-keypairs"][(i % 4) as usize];
        let level = if i % 97 == 0 { "ERROR" } else { "INFO" };
        log.push_str(&format!("2026-11-30 10:{:02}:{:02}.{:03} {level} api.server [req-{req}] 10.0.{}.{} \"GET /v2/{:032x}/{path}\" status: {} time: 0.{}\n",
                              i / 60 % 60, i % 60, i % 1000, i % 7, i % 200, u128::from(i) * 7919, if level == "ERROR" { 500 } else { 200 }, i * 37 % 9999));
    }
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path()).unwrap();
    let r = super::process(&log, &store, &Settings::default(), None).unwrap();
    assert!(r.method == "logs-digest" || r.method == "fields-digest", "{}", r.method);
    assert!(r.tokens_out <= Settings::default().full_view_tokens, "{} tokens", r.tokens_out);
    assert!(r.text.starts_with("[pithio: NOTE level 3, focused: 1500 lines"), "{}", &r.text[..200]);
    let lines: Vec<&str> = log.split('\n').collect();
    for (i, l) in lines.iter().enumerate().filter(|(_, l)| l.contains(" ERROR ")) {
        assert!(
            r.text.contains(&format!("{}: {l}", i + 1)) || r.text.contains("kind of line naming a problem"),
            "problem line {}",
            i + 1
        );
    }
    assert!(
        regex::Regex::new(r"\[… lines \d+-\d+ NOT shown: \d+ lines").unwrap().is_match(&r.text),
        "every gap says how many lines it holds"
    );
}

fn log_with_traces(frames: usize) -> String {
    let mut log = String::new();
    for i in 0..900usize {
        let name: String = (0..6).map(|k| char::from(b'a' + ((i * 7 + k * k * 5 + i / 26 * k) % 26) as u8)).collect();
        log.push_str(&format!("2026-12-23 10:00:00 INFO loaded plugin {name} for the {name} job in its own folder\n"));
        if i == 400 || i == 600 {
            log.push_str("Traceback (most recent call last):\n");
            for f in 0..frames {
                log.push_str(&format!(
                    "  File \"/srv/app/step_{f}.py\", line {}, in step_{f}\n    run_{f}(job)\n",
                    f + 10
                ));
            }
            log.push_str("ValueError: the job has no owner\n");
        }
    }
    log
}

#[test]
fn a_log_digest_shows_every_different_line_of_its_stack_traces_or_says_how_many_are_missing() {
    use super::{Settings, Store};
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path()).unwrap();
    let settings = Settings { full_view_tokens: 3000, ..Settings::default() };
    for (frames, complete) in [(12, true), (400, false)] {
        let log = log_with_traces(frames);
        let r = super::process(&log, &store, &settings, None).unwrap();
        assert_eq!(r.method, "logs-digest");
        assert!(r.tokens_out <= settings.full_view_tokens, "{} tokens", r.tokens_out);
        let shown = (0..frames).filter(|f| r.text.contains(&format!("step_{f}.py\", line "))).count();
        assert_eq!(shown == frames, complete, "{shown} of {frames} frames");
        assert_eq!(r.text.contains("; every different line of the stack traces"), complete);
        assert_eq!(r.text.contains(" of the stack traces NOT shown"), !complete);
        assert!(r.text.contains("ValueError: the job has no owner"));
        assert_eq!(r.text.matches("File \"/srv/app/step_0.py\"").count(), 1, "a repeated trace is shown once");
        let checked = crate::audit::contract::check(&log, &r.text, &r.method, &Store::handle(&log));
        assert_eq!(checked.failure, None);
        assert!(crate::audit::answer_lines(&log, &r.text, &r.method).unwrap().missing.is_empty());
        let unsaid = r.text.replace(" of the stack traces NOT shown", "");
        let missing = crate::audit::answer_lines(&log, &unsaid, &r.method).unwrap().missing;
        assert_eq!(missing.is_empty(), complete, "a hidden frame must be announced");
    }
}

#[test]
fn a_log_digest_says_which_lines_it_cut_and_a_few_huge_lines_pass_whole() {
    use super::{Settings, Store};
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path()).unwrap();
    let settings = Settings { full_view_tokens: 3000, ..Settings::default() };
    let mut log = log_with_traces(3);
    log.push_str(&format!("2026-12-23 10:00:00 ERROR reply rejected: {}\n", "field 12 is wrong, ".repeat(60)));
    let r = super::process(&log, &store, &settings, None).unwrap();
    assert_eq!(r.method, "logs-digest");
    assert!(r.text.contains("; 1 long line cut, marked with '…' at the end; "), "{}", &r.text[..600]);
    let huge = format!("ERROR {{\"output\":\"{}\nWARN done\n", "part 7 failed, see the log; ".repeat(900));
    let r = super::process(&huge, &store, &settings, None).unwrap();
    assert_eq!((r.text.as_str(), r.tokens_in), (huge.as_str(), r.tokens_out), "{}", r.method);
}

fn numbers_lead_to_the_original(view: &str, handle: &str, store: &super::Store) -> usize {
    let line = regex::Regex::new(r"(?m)^([0-9]+): (.{8,})$").unwrap();
    let mut read = 0;
    for c in line.captures_iter(view) {
        let page = store.get(handle, c[1].parse().unwrap(), 1).unwrap();
        assert!(page.contains(c[2].trim_end_matches('…')), "line {} is {page}, the view says {}", &c[1], &c[2]);
        read += 1;
    }
    read
}

#[test]
fn line_numbers_in_a_digest_of_a_rewritten_log_are_those_of_the_original() {
    use super::{Settings, Store};
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path()).unwrap();
    let settings = Settings { full_view_tokens: 2500, ..Settings::default() };
    let log = log_with_traces(6);
    let mut ci = String::new();
    for (i, l) in log.lines().enumerate() {
        let step = ["Set up", "Build", "Test"][i / 320];
        if i % 90 == 10 {
            ci.push_str(&format!("job\t{step}\t2026-12-23T10:00:00.1000000Z ##[group]Download part {i}\n"));
            for k in 0..9 {
                ci.push_str(&format!("job\t{step}\t2026-12-23T10:00:00.1000000Z fetched piece {k}\n"));
            }
        }
        let l = l.trim_start_matches("2026-12-23 10:00:00 ");
        ci.push_str(&format!("job\t{step}\t2026-12-23T10:{:02}:{:02}.1000000Z {l}\n", i / 60, i % 60));
    }
    let mut maven = String::from("[INFO] Scanning for projects...\n[INFO] \n[INFO] ----------< a:b >----------\n");
    for (i, l) in log.lines().enumerate() {
        maven.push_str(&if i % 7 == 0 { "[INFO] \n".to_string() } else { format!("{l}\n") });
    }
    let gap = regex::Regex::new(r"(?m)^\[… lines ([0-9]+)-([0-9]+) NOT shown: ([0-9]+) lines").unwrap();
    for (text, step) in [(ci, "ci+"), (maven, "build+")] {
        let r = super::process(&text, &store, &settings, None).unwrap();
        assert_eq!(r.method, format!("{step}logs-digest"));
        assert!(numbers_lead_to_the_original(&r.text, &Store::handle(&text), &store) > 10, "{}", &r.text);
        let checked = crate::audit::contract::check(&text, &r.text, &r.method, &Store::handle(&text));
        assert_eq!(checked.failure, None);
        assert!(crate::audit::answer_lines(&text, &r.text, &r.method).unwrap().missing.is_empty());
        for c in gap.captures_iter(&r.text) {
            let n = |k: usize| c[k].parse::<usize>().unwrap();
            assert_eq!(n(2) + 1 - n(1), n(3));
            assert!(!r
                .text
                .lines()
                .any(|l| l.starts_with(&format!("{}: ", n(1))) || l.starts_with(&format!("{}: ", n(2)))));
        }
    }
}

#[test]
fn a_search_with_too_many_files_says_how_many_it_lists_and_the_audit_counts_the_rest() {
    use super::{Settings, Store};
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path()).unwrap();
    let mut hits: String = (0..900)
        .map(|i| format!("services/part-{}/src/handlers/failed_job_{i}.rs:{}:  // error {i}\n", i / 9, i + 3))
        .collect();
    hits.push_str("LICENSE:11:is distributed without errors\nrg: ./secret: Access is denied. (os error 5)\n");
    hits.push_str("src/a.rs-7-around it\n");
    let r = super::process(&hits, &store, &Settings { full_view_tokens: 2000, ..Settings::default() }, None).unwrap();
    assert_eq!(r.method, "search-focused");
    assert!(
        r.text.contains(" of the 901 files, each with its number of matches and their line numbers:]"),
        "{}",
        &r.text[..700]
    );
    assert!(r.text.contains("; no matching line is shown; ") && !r.text.contains("every file"));
    assert!(r
        .text
        .contains("\nrg: ./secret: Access is denied. (os error 5)\n[… 1 line around the matches NOT shown]\n"));
    let missing = |view: &str| crate::audit::answer_lines(&hits, view, &r.method).unwrap().missing.len();
    assert_eq!(missing(&r.text), 0);
    let with_one_shown = format!("services/part-99/src/handlers/failed_job_x.rs:3:a line shown as it is\n{}", r.text);
    let one_more = format!("{hits}services/part-99/src/handlers/failed_job_x.rs:3:a line shown as it is\n");
    assert!(crate::audit::answer_lines(&one_more, &with_one_shown, &r.method).unwrap().missing.is_empty());
    let more = regex::Regex::new(r"\[… ([0-9]+) more files").unwrap();
    assert!(missing(&more.replace(&r.text, "[… 7 more files")) > 0, "a wrong count is not a declaration");
}

#[test]
fn a_view_inside_another_names_its_original_once() {
    use super::{Settings, Store};
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path()).unwrap();
    let rows: String = (0..40)
        .map(|i| format!("  \"job-{i}\": {{\r\n    \"local\": {i},\r\n    \"offered\": 4\r\n  }},\r\n"))
        .collect();
    let text = format!("\rLoading:   0%\rLoading: 100%\r\nLoaded the jobs\r\n{{\r\n{rows}  \"end\": 1\r\n}}\r\n");
    let r = super::process(&text, &store, &Settings::default(), None).unwrap();
    assert_eq!(r.method, "crlf+cr+preamble+shaped");
    assert_eq!(r.text.matches("pithio_more(handle=").count(), 1, "{}", r.text);
    assert!(r.text.contains(&format!("original {} tokens", r.tokens_in)));
    assert!(!r.text.contains(") ("), "{}", &r.text[..400]);
    let shown = crate::pipeline::more(&Store::handle(&text));
    assert!(r.text.contains(&shown));
}

#[test]
fn an_aligned_table_says_that_its_rule_and_blank_lines_are_left_out() {
    use super::{Settings, Store};
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path()).unwrap();
    let row = |a: &str, b: &str, c: &str| format!("{a:<40}{b:<40}{c}\n");
    let mut text = row("Directory", "Name", "Mode") + &row("---------", "----", "----");
    for i in 0..60 {
        text += &row(&format!("src/part-{}", i / 20), &format!("file-{i}.rs"), "-a---");
        if i == 30 {
            text.push('\n');
        }
    }
    let r = super::process(&text, &store, &Settings::default(), None).unwrap();
    assert!(r.method.starts_with("aligned"), "{}", r.method);
    let said = "; the rule under the header omitted; blank lines omitted; trailing line ending omitted";
    assert!(r.text.contains(said), "{}", &r.text[..300]);
    let view =
        r.text.replace(&crate::pipeline::more(&Store::handle(&text)), &format!("handle {}", Store::handle(&text)));
    let check = |shown: &str| crate::audit::contract::check(&text, shown, &r.method, &Store::handle(&text)).failure;
    assert_eq!(check(&view), None);
    assert!(check(&view.replace("; blank lines omitted", "")).is_some());
    assert!(check(&view.replace("file-7.rs", "file-8.rs")).is_some());
}

#[test]
fn nested_lists_are_cut_with_paths_that_fetch_the_rest() {
    use super::{Settings, Store};
    let comps: Vec<String> = (0..60)
        .map(|c| {
            let lic: Vec<String> = (0..40)
                .map(|l| format!("{{\"id\":\"LIC-{c}-{l}\",\"text\":\"license text number {l} of component {c}\"}}"))
                .collect();
            format!("{{\"name\":\"component-{c}\",\"version\":\"1.{c}.0\",\"licenses\":[{}]}}", lic.join(","))
        })
        .collect();
    let doc =
        format!("{{\"bomFormat\":\"CycloneDX\",\"metadata\":{{\"tool\":\"x\"}},\"components\":[{}]}}", comps.join(","));
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path()).unwrap();
    let s = Settings { full_view_tokens: 3000, ..Settings::default() };
    let r = super::process(&doc, &store, &s, None).unwrap();
    assert!(r.method.contains("+nested"), "{}", r.method);
    assert!(r.tokens_out <= 3000 + 300, "{} tokens", r.tokens_out);
    let m = r.text.split("pithio more --item N --path '").nth(1).expect("a list marker");
    let path = m.split('\'').next().unwrap();
    let first = m.split("(N = ").nth(1).unwrap().split("..").next().unwrap().parse::<usize>().unwrap();
    let handle = r.text.split("pithio_more(handle='").nth(1).unwrap().split('\'').next().unwrap();
    let got = store.item_in(handle, Some(path), first, &[]).unwrap();
    let c: usize = path.split('[').nth(1).unwrap().trim_end_matches("].licenses").parse().unwrap();
    assert!(got.contains(&format!("LIC-{c}-{}", first - 1)), "{path} item {first}: {got}");
}

#[test]
fn config_files_are_never_folded_like_logs_and_logs_with_list_marks_stay_logs() {
    use super::{Settings, Store};
    use crate::detect::detect;
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path()).unwrap();
    let manifest: String = (0..60)
        .map(|i| format!("- name: worker-{i}\n  image: registry.local/app:{}\n  replicas: {}\n", i % 3, i % 4))
        .collect();
    assert_eq!(detect(&manifest), "config");
    let r = super::process(&manifest, &store, &Settings::default(), None).unwrap();
    assert_eq!(r.text, manifest, "{}", r.method);
    let log: String = (0..80).map(|i| format!("- 11315664{i:02} 2005.11.09 dn{} Nov 9 12:01:{:02} dn{}/dn{} crond[{}]: (root) CMD (run-parts /etc/cron.hourly)\n",
                                               i % 9, i % 60, i % 9, i % 9, 2900 + i)).collect();
    assert_ne!(detect(&log), "config");
    let go: String = (0..12).map(|i| format!("func handler{i}(w http.ResponseWriter, r *http.Request) {{\n\tcfg := Config{{\n\t\tName: \"svc{i}\",\n\t\tPort: {},\n\t}}\n\tserve(w, r, cfg)\n}}\n\n", 8000 + i)).collect();
    assert_eq!(detect(&go), "code");
    let big: String = (0..900)
        .map(|i| {
            format!(
                "service{i}:\n  image: registry.local/svc{i}:1.{i}\n  env:\n    - name: MODE\n      value: \"{}\"\n",
                i % 5
            )
        })
        .collect();
    let r = super::process(&big, &store, &Settings::default(), None).unwrap();
    assert_eq!(r.method, "config-outline");
    let lines: Vec<&str> = big.split('\n').collect();
    for l in r.text.lines().filter_map(|l| l.split_once(": ").filter(|(n, _)| n.trim().parse::<usize>().is_ok())) {
        assert_eq!(lines[l.0.trim().parse::<usize>().unwrap() - 1], l.1);
    }
    assert!(r.text.starts_with("[pithio: NOTE level 3, outline of a config or markup file"));
}

#[test]
fn field_lines_keep_their_values_and_logs_with_fixed_words_stay_logs() {
    use super::{Settings, Store};
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path()).unwrap();
    let paths = ["/", "/login", "/api/items", "/static/app.js", "/search"];
    let mut log = String::new();
    for i in 0..2000 {
        let status = if i == 1234 {
            503
        } else if i % 41 == 0 {
            404
        } else {
            200
        };
        log.push_str(&format!("10.0.{}.{} - - [01/Dec/2026:10:{:02}:{:02} +0000] \"GET {}?q={i} HTTP/1.1\" {status} {} \"-\" \"Mozilla/5.0\"\n",
                              i % 9, i % 250, i / 60 % 60, i % 60, paths[i % 5], 500 + i % 777));
    }
    let r = super::process(&log, &store, &Settings::default(), None).unwrap();
    assert_eq!(r.method, "fields-digest");
    assert!(r.tokens_out <= Settings::default().full_view_tokens);
    let l1235 = log.lines().nth(1234).unwrap();
    assert!(r.text.contains(&format!("1235: {l1235}")), "the single 503 is shown exactly");
    assert!(
        r.text.contains("200 1950") && r.text.contains("404 49") && r.text.contains("503 1"),
        "exact counts per status"
    );
    assert!(r.text.contains("[addresses in the lines NOT shown"));
    let app: String = (0..300)
        .map(|i| format!("2026-12-01 10:00:{:02} INFO worker {} processed batch {} in 12 ms\n", i % 60, i % 7, i))
        .collect();
    assert!(super::process(&app, &store, &Settings::default(), None).unwrap().method.starts_with("logs-collapsed"));
    let tests: String = (0..300).map(|i| format!("test tests::case_{i} ... ok\n")).collect();
    assert!(super::process(&tests, &store, &Settings::default(), None).unwrap().tokens_out < 1000);
}

#[test]
fn an_original_is_stored_only_when_the_text_given_refers_to_it() {
    use super::{Settings, Store};
    use crate::hook::{trim_from, Ctx};
    let settings = Settings::default();
    let line = |i: usize| {
        format!("2026-12-01 10:00:{:02} INFO request served id={i} from the cache of shop {}\n", i % 60, i % 7)
    };
    let mut stored = 0;
    for n in [8, 10, 12, 14, 16, 20, 30, 60, 200] {
        let text: String =
            (0..n).map(line).chain(["=====\n".repeat(3), "a closing line of text\n".repeat(4)]).collect();
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let engine = super::process(&text, &store, &settings, None).unwrap();
        assert_eq!(store.originals().is_empty(), engine.text == text, "{n} lines: {}", engine.method);
        store.forget();
        let mut ctx = Ctx { store: &store, settings: &settings, notes: Vec::new() };
        let view = trim_from(&text, "Bash", Some("tail app.log"), &mut ctx).unwrap();
        let kept: Vec<String> = store.originals().into_iter().map(|(h, _, _)| h).collect();
        assert_eq!(kept.len(), usize::from(view.is_some()), "{n} lines");
        if let Some(view) = view {
            assert!(view.contains(&kept[0]) && store.original_text(&kept[0]).as_deref() == Some(&text[..]));
            stored += 1;
        }
    }
    assert!((1..9).contains(&stored), "some of these are shortened and some are not: {stored}");
}

#[test]
fn only_repeated_events_are_folded_and_rows_of_numbers_stay_whole() {
    use super::{Settings, Store};
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path()).unwrap();
    let run = |text: &str| super::process(text, &store, &Settings::default(), None).unwrap();
    let mut metrics = String::from("=====\nthreshold direction model bss auc\n");
    for i in 0..36 {
        metrics.push_str(&format!(
            "  buy down {} lr {}.{:03} {}.{:03}\n",
            100 + i,
            i % 2,
            i * 7 % 1000,
            i % 3,
            i * 13 % 1000
        ));
    }
    let listing: String = (0..60).map(|i| format!("sandbox.2026-06-{:02}.{i}.log\n", i % 30 + 1)).collect();
    let hashes: String =
        (0..40).map(|i| format!("----- {:08x}{:08x} -> {:08x}\n", i * 7919 + 1, i * 104729 + 3, i * 31 + 5)).collect();
    for data in [&metrics, &listing, &hashes] {
        let r = run(data);
        for line in data.lines() {
            assert!(r.text.contains(line), "{} hid {line}", r.method);
        }
    }
    let mut log = String::new();
    for i in 0..200 {
        let status = if i == 120 { 500 } else { 200 };
        log.push_str(&format!(
            "2026-12-01 10:{:02}:{:02} INFO request served id={i} status={status}\n",
            i / 60,
            i % 60
        ));
        if i % 50 == 7 {
            log.push_str(&format!("2026-12-01 10:{:02}:{:02} ERROR batch {i} failed\n", i / 60, i % 60));
        }
    }
    let r = run(&log);
    assert!(r.method == "logs-collapsed(lossy)" && r.tokens_out * 5 < r.tokens_in, "{} {}", r.method, r.tokens_out);
    assert!(r.text.contains("id=120 status=500"), "{}", r.text);
    for i in [7, 57, 107, 157] {
        assert!(r.text.contains(&format!("ERROR batch {i} failed")), "{}", r.text);
    }
}

#[test]
fn a_wide_table_fits_the_budget_and_names_every_column_with_its_range() {
    use super::{Settings, Store};
    let cols: Vec<String> = (0..120).map(|c| format!("metric_{c}")).collect();
    let mut csv = format!("country,year,{}\n", cols.join(","));
    for r in 0..400 {
        let vals: Vec<String> = (0..120).map(|c| format!("{}.{}", (r * 31 + c * 7) % 997, c % 10)).collect();
        csv.push_str(&format!("Country{},{},{}\n", r / 20, 1900 + r % 20, vals.join(",")));
    }
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path()).unwrap();
    let s = Settings::default();
    let r = super::process(&csv, &store, &s, None).unwrap();
    assert_eq!(r.method, "table-capped");
    assert!(r.tokens_out <= s.full_view_tokens, "{} tokens", r.tokens_out);
    let named = cols.iter().filter(|c| r.text.contains(&format!("{c}: min "))).count();
    assert!(named >= 60, "a range for most columns, not 8: {named}");
}

#[test]
fn search_results_are_grouped_exactly_or_indexed_by_file() {
    use super::{Settings, Store};
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path()).unwrap();
    let mut small = String::new();
    for f in 0..6 {
        for n in 0..8 {
            small.push_str(&format!(
                "src/services/payments/module_{f}/handlers.py:{}:    result = process_order(order_{n}, retries=3)\n",
                10 + n * 7
            ));
        }
    }
    let r = super::process(&small, &store, &Settings::default(), None).unwrap();
    assert_eq!(r.method, "search-grouped(lossless)");
    for input in [small.clone(), small.replace('\n', "\r\n"), small.trim_end().replace('\n', "\r\n")] {
        let out = super::process(&input, &store, &Settings::default(), None).unwrap();
        let check = |view: &str| crate::audit::contract::check(&input, view, &out.method, &Store::handle(&input));
        assert!(check(&out.text).declared_formatting);
        assert!(check(&out.text.replace("CRLF rendered as LF", "formatted")).failure.is_some());
        assert!(check(&out.text.replace("process_order", "other_order")).failure.is_some());
    }
    assert!(r.text.contains(
        "src/services/payments/module_3/handlers.py\n  10:     result = process_order(order_0, retries=3)\n  17:"
    ));
    let big = |files: usize| -> String {
        let mut s = String::new();
        for f in 0..files {
            for n in 0..12 {
                s.push_str(&format!(
                    "lib/pkg_{f}/core.py:{}: return compute_value(x_{n}, y_{f}, mode='fast')  # step {n}\n",
                    5 + n * 11
                ));
            }
        }
        s
    };
    let r = super::process(&big(100), &store, &Settings::default(), None).unwrap();
    assert_eq!(r.method, "search-focused");
    assert!(r.tokens_out <= Settings::default().full_view_tokens);
    assert!(r.text.contains("lib/pkg_99/core.py (12): 5,16,27"), "every file with its count and line numbers");
    let r = super::process(&big(400), &store, &Settings::default(), None).unwrap();
    assert!(r.tokens_out <= Settings::default().full_view_tokens && r.text.contains(" of the 400 files listed"));
    let log: String = (0..60)
        .map(|i| {
            format!("nova-api.log.1.2017-05-16_13:53:{:02} 2017-05-16 00:00:{:02} INFO request {i}\n", i % 60, i % 60)
        })
        .collect();
    assert!(!crate::detect::search::is_search(&log));
}

#[test]
fn a_level_2_shaped_view_verifies_its_rows_removals_and_counts() {
    use super::{process, Settings};
    use crate::store::Store;
    let items: Vec<String> = (0..40)
        .map(|i| format!(r#"{{"id":{i},"name":"item-{i}","status":"{}"}}"#, if i % 2 == 0 { "open" } else { "closed" }))
        .collect();
    let text = format!(r#"{{"data":[{}],"next":null}}"#, items.join(","));
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path()).unwrap();
    let out = process(&text, &store, &Settings::default(), None).unwrap();
    assert_eq!(out.method, "shaped+summary", "{}", out.text);
    assert!(
        out.text.starts_with(
            "[pithio: NOTE level 2, every item shown: all 40 items are shown below (no item left out); \
             value counts over all 40 items: status: closed 20, open 20]"
        ),
        "{}",
        &out.text[..out.text.find('\n').unwrap()]
    );
    let check = |view: &str| crate::audit::contract::check(&text, view, &out.method, &Store::handle(&text));
    let pass = check(&out.text);
    assert!(pass.failure.is_none(), "{:?}", pass.failure);
    assert!(!pass.declared_formatting);

    let lines: Vec<&str> = out.text.split('\n').collect();
    assert!(check(&lines.join("\n")).failure.is_none(), "the view reassembled without a change must pass");
    let table = lines.iter().position(|l| l.contains(" = table ")).unwrap();
    let footer = lines.iter().position(|l| l.starts_with("[pithio: removed")).unwrap();
    assert!(lines[footer - 1].starts_with("40|"));
    let mut missing: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
    missing.remove(footer - 1);
    missing[table] = missing[table].replacen("table 40 rows", "table 39 rows", 1);
    let missing = check(&missing.join("\n"));
    assert!(missing.failure.is_some(), "a missing row must still fail");

    let wrong_items = out.text.replace("all 40 items are shown below", "all 39 items are shown below");
    assert!(check(&wrong_items).failure.is_some(), "a wrong item count must still fail");
    let wrong_values = out.text.replace("status: closed 20, open 20", "status: closed 19, open 21");
    assert!(check(&wrong_values).failure.is_some(), "a wrong value count must still fail");
    let wrong_removal = out
        .text
        .replace(r#"empty field (null, "", [] or {}) 1 (next)"#, r#"empty field (null, "", [] or {}) 2 (next)"#);
    assert!(check(&wrong_removal).failure.is_some(), "a wrong removal count must still fail");
}

fn people_input(rows: usize, authors: usize) -> String {
    let items: Vec<String> = (0..rows)
        .map(|i| {
            format!(
                r#"{{"id":{i},"name":"item-{i}","author":{{"login":"writer-{}","id":{},"type":"User","site_admin":false}}}}"#,
                i % authors,
                100 + i % authors
            )
        })
        .collect();
    format!(r#"{{"data":[{}],"next":null}}"#, items.join(","))
}

#[test]
fn a_level_2_person_appendix_must_match_the_original() {
    use super::{process, Settings};
    use crate::store::Store;
    let text = people_input(30, 6);
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path()).unwrap();
    let out = process(&text, &store, &Settings::default(), None).unwrap();
    assert_eq!(out.method, "shaped+summary", "{}", out.text);
    let separator = "[pithio: every person reduced to a name above, in full (every field), once each:]";
    assert!(out.text.contains(separator), "{}", out.text);
    let check = |view: &str| crate::audit::contract::check(&text, view, &out.method, &Store::handle(&text));
    assert!(check(&out.text).failure.is_none(), "{:?}", check(&out.text).failure);

    let people = out.text.split(separator).nth(1).unwrap();
    assert!(people.contains("6|writer-5|105"), "{people}");
    let gone = out.text.replace("\n6|writer-5|105\n", "\n");
    assert!(check(&gone).failure.is_some(), "a missing person row must still fail");
    let gone_consistent = gone.replace("table 6 rows", "table 5 rows");
    assert!(check(&gone_consistent).failure.is_some(), "a missing row and a matching row count must still fail");
    assert!(
        check(&out.text.replace("table 6 rows", "table 9 rows")).failure.is_some(),
        "a wrong person count must fail"
    );
    assert!(check(&out.text.replace("6|writer-5|105", "6|writer-5|999")).failure.is_some(), "a changed id must fail");
    let garbage = out.text.replace("\"§1\"\n\n§1 = table 6 rows", "the people, somewhere");
    assert!(check(&garbage).failure.is_some(), "an appendix that does not parse must fail");
    let extra = out.text.replace(&format!("{separator}\n"), &format!("an extra paragraph\n{separator}\n"));
    assert!(check(&extra).failure.is_some(), "an extra paragraph before the appendix must fail");
    let extra_after = out.text.replace("\n[pithio: removed", "\n[pithio: another note here]\n[pithio: removed");
    assert!(check(&extra_after).failure.is_some(), "an extra paragraph after the appendix must fail");
    assert!(check(&out.text.replace("\n30|29|item-29|writer-5\n", "\n")).failure.is_some());
}

#[test]
fn a_level_2_person_appendix_written_as_json_must_match_the_original() {
    use super::{process, Settings};
    use crate::store::Store;
    let text = people_input(30, 3);
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path()).unwrap();
    let out = process(&text, &store, &Settings::default(), None).unwrap();
    assert_eq!(out.method, "shaped+summary", "{}", out.text);
    let person = |i: usize| format!(r#"{{"login":"writer-{i}","id":{},"type":"User","site_admin":false}}"#, 100 + i);
    let people = format!("[{},{},{}]", person(0), person(1), person(2));
    assert!(out.text.contains(&format!("\n{people}\n[pithio: removed or simplified")), "{}", out.text);
    let check = |view: &str| crate::audit::contract::check(&text, view, &out.method, &Store::handle(&text));
    assert!(check(&out.text).failure.is_none(), "{:?}", check(&out.text).failure);
    let one_less = out.text.replace(",{\"login\":\"writer-2\",\"id\":102,\"type\":\"User\",\"site_admin\":false}", "");
    assert!(check(&one_less).failure.is_some(), "a missing person must still fail");
    assert!(check(&out.text.replace("\"id\":102", "\"id\":999")).failure.is_some(), "a changed id must fail");
}

#[test]
fn a_level_2_view_without_a_summary_verifies_every_row() {
    use super::{process, Settings};
    use crate::store::Store;
    let items: Vec<String> = (0..60).map(|i| format!(r#"{{"id":{i},"name":"item-{i}"}}"#)).collect();
    let text = format!(r#"{{"data":[{}],"next":null}}"#, items.join(","));
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path()).unwrap();
    let out = process(&text, &store, &Settings { min_tokens: 0, ..Settings::default() }, None).unwrap();
    assert_eq!(out.method, "shaped", "{}", out.text);
    assert!(out.text.starts_with("[pithio: NOTE level 2, every item shown]\n"), "{}", out.text);
    let check = |view: &str| crate::audit::contract::check(&text, view, &out.method, &Store::handle(&text));
    assert!(check(&out.text).failure.is_none(), "{:?}", check(&out.text).failure);
    let lines: Vec<&str> = out.text.split('\n').collect();
    assert!(check(&lines.join("\n")).failure.is_none());
    let table = lines.iter().position(|l| l.contains(" = table ")).unwrap();
    let footer = lines.iter().position(|l| l.starts_with("[pithio: removed")).unwrap();
    let mut missing: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
    missing.remove(footer - 1);
    missing[table] = missing[table].replacen("table 60 rows", "table 59 rows", 1);
    assert!(check(&missing.join("\n")).failure.is_some(), "a missing row must still fail");
    assert!(check(&out.text.replace("item-16", "item-x")).failure.is_some(), "a changed value must fail");
}

#[test]
fn a_level_2_summary_with_a_line_break_still_verifies() {
    use super::{process, Settings};
    use crate::store::Store;
    let items: Vec<String> = (0..40)
        .map(|i| {
            format!(r#"{{"id":{i},"name":"item-{i}","note":"{}"}}"#, if i % 2 == 0 { "in\\nprogress" } else { "done" })
        })
        .collect();
    let text = format!(r#"{{"data":[{}],"next":null}}"#, items.join(","));
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path()).unwrap();
    let out = process(&text, &store, &Settings { min_tokens: 0, ..Settings::default() }, None).unwrap();
    assert_eq!(out.method, "shaped+summary", "{}", out.text);
    assert!(out.text.contains("note: done 20, in\nprogress 20]"), "{}", out.text);
    let check = |view: &str| crate::audit::contract::check(&text, view, &out.method, &Store::handle(&text));
    assert!(check(&out.text).failure.is_none(), "{:?}", check(&out.text).failure);
    let wrong_values = out.text.replace("note: done 20, in\nprogress 20", "note: done 19, in\nprogress 21");
    assert!(check(&wrong_values).failure.is_some(), "a wrong value count must still fail");
    let wrong_items = out.text.replace("all 40 items are shown below", "all 39 items are shown below");
    assert!(check(&wrong_items).failure.is_some(), "a wrong item count must still fail");
    let body = &out.text[out.text.find("\n{\"data\":").unwrap() + 1..];
    let no_summary = format!("[pithio: NOTE level 2, every item shown]\n{body}");
    assert!(check(&no_summary).failure.is_none(), "the same rows without the summary must pass");
}

#[test]
fn a_level_2_view_without_the_person_appendix_still_verifies() {
    use super::{process, Settings};
    use crate::store::Store;
    let login = |i: usize| format!("{}-{i}", "w".repeat(150));
    let items: Vec<String> = (0..30)
        .map(|i| {
            format!(
                r#"{{"id":{i},"name":"item-{i}","author":{{"login":"{}","id":{},"type":"User","site_admin":false}}}}"#,
                login(i),
                100 + i
            )
        })
        .collect();
    let text = format!(r#"{{"data":[{}],"next":null}}"#, items.join(","));
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path()).unwrap();
    let out = process(&text, &store, &Settings::default(), None).unwrap();
    assert_eq!(out.method, "shaped", "{}", out.text);
    assert!(!out.text.contains("every person reduced"), "the budget leaves the appendix out");
    let check = |view: &str| crate::audit::contract::check(&text, view, &out.method, &Store::handle(&text));
    assert!(check(&out.text).failure.is_none(), "{:?}", check(&out.text).failure);
    assert!(check(&out.text.replace("item-16", "item-x")).failure.is_some(), "a changed value must fail");
}

#[test]
fn a_level_1_shaped_view_verifies_every_value() {
    use super::{process, Settings};
    use crate::store::Store;
    let items: Vec<String> = (0..40).map(|i| format!(r#"{{"id":{i},"name":"item-{i}"}}"#)).collect();
    let text = format!(r#"{{"data":[{}]}}"#, items.join(","));
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path()).unwrap();
    let out = process(&text, &store, &Settings::default(), None).unwrap();
    assert!(out.text.starts_with("[pithio: NOTE level 1, lossless"), "{}", out.text);
    let check = |view: &str| crate::audit::contract::check(&text, view, &out.method, &Store::handle(&text));
    assert!(check(&out.text).failure.is_none());
    assert!(check(&out.text.replace("item-7", "item-x")).failure.is_some());
}

#[test]
fn shaping_keeps_what_the_next_call_needs() {
    use super::{Settings, Store};
    let issue = |i: usize| {
        format!(
            concat!(
                r#"{{"key":"OPS-{i}","assignee":{{"self":"https://x.atlassian.net/rest/api/2/user?accountId=5b1{i}","#,
                r#""accountId":"5b1{i}","displayName":"Dana Ray","active":true}},"team":"Platform","labels":[{{"id":{i},"name":"infra","#,
                r#""color":"ff0000","description":"Runs the build farm"}}],"url":"https://api.github.com/x/{i}","summary":"Fix {i}"}}"#
            ),
            i = i
        )
    };
    let text = format!("[{}]", (1..=40).map(issue).collect::<Vec<_>>().join(","));
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path()).unwrap();
    let r = super::process(&text, &store, &Settings::default(), None).unwrap();
    assert!(r.text.starts_with("[pithio: NOTE level 2, every item shown"), "{}", &r.text[..200]);
    assert!(r.text.contains("Dana Ray (5b140)"), "the account id an assignment needs");
    assert!(r.text.contains("Platform"), "`team` outside Slack is content");
    assert!(r.text.contains("Runs the build farm"), "a label with a description keeps it");
    assert!(r.text.contains("API link field 40") && !r.text.contains("api.github.com/x/"));
}

#[test]
fn quiet_ci_sections_fold_to_their_title() {
    let mut text = String::new();
    let mut push = |s: &str| text.push_str(&format!("test (ubuntu)\tUNKNOWN STEP\t2026-11-27T11:30:00.1Z {s}\n"));
    push("Current runner version: '2.330.0'");
    push("##[group]Run actions/setup-node@v4");
    for i in 0..8 {
        push(&format!("Resolving node version {i}"));
    }
    push("##[endgroup]");
    push("##[group]Run npm ci");
    for i in 0..8 {
        push(&format!("added package {i}"));
    }
    push("npm warn deprecated inflight@1.0.6");
    push("##[endgroup]");
    push("##[group]Run npm test");
    for i in 0..8 {
        push(&format!("ok {i}"));
    }
    push("##[endgroup]");
    let (body, note, _) = super::ci::ci_log(&text).unwrap();
    assert!(
        body.contains("##[group]Run actions/setup-node@v4\n[pithio: 9 quiet lines folded]\n##[group]Run npm ci"),
        "{body}"
    );
    assert!(body.contains("added package 7\nnpm warn deprecated"), "{body}");
    assert!(body.contains("ok 7"), "{body}");
    assert!(body.contains("Current runner version"), "{body}");
    assert!(note.contains("1 quiet section (9 lines) folded"), "{note}");
}

#[test]
fn record_list_inside_a_top_level_array_is_found() {
    let rows: Vec<String> = (0..40).map(|i| format!("{{\"country\": \"c{i}\", \"value\": {}.5}}", i * 7)).collect();
    let obj = loads(&format!("[{{\"page\": 1}}, [{}]]", rows.join(","))).unwrap();
    let (n, path) = main_list(&obj, &mut Vec::new());
    assert_eq!(n, 40);
    assert_eq!(show_path(&path.unwrap()), "[1]");
}

#[test]
fn unique_integer_counts_get_min_max_but_ids_do_not() {
    let rows: Vec<String> =
        (0..40).map(|i| format!("{{\"objectID\": {}, \"downloads\": {}}}", 1000 + i, 5000 + i * 37)).collect();
    let obj = loads(&format!("[{}]", rows.join(","))).unwrap();
    let f = facets(obj.as_list().unwrap(), 8).unwrap();
    assert!(f.contains("downloads: min 5000, max 6443"), "{f}");
    assert!(!f.contains("objectID"), "{f}");
}

#[test]
fn a_tab_separated_table_is_not_a_ci_log() {
    let mut rows = vec!["id	name	city	amount".to_string()];
    rows.extend((0..40).map(|i| format!("{i}	user{i}	Lima	{}", i * 7)));
    let tsv = rows.join(
        "
",
    );
    assert!(!super::ci::ci_detect(&tsv));
    let mut gh: Vec<String> =
        (0..30).map(|i| format!("build	Run tests	2026-12-01T10:00:{:02}.1234567Z line {i}", i % 60)).collect();
    gh.push("build	Run tests	2026-12-01T10:01:00.0000000Z done".into());
    assert!(super::ci::ci_detect(&gh.join(
        "
"
    )));
}

#[test]
fn a_view_of_an_output_holding_a_secret_is_never_larger_than_the_output() {
    use super::{Settings, Store};
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path()).unwrap();
    let key = ["-----BEGIN ", "RSA PRIVATE KEY-----"].concat();
    let mut unstored = 0;
    for n in 3..80 {
        let rows: Vec<String> = (0..n)
            .map(|i| {
                format!(
                    "  {{\n    \"id\": {i},\n    \"name\": \"service-{i}\",\n    \"region\": \"eu-west-{}\"\n  }}",
                    i % 3
                )
            })
            .collect();
        let text = format!("[\n  {{\n    \"id\": -1,\n    \"pem\": \"{key}\"\n  }},\n{}\n]", rows.join(",\n"));
        let out = super::process(&text, &store, &Settings::default(), None).unwrap();
        assert!(out.tokens_out <= out.tokens_in, "{n} rows: {} > {} ({})", out.tokens_out, out.tokens_in, out.method);
        assert_eq!(out.tokens_out, crate::formats::tokens::ntok(&out.text));
        unstored += usize::from(out.method.contains("+unstored("));
    }
    assert!(unstored > 0, "the sizes reach the shortened-without-storing view");
}

#[test]
fn a_squeezed_log_shows_its_errors_before_its_warnings_with_their_location() {
    use super::{Settings, Store};
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path()).unwrap();
    let words = ["unused", "deprecated", "shadowed", "implicit", "narrowing", "unreachable", "redundant", "missing"];
    let mut log: Vec<String> = (0..600)
        .map(|i| format!("warning: {} {} in module_{i} could be simpler", words[i % 8], words[(i / 8) % 8]))
        .collect();
    log.insert(300, "error: cannot find value `cfg` in this scope".into());
    log.insert(301, "  --> src/config.rs:41:17".into());
    log.push("error: linking with `cc` failed: exit status: 1".into());
    log.push("  --> src/main.rs:4:5".into());
    for i in 0..5 {
        log.push(format!("note: step {i} done"));
    }
    let log: Vec<String> =
        log.iter()
            .enumerate()
            .map(|(i, l)| {
                if l.starts_with(' ') {
                    l.clone()
                } else {
                    format!("2026-12-10 10:{:02}:{:02} {l}", i / 60 % 60, i % 60)
                }
            })
            .collect();
    let s = Settings { full_view_tokens: 1500, ..Settings::default() };
    let out = super::process(&log.join("\n"), &store, &s, None).unwrap();
    assert_eq!(out.method, "logs-digest");
    for want in ["error: cannot find value", "src/config.rs:41:17", "error: linking with", "src/main.rs:4:5"] {
        assert!(out.text.contains(want), "{want}:\n{}", out.text);
    }
    assert!(out.text.contains("errors and failures first (2 of the 2 kinds"), "{}", out.text.lines().next().unwrap());
}

#[test]
fn test_runs_too_big_for_their_own_view_go_to_the_log_digest_not_a_table() {
    use super::{Settings, Store};
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path()).unwrap();
    let words =
        ["auth", "billing", "cart", "catalog", "config", "events", "feeds", "gateway", "ledger", "mail", "orders"];
    let mut out: Vec<String> = vec!["go: downloading github.com/gofrs/flock v0.13.1".into()];
    for a in words {
        for b in words {
            out.push(format!("ok  \tgithub.com/acme/app/{a}/{b}\t{}.{}s", a.len(), b.len() * 7));
        }
    }
    out.insert(43, "--- FAIL: TestCheckout (0.04s)".into());
    out.insert(44, "    checkout_test.go:41: total = 9, want 10".into());
    out.insert(45, "FAIL".into());
    out.insert(46, "FAIL\tgithub.com/acme/app/cart/checkout\t1.668s".into());
    out.insert(90, "--- FAIL: TestRefund (0.01s)".into());
    out.insert(91, "--- FAIL: TestLedger (0.02s)".into());
    let room = Settings { full_view_tokens: 600, ..Settings::default() };
    let r = super::process(&out.join("\n"), &store, &room, None).unwrap();
    assert!(!r.method.contains("table"), "{}", r.method);
    for want in ["--- FAIL: TestCheckout", "--- FAIL: TestRefund", "--- FAIL: TestLedger"] {
        assert!(r.text.contains(want), "{want} missing from {}", r.method);
    }
}

#[test]
fn build_logs_full_of_downloads_and_path_lists_are_not_read_as_config() {
    let mut mvn: Vec<String> = vec!["[INFO] Building app 1.0".into()];
    for i in 0..120 {
        mvn.push(format!(
            "Downloading from central: https://repo.maven.apache.org/maven2/org/x/lib{i}/1.0/lib{i}-1.0.pom"
        ));
        mvn.push(format!(
            "Downloaded from central: https://repo.maven.apache.org/maven2/org/x/lib{i}/1.0/lib{i}-1.0.pom (5 kB)"
        ));
    }
    for i in 0..8 {
        mvn.push(format!("[ERROR] com.acme.Test{i}.check -- Time elapsed: 0.01 s <<< FAILURE!"));
    }
    assert_ne!(crate::detect::detect(&mvn.join("\n")), "config");
    let paths: Vec<String> = (0..60).map(|i| format!(r"<work>\app\docs_src\tutorial{i:03}.py")).collect();
    assert_ne!(crate::detect::detect(&paths.join("\n")), "config");
    let pom = "<?xml version=\"1.0\"?>\n<project>\n  <modelVersion>4.0.0</modelVersion>\n  <groupId>a</groupId>\n  <artifactId>b</artifactId>\n  <version>1</version>\n  <name>c</name>\n  <packaging>jar</packaging>\n</project>\n";
    assert_eq!(crate::detect::detect(pom), "config");
}

#[test]
fn a_capped_list_names_every_kind_of_failed_item_with_its_count_and_first_position() {
    use super::{Settings, Store};
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path()).unwrap();
    let run = |i: usize, name: &str, conclusion: &str| {
        format!(
            r#"{{"id": {}, "name": "{name}", "status": "completed", "conclusion": "{conclusion}", "head_branch": "main", "event": "push", "run_number": {i}}}"#,
            9000 + i
        )
    };
    let mut runs: Vec<String> = (0..400).map(|i| run(i, "build", "success")).collect();
    runs[60] = run(60, "deploy", "failure");
    runs[75] = run(75, "deploy", "failure");
    runs[90] = run(90, "lint", "startup_failure");
    let text = format!(r#"{{"total_count": 400, "workflow_runs": [{}]}}"#, runs.join(", "));
    let room = Settings { full_view_tokens: 1500, ..Settings::default() };
    let out = super::process(&text, &store, &room, None).unwrap();
    assert!(out.method.contains("capped"), "{}", out.method);
    let note = out.text.lines().next().unwrap();
    assert!(note.contains("3 items have a status saying they failed, by kind: deploy failure x2 (first: item 61), lint startup_failure x1 (first: item 91)"), "{note}");
    let films: Vec<String> = (0..400)
        .map(|i| {
            format!(
                r#"{{"title": "Film {i}", "binary": "{}", "budget": {}}}"#,
                if i % 2 == 0 { "FAIL" } else { "PASS" },
                i * 1000
            )
        })
        .collect();
    let out = super::process(&format!("[{}]", films.join(", ")), &store, &room, None).unwrap();
    assert!(out.method.contains("capped"), "{}", out.method);
    assert!(!out.text.contains("status saying"), "a data column named 'binary' is not a status");
}

#[test]
fn a_tree_too_long_for_a_full_view_gets_an_outline_with_exact_line_ranges() {
    use super::{process, Settings};
    use crate::store::Store;
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path()).unwrap();
    let mut tree = String::from("app@1.0.0 /work/app\n");
    let mut expected = Vec::new();
    for p in 0..6 {
        let first = tree.lines().count() + 2;
        tree.push_str(&format!("+-- package-{p}@{p}.0.0\n"));
        for d in 0..400 {
            tree.push_str(&format!("| +-- dependency-{p}-{d}@2.{d}.0\n| | `-- leaf-{p}-{d}@0.0.{d} deduped\n"));
        }
        expected.push(format!("- package-{p}@{p}.0.0  (lines {first}-{}: 800 nested)", first + 799));
    }
    tree.push_str("`-- typescript@5.0.0\n");
    let out = process(&tree, &store, &Settings::default(), None).unwrap();
    assert_eq!(out.method, "command(tree-outline)");
    assert!(out.text.contains("outline of a tree of 4807 items: the 7 top-level items shown"), "{}", &out.text[..300]);
    assert!(out.text.contains("those 4800 nested items are NOT shown here"));
    for line in &expected {
        assert!(out.text.contains(line), "{line}");
    }
    assert!(out.text.contains("\n- typescript@5.0.0\n"));
    let lines: Vec<&str> = tree.split('\n').collect();
    assert_eq!(lines[2 - 1], "+-- package-0@0.0.0");
    assert_eq!(lines[3 - 1], "| +-- dependency-0-0@2.0.0");
    assert_eq!(lines[802 - 1], "| | `-- leaf-0-399@0.0.399 deduped");
    let contract = crate::audit::contract::check(&tree, &out.text, &out.method, &Store::handle(&tree));
    assert!(contract.failure.is_none(), "{:?}", contract.failure);
}

#[test]
fn a_short_tree_still_gets_the_full_indented_view() {
    use super::{process, Settings};
    use crate::store::Store;
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path()).unwrap();
    let mut tree = String::from("app@1.0.0 /work/app\n");
    for p in 0..60 {
        tree.push_str(&format!("+-- package-with-a-long-name-{p}@{p}.0.0\n| `-- nested-dependency-{p}@1.{p}.0\n"));
    }
    let out = process(&tree, &store, &Settings::default(), None).unwrap();
    assert_eq!(out.method, "command(tree)");
    assert!(out.text.contains(" - nested-dependency-59@1.59.0"));
}
