use crate::{cli, diagnose};
use pithio_core::usage::meter::{Meter, Record};
use serde_json::{json, Value};
use std::time::{SystemTime, UNIX_EPOCH};

pub const MODEL: &str = "claude-opus-5-5";

pub fn summary(records: &[Record], now: i64) -> Value {
    let day = now.div_euclid(86400);
    let monday = day - (day + 3).rem_euclid(7);
    let mut totals = [0u64; 3];
    for r in records.iter().filter(|r| r.t > 0 && r.t <= now) {
        let saved = r.tokens_in.saturating_sub(r.tokens_out) as u64;
        if saved > i64::MAX as u64 {
            continue;
        }
        for (total, start) in totals.iter_mut().zip([day * 86400, monday * 86400, 0]) {
            if r.t >= start {
                *total = total.saturating_add(saved);
            }
        }
    }
    periods(totals)
}

pub(crate) fn periods(totals: [u64; 3]) -> Value {
    let price = diagnose::fresh_input_price(MODEL).expect("reference model in price table");
    let periods: Vec<_> = ["Today", "This week", "All time"]
        .iter()
        .zip(totals)
        .map(|(label, tokens)| json!({"period":label,"tokens":tokens,"estimated_usd":tokens as f64 * price / 1e6}))
        .collect();
    json!({"periods":periods, "model":MODEL, "usd_per_million":price})
}

pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs_f64().round() as i64
}

pub fn main() -> i32 {
    let data = summary(&Meter::new(&cli::home()).records(), now());
    println!("{:<12} {:>15} {:>16}", "Period (UTC)", "Tokens saved", "Est. USD saved");
    for row in data["periods"].as_array().unwrap() {
        println!(
            "{:<12} {:>15} {:>16.4}",
            row["period"].as_str().unwrap(),
            row["tokens"],
            row["estimated_usd"].as_f64().unwrap()
        );
    }
    println!("Metered tool-result tokens, counted once. Estimate uses {} fresh-input pricing at ${}/million. Week starts Monday UTC.", MODEL, data["usd_per_million"]);
    let failures = crate::doctor::failures();
    if !failures.is_empty() {
        println!(
            "
Not working, so not saving anything there:"
        );
        for f in failures {
            println!("  {f}");
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn calendar_boundaries_and_full_history() {
        let day = 86400;
        let now = 6 * day + 17;
        let rows: Vec<_> = [(3 * day, 100), (4 * day, 20), (6 * day, 5), (now + 1, 900)]
            .into_iter()
            .map(|(t, n)| Record {
                t,
                server: String::new(),
                tool: String::new(),
                tokens_in: n + 2,
                tokens_out: 2,
                method: String::new(),
                handle: None,
                recovered: false,
            })
            .collect();
        let d = summary(&rows, now);
        assert_eq!(d["periods"][0]["tokens"], 5);
        assert_eq!(d["periods"][1]["tokens"], 25);
        assert_eq!(d["periods"][2]["tokens"], 125);
        assert_eq!(d["periods"][2]["estimated_usd"], 0.0005);
    }
}
