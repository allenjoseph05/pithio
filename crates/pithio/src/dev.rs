//! Development entry points for the benchmarks (built with `--features dev`, absent from release builds). Each reads a
//! JSON array of strings on stdin and writes a JSON array on stdout: `pithio debug MODE`.

use crate::{proxy, shell_wrap};
use pithio_core::{detect, formats::json, formats::text, formats::tokens, store::Store};
use std::io::{Read, Write};

fn read_texts() -> Vec<String> {
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input).expect("read stdin");
    serde_json::from_str(&input).expect("JSON array of strings")
}

fn write_json(v: serde_json::Value) {
    std::io::stdout().write_all(serde_json::to_string(&v).unwrap().as_bytes()).unwrap();
}

pub fn main(a: &[&str]) -> bool {
    match a {
        ["debug", "proxy-shrink"] => {
            let counts: Vec<_> = read_texts().iter().map(|body| proxy::replay(body)).collect();
            write_json(serde_json::json!(counts));
        }
        ["debug", "ntok"] => {
            let out: Vec<usize> = read_texts().iter().map(|t| tokens::ntok(t)).collect();
            write_json(serde_json::json!(out));
        }
        ["debug", "wrappable", shell] => {
            let Some(sh) = shell_wrap::Shell::parse(shell) else { std::process::exit(2) };
            let out: Vec<bool> = read_texts().iter().map(|c| shell_wrap::eligible(c, sh)).collect();
            write_json(serde_json::json!(out));
        }
        ["debug", "safety"] => {
            let out: Vec<Option<&str>> =
                read_texts().iter().map(|t| pithio_core::pipeline::safety::sensitive(t)).collect();
            write_json(serde_json::json!(out));
        }
        ["debug", "audit"] => {
            let mut input = String::new();
            std::io::stdin().read_to_string(&mut input).expect("read stdin");
            let cases: Vec<(String, String, String)> = serde_json::from_str(&input).expect("cases");
            let out: Vec<serde_json::Value> = cases
                .iter()
                .map(|(o, s, m)| match pithio_core::audit::answer_lines(o, s, m) {
                    Some(l) => serde_json::json!([l.checked, l.missing]),
                    None => serde_json::Value::Null,
                })
                .collect();
            write_json(serde_json::json!(out));
        }
        ["debug", "detect"] => {
            let out: Vec<&str> = read_texts().iter().map(|t| detect::detect(t)).collect();
            write_json(serde_json::json!(out));
        }
        ["debug", "json"] => {
            let out: Vec<serde_json::Value> = read_texts()
                .iter()
                .map(|t| match json::loads(text::strip(t)) {
                    Ok(v) => serde_json::json!([json::dumps(&v, false), json::dumps(&v, true), Store::handle(t)]),
                    Err(_) => serde_json::Value::Null,
                })
                .collect();
            write_json(serde_json::json!(out));
        }
        ["debug", "shape"] => {
            let out: Vec<serde_json::Value> = read_texts()
                .iter()
                .map(|t| match json::loads(text::strip(t)) {
                    Err(_) => serde_json::Value::Null,
                    Ok(v) => {
                        let mut removed = pithio_core::pipeline::shape::Removed::default();
                        match pithio_core::pipeline::shape::shape(&v, &mut removed) {
                            Ok(sv) => serde_json::json!([json::dumps(&sv, false), removed.note()]),
                            Err(_) => serde_json::json!("ERR"),
                        }
                    }
                })
                .collect();
            write_json(serde_json::json!(out));
        }
        ["debug", "doctree"] => {
            let out: Vec<serde_json::Value> = read_texts()
                .iter()
                .map(|t| match json::loads(text::strip(t)) {
                    Err(_) => serde_json::json!("NOJSON"),
                    Ok(v) => match pithio_core::formats::doctree::to_markdown(&v) {
                        Ok(md) => serde_json::json!(md),
                        Err(_) => serde_json::json!("ERR"),
                    },
                })
                .collect();
            write_json(serde_json::json!(out));
        }
        ["debug", "tabula"] => {
            let out: Vec<serde_json::Value> = read_texts()
                .iter()
                .map(|t| match json::loads(text::strip(t)) {
                    Err(_) => serde_json::Value::Null,
                    Ok(v) => {
                        let raw = pithio_core::formats::tabula::encode_reader(&v);
                        let mut removed = pithio_core::pipeline::shape::Removed::default();
                        let shaped = match pithio_core::pipeline::shape::shape(&v, &mut removed) {
                            Ok(sv) => serde_json::json!(pithio_core::formats::tabula::encode_reader(&sv)),
                            Err(_) => serde_json::json!("ERR"),
                        };
                        serde_json::json!([raw, shaped])
                    }
                })
                .collect();
            write_json(serde_json::json!(out));
        }
        ["debug", "csv"] => {
            let mut input = String::new();
            std::io::stdin().read_to_string(&mut input).expect("read stdin");
            let cases: Vec<(String, String)> = serde_json::from_str(&input).expect("cases");
            let out: Vec<serde_json::Value> = cases
                .iter()
                .map(|(t, d)| {
                    let d = d.chars().next().unwrap();
                    match pithio_core::formats::csv::read(t, d) {
                        Ok(rows) => {
                            let w: Vec<String> =
                                rows.iter().map(|r| pithio_core::formats::csv::write_row(r, d)).collect();
                            serde_json::json!([rows, w])
                        }
                        Err(_) => serde_json::json!("ERR"),
                    }
                })
                .collect();
            write_json(serde_json::json!(out));
        }
        ["debug", "process"] => {
            let mut input = String::new();
            std::io::stdin().read_to_string(&mut input).expect("read stdin");
            let cases: Vec<(String, Option<String>, serde_json::Map<String, serde_json::Value>)> =
                serde_json::from_str(&input).expect("cases");
            let dir = std::env::temp_dir().join(format!("pithio-diff-{}", std::process::id()));
            let store = Store::new(&dir).expect("store");
            let out: Vec<serde_json::Value> = cases
                .iter()
                .map(|(t, focus, ov)| {
                    let mut s = pithio_core::pipeline::Settings::default();
                    pithio_core::pipeline::safety::DISABLED_FOR_MEASUREMENT
                        .store(false, std::sync::atomic::Ordering::Relaxed);
                    for (k, v) in ov {
                        match k.as_str() {
                            "min_tokens" => s.min_tokens = v.as_u64().unwrap() as usize,
                            "max_items" => s.max_items = v.as_u64().unwrap() as usize,
                            "preview_chars" => s.preview_chars = v.as_u64().unwrap() as usize,
                            "max_rows" => s.max_rows = v.as_u64().unwrap() as usize,
                            "full_view_tokens" => s.full_view_tokens = v.as_u64().unwrap() as usize,
                            "complete_max_tokens" => s.complete_max_tokens = v.as_u64().unwrap() as usize,
                            "shape" => s.shape = v.as_bool().unwrap(),
                            "prose" => s.prose = v.as_bool().unwrap(),
                            "prose_keep" => s.prose_keep = v.as_f64().unwrap(),
                            "prose_min_tokens" => s.prose_min_tokens = v.as_u64().unwrap() as usize,
                            "source_file" => s.source_file = v.as_bool().unwrap(),
                            "safe" => pithio_core::pipeline::safety::DISABLED_FOR_MEASUREMENT
                                .store(!v.as_bool().unwrap(), std::sync::atomic::Ordering::Relaxed),
                            _ => {}
                        }
                    }
                    match pithio_core::pipeline::process(t, &store, &s, focus.as_deref()) {
                        Ok(o) => serde_json::json!([o.text, o.tokens_in, o.tokens_out, o.method]),
                        Err(_) => serde_json::json!("ERR"),
                    }
                })
                .collect();
            let _ = std::fs::remove_dir_all(&dir);
            write_json(serde_json::json!(out));
        }
        _ => return false,
    }
    true
}
