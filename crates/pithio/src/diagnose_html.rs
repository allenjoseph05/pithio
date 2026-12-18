use serde_json::Value;

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn money(x: f64) -> String {
    let x = x.max(0.0) + 0.0;
    if x >= 100.0 {
        format!("${:.0}", x)
    } else if x >= 1.0 {
        format!("${:.2}", x)
    } else {
        format!("${:.3}", x)
    }
}

fn pct(v: &Value) -> f64 {
    v.as_f64().unwrap_or(0.0).max(0.0) + 0.0
}

fn bar(p: f64) -> String {
    format!("<span class=\"bar\"><i style=\"width:{:.1}%\"></i></span>", p.clamp(0.0, 100.0))
}

fn section_parts(r: &Value, out: &mut String) {
    out.push_str("<h2>Where the money goes</h2><table><thead><tr><th>Part of the bill</th><th class=\"n\">Share</th><th class=\"n\">Cost</th><th></th></tr></thead><tbody>");
    for p in r["parts"].as_array().into_iter().flatten() {
        let share = pct(&p["pct"]);
        out.push_str(&format!(
            "<tr><td>{}</td><td class=\"n\">{:.1} %</td><td class=\"n\">{}</td><td>{}</td></tr>",
            esc(p["part"].as_str().unwrap_or("")),
            share,
            money(p["cost"].as_f64().unwrap_or(0.0)),
            bar(share)
        ));
    }
    out.push_str("</tbody></table>");
}

fn section_findings(r: &Value, out: &mut String) {
    out.push_str(
        "<h2>Waste found</h2><p class=\"note\">Estimates. The findings overlap, so they do not add up to a total.</p>",
    );
    for f in r["findings"].as_array().into_iter().flatten() {
        let count = f["count"].as_u64().unwrap_or(0);
        out.push_str(&format!(
            "<div class=\"finding\"><div class=\"fh\"><b>{}</b><span>{:.1} % of the bill &middot; {} &middot; {} {}</span></div><p>{}</p><p class=\"fix\">What to do: {}</p>",
            esc(f["title"].as_str().unwrap_or("")),
            pct(&f["pct"]),
            money(f["cost"].as_f64().unwrap_or(0.0)),
            count,
            if f["id"] == "cache" { "rebuilds" } else { "cases" },
            esc(f["what"].as_str().unwrap_or("")),
            esc(f["fix"].as_str().unwrap_or(""))
        ));
        if f["id"] == "old" {
            out.push_str(&format!(
                "<p>{} of it ({:.1} %) can be removed without a cache penalty.</p>",
                money(f["safe_cost"].as_f64().unwrap_or(0.0)),
                pct(&f["safe_pct"])
            ));
        }
        let causes: Vec<&Value> = f["causes"].as_array().into_iter().flatten().collect();
        if !causes.is_empty() {
            out.push_str("<ul>");
            for c in causes {
                out.push_str(&format!(
                    "<li>{} &mdash; {} ({} calls)</li>",
                    esc(c["cause"].as_str().unwrap_or("")),
                    money(c["cost"].as_f64().unwrap_or(0.0)),
                    c["calls"]
                ));
            }
            out.push_str("</ul>");
        }
        out.push_str("</div>");
    }
}

fn section_models(r: &Value, out: &mut String) {
    let models: Vec<&Value> = r["models"].as_array().into_iter().flatten().collect();
    if models.is_empty() {
        return;
    }
    out.push_str("<h2>By model</h2><table><thead><tr><th>Model</th><th class=\"n\">Calls</th><th class=\"n\">Share</th><th class=\"n\">Cost</th></tr></thead><tbody>");
    for m in models {
        out.push_str(&format!(
            "<tr><td>{}</td><td class=\"n\">{}</td><td class=\"n\">{:.1} %</td><td class=\"n\">{}</td></tr>",
            esc(m["model"].as_str().unwrap_or("")),
            m["calls"],
            pct(&m["pct"]),
            money(m["cost"].as_f64().unwrap_or(0.0))
        ));
    }
    out.push_str("</tbody></table>");
}

fn section_projects(r: &Value, out: &mut String) {
    let projects: Vec<&Value> = r["projects"].as_array().into_iter().flatten().collect();
    if projects.is_empty() {
        return;
    }
    out.push_str("<h2>By project</h2><table><thead><tr><th>Project</th><th class=\"n\">Share</th><th class=\"n\">Cost</th></tr></thead><tbody>");
    for p in projects {
        out.push_str(&format!(
            "<tr><td>{}</td><td class=\"n\">{:.1} %</td><td class=\"n\">{}</td></tr>",
            esc(p["project"].as_str().unwrap_or("")),
            pct(&p["pct"]),
            money(p["cost"].as_f64().unwrap_or(0.0))
        ));
    }
    out.push_str("</tbody></table>");
}

fn section(r: &Value, hide_projects: bool, o: &mut String) {
    let total = r["total"].as_f64().unwrap_or(0.0);
    o.push_str(&format!(
        "<div class=\"kpis\"><div class=\"kpi\"><b>{}</b><span>at API list prices</span></div>         <div class=\"kpi\"><b>{}</b><span>model calls</span></div><div class=\"kpi\"><b>{}</b><span>sessions</span></div></div>",
        money(total),
        r["calls"],
        r["sessions"]
    ));
    if r["calls"].as_u64().unwrap_or(0) == 0 {
        o.push_str("<p>No model calls were found for this period.</p>");
    } else {
        section_parts(r, o);
        section_findings(r, o);
        section_models(r, o);
        if !hide_projects {
            section_projects(r, o);
        }
    }
    if let Some(u) = r["unknown_models"].as_array().filter(|u| !u.is_empty()) {
        o.push_str(&format!(
            "<p class=\"note\">Not priced (no list price known; tokens counted): {}.</p>",
            esc(&u.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "))
        ));
    }
    if let Some(u) = r["logged_price_models"].as_array().filter(|u| !u.is_empty()) {
        o.push_str(&format!(
            "<p class=\"note\">Priced from the cost the log records for each call: {}.</p>",
            esc(&u.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "))
        ));
    }
}

/// A self-contained page (no scripts, fonts or network) built from labelled report JSONs, to send to a manager.
/// With more than one report each gets its own headed section. `hide_projects` leaves project folder names out.
pub fn render(reports: &[(&str, &Value)], days: u64, hide_projects: bool) -> String {
    let span = if days == 0 { "all time".to_string() } else { format!("the last {days} days") };
    let mut o = String::new();
    o.push_str(concat!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">",
        "<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">",
        "<meta name=\"robots\" content=\"noindex\"><title>Where our AI agent tokens go</title><style>",
        ":root{--ink:#14202e;--muted:#566578;--line:#d5dde7;--accent:#2a5185;--bg:#fff;--soft:#eef3f9}",
        "*{box-sizing:border-box}body{margin:0;background:var(--bg);color:var(--ink);font:16px/1.5 \"Segoe UI\",system-ui,sans-serif}",
        "main{max-width:860px;margin:0 auto;padding:40px 24px 64px}",
        "h1{font-size:28px;margin:0 0 4px}h2{font-size:19px;margin:36px 0 10px;border-bottom:1px solid var(--line);padding-bottom:6px}",
        ".sub{color:var(--muted);margin:0 0 24px}.kpis{display:flex;gap:12px;flex-wrap:wrap;margin:0 0 8px}",
        ".kpi{flex:1 1 150px;background:var(--soft);border-radius:8px;padding:12px 14px}.kpi b{display:block;font-size:24px}",
        ".kpi span{color:var(--muted);font-size:13px}table{width:100%;border-collapse:collapse;font-size:14.5px}",
        "th,td{text-align:left;padding:7px 8px;border-bottom:1px solid var(--line);vertical-align:middle}th{color:var(--muted);font-weight:600}",
        ".n{text-align:right;white-space:nowrap}.bar{display:block;width:120px;height:8px;background:var(--soft);border-radius:4px}",
        ".bar i{display:block;height:8px;background:var(--accent);border-radius:4px}",
        ".finding{border:1px solid var(--line);border-radius:8px;padding:12px 16px;margin:12px 0;break-inside:avoid}",
        ".fh{display:flex;justify-content:space-between;gap:12px;flex-wrap:wrap}.fh span{color:var(--muted);font-size:14px}",
        ".finding p{margin:6px 0}.fix{color:var(--accent)}.note,footer{color:var(--muted);font-size:13.5px}",
        "footer{margin-top:40px;border-top:1px solid var(--line);padding-top:12px}",
        "@media print{main{padding:0}.finding,tr{break-inside:avoid}}",
        "</style></head><body><main>"
    ));
    o.push_str("<h1>Where our AI agent tokens go</h1>");
    o.push_str(&format!(
        "<p class=\"sub\">Generated by pithio from local agent logs for {}. Nothing left the machine this was made on.</p>",
        esc(&span)
    ));
    for (label, r) in reports {
        if reports.len() > 1 {
            o.push_str(&format!("<h2 class=\"agent\">{}</h2>", esc(label)));
        }
        section(r, hide_projects, &mut o);
    }
    o.push_str("<footer>");
    for n in reports.first().map(|r| &r.1["notes"]).and_then(Value::as_array).into_iter().flatten() {
        o.push_str(&format!("<p>{}</p>", esc(n.as_str().unwrap_or(""))));
    }
    o.push_str("<p>These are figures from the agent logs, not a promise of savings. Savings are only claimed after pithio is connected and measured.</p></footer></main></body></html>");
    o
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn page_escapes_and_can_hide_projects() {
        let r = json!({"total": 12.5, "calls": 3, "sessions": 1,
            "parts": [{"part": "<script>x</script>", "cost": 1.0, "pct": 8.0}],
            "findings": [], "models": [], "projects": [{"project": "secret-client", "cost": 1.0, "pct": 8.0}],
            "notes": []});
        let shown = render(&[("Claude Code", &r)], 30, false);
        assert!(shown.contains("secret-client") && !shown.contains("<script>x"));
        assert!(!render(&[("Claude Code", &r)], 30, true).contains("secret-client"));
        let two = render(&[("Claude Code", &r), ("Codex", &r)], 30, true);
        assert!(two.contains(">Codex</h2>") && two.contains(">Claude Code</h2>") && !shown.contains(">Codex</h2>"));
        assert!(!shown.contains("http://") && !shown.contains("https://") && !shown.contains("<script"));
    }
}
