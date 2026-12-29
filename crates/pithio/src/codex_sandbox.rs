use std::path::{Path, PathBuf};

const TABLE: &str = "sandbox_workspace_write";
const KEY: &str = "writable_roots";

pub(crate) fn folder() -> PathBuf {
    crate::cli::home().join(pithio_core::store::SANDBOX)
}

pub(crate) fn config_path(home: &Path) -> PathBuf {
    crate::shell_hook::user_config_path(crate::shell_hook::Agent::Codex, home).with_file_name("config.toml")
}

pub(crate) fn unsandboxed(text: &str) -> bool {
    text.lines().take_while(|l| !l.trim_start().starts_with('[')).any(|l| {
        let l = strip_comment(l);
        key_of(l) == Some("sandbox_mode") && strings(l).iter().any(|s| s == "danger-full-access")
    })
}

pub(crate) fn has_root(text: &str, path: &str) -> bool {
    let lines: Vec<&str> = text.lines().collect();
    section(&lines)
        .and_then(|(start, end)| array(&lines, start, end))
        .is_some_and(|(a, b)| lines[a..=b].iter().any(|l| strings(strip_comment(l)).iter().any(|s| same_path(s, path))))
}

pub(crate) fn add_root(text: &str, path: &str) -> Result<Option<String>, String> {
    if has_root(text, path) {
        return Ok(None);
    }
    let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let item = quoted(path);
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    let view: Vec<&str> = text.lines().collect();
    if view.iter().any(|l| {
        let k = key_of(strip_comment(l));
        k == Some(TABLE) || k.is_some_and(|k| k.starts_with(&format!("{TABLE}.")))
    }) {
        return Err(format!("{TABLE} is set in a form pithio does not edit; add {item} to its {KEY} yourself"));
    }
    match section(&view) {
        None => {
            let mut out = text.to_string();
            if !out.is_empty() && !out.ends_with('\n') {
                out.push_str(nl);
            }
            out.push_str(&format!("{nl}[{TABLE}]{nl}{KEY} = [{item}]{nl}"));
            return Ok(Some(out));
        }
        Some((start, end)) => match array(&view, start, end) {
            None => lines.insert(start + 1, format!("{KEY} = [{item}]")),
            Some((a, b)) if a == b => {
                let line = &lines[a];
                let code = strip_comment(line);
                let close = code.rfind(']').ok_or("unreadable writable_roots")?;
                let open = code.find('[').ok_or("unreadable writable_roots")?;
                let inner = code[open + 1..close].trim();
                let sep = if inner.is_empty() {
                    ""
                } else if inner.ends_with(',') {
                    " "
                } else {
                    ", "
                };
                lines[a] = format!("{}{sep}{item}{}", line[..close].trim_end(), &line[close..]);
            }
            Some((a, b)) => {
                let last = (a + 1..b).rev().find(|&i| !strip_comment(&lines[i]).trim().is_empty());
                if let Some(i) = last {
                    let code = strip_comment(&lines[i]).trim_end().to_string();
                    if !code.ends_with(',') && !code.ends_with('[') {
                        let rest = lines[i][code.len()..].to_string();
                        lines[i] = format!("{code},{rest}");
                    }
                }
                lines.insert(b, format!("    {item},"));
            }
        },
    }
    let mut out = lines.join(nl);
    if text.ends_with('\n') {
        out.push_str(nl);
    }
    Ok(Some(out))
}

pub(crate) fn remove_root(text: &str, path: &str) -> Option<String> {
    if !has_root(text, path) {
        return None;
    }
    let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let view: Vec<&str> = text.lines().collect();
    let (start, end) = section(&view)?;
    let (a, b) = array(&view, start, end)?;
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    if a == b {
        let line = lines[a].clone();
        let code = strip_comment(&line);
        let open = code.find('[')?;
        let close = code.rfind(']')?;
        let kept: Vec<String> = items(&code[open + 1..close])
            .into_iter()
            .filter(|s| !strings(s).iter().any(|x| same_path(x, path)))
            .collect();
        lines[a] = format!("{}{}{}", &line[..=open], kept.join(", "), &line[close..]);
    } else {
        let hit = (a + 1..b).find(|&i| strings(strip_comment(&lines[i])).iter().any(|s| same_path(s, path)))?;
        lines.remove(hit);
    }
    drop_empty_roots(&mut lines);
    let mut out = lines.join(nl);
    if text.ends_with('\n') && !out.is_empty() {
        out.push_str(nl);
    }
    Some(out)
}

fn drop_empty_roots(lines: &mut Vec<String>) {
    let view: Vec<&str> = lines.iter().map(String::as_str).collect();
    let Some((start, end)) = section(&view) else { return };
    let Some((a, b)) = array(&view, start, end) else { return };
    let inside: String = view[a..=b].concat().split_whitespace().collect();
    if inside != format!("{KEY}=[]") {
        return;
    }
    let alone = (start + 1..end).filter(|i| !(a..=b).contains(i)).all(|i| view[i].trim().is_empty());
    if !alone {
        lines.drain(a..=b);
        return;
    }
    let from = if start > 0 && view[start - 1].trim().is_empty() { start - 1 } else { start };
    lines.drain(from..=b);
}

pub(crate) fn grant(home: &Path) -> Option<String> {
    let config = config_path(home);
    let text = std::fs::read_to_string(&config).unwrap_or_default();
    if unsandboxed(&text) {
        return None;
    }
    let dir = folder();
    if let Err(e) = std::fs::create_dir_all(&dir) {
        return Some(format!("  warn  Codex: cannot create pithio's data folder {}: {e}", dir.display()));
    }
    let path = dir.display().to_string();
    match add_root(&text, &path) {
        Ok(None) => Some(format!("  ok    Codex's sandbox may write pithio's data folder ({path}) and nothing else of pithio's")),
        Ok(Some(new)) => match write(&config, &new) {
            Ok(()) => Some(format!(
                "  note  Codex: its sandbox may now write pithio's data folder ({path}) and nothing else of pithio's, so pithio can keep what it shortens inside Codex (added to {KEY} in {})",
                config.display()
            )),
            Err(e) => Some(format!("  warn  Codex: could not update {}: {e}", config.display())),
        },
        Err(e) => Some(format!("  warn  Codex: {e} in {}", config.display())),
    }
}

pub(crate) fn revoke(home: &Path) -> Option<String> {
    let config = config_path(home);
    let text = std::fs::read_to_string(&config).ok()?;
    let path = folder().display().to_string();
    let new = remove_root(&text, &path)?;
    let done = if new.is_empty() { std::fs::remove_file(&config) } else { write(&config, &new) };
    Some(match done {
        Ok(()) => format!("  removed  Codex: its sandbox may no longer write {path} ({})", config.display()),
        Err(e) => format!("  warn  Codex: could not update {}: {e}", config.display()),
    })
}

pub(crate) fn problem(home: &Path) -> Option<String> {
    let text = std::fs::read_to_string(config_path(home)).unwrap_or_default();
    let path = folder().display().to_string();
    (!unsandboxed(&text) && !has_root(&text, &path)).then(|| {
        format!(
            "Codex: its sandbox cannot write pithio's data folder ({path}), so pithio shortens nothing inside Codex (the full output is passed through); run `pithio setup codex`"
        )
    })
}

fn write(path: &Path, text: &str) -> std::io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    std::io::Write::write_all(&mut tmp, text.as_bytes())?;
    tmp.persist(path).map(|_| ()).map_err(|e| e.error)
}

fn section(lines: &[&str]) -> Option<(usize, usize)> {
    let start = lines.iter().position(|l| {
        let t = strip_comment(l).trim();
        t.strip_prefix('[').and_then(|t| t.strip_suffix(']')).is_some_and(|name| name.trim() == TABLE)
    })?;
    let end = (start + 1..lines.len()).find(|&i| lines[i].trim_start().starts_with('[')).unwrap_or(lines.len());
    Some((start, end))
}

fn array(lines: &[&str], start: usize, end: usize) -> Option<(usize, usize)> {
    let a = (start + 1..end).find(|&i| key_of(strip_comment(lines[i])) == Some(KEY))?;
    if strip_comment(lines[a]).trim_end().ends_with(']') {
        return Some((a, a));
    }
    let b = (a + 1..end).find(|&i| strip_comment(lines[i]).trim().starts_with(']'))?;
    Some((a, b))
}

fn key_of(line: &str) -> Option<&str> {
    let (key, _) = line.split_once('=')?;
    let key = key.trim();
    (!key.is_empty() && !key.starts_with('[') && !key.contains(char::is_whitespace)).then_some(key)
}

fn strip_comment(line: &str) -> &str {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (i, c) in line.char_indices() {
        match quote {
            Some('"') if escaped => escaped = false,
            Some('"') if c == char::from(92) => escaped = true,
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c == '#' => return &line[..i],
            None => {}
        }
    }
    line
}

fn strings(code: &str) -> Vec<String> {
    let bs = char::from(92);
    let mut out = Vec::new();
    let mut chars = code.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\'' {
            out.push(chars.by_ref().take_while(|&x| x != '\'').collect());
        } else if c == '"' {
            let mut s = String::new();
            while let Some(x) = chars.next() {
                match x {
                    '"' => break,
                    x if x == bs => {
                        if let Some(n) = chars.next() {
                            s.push(match n {
                                'n' => '\n',
                                't' => '\t',
                                other => other,
                            });
                        }
                    }
                    x => s.push(x),
                }
            }
            out.push(s);
        }
    }
    out
}

fn items(inner: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for c in inner.chars() {
        match quote {
            Some('"') if escaped => escaped = false,
            Some('"') if c == char::from(92) => escaped = true,
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c == ',' => {
                if !cur.trim().is_empty() {
                    out.push(cur.trim().to_string());
                }
                cur.clear();
                continue;
            }
            None => {}
        }
        cur.push(c);
    }
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_string());
    }
    out
}

fn quoted(path: &str) -> String {
    if !path.contains('\'') && !path.contains('\n') {
        return format!("'{path}'");
    }
    let bs = char::from(92);
    let escaped: String = path.chars().flat_map(|c| if c == bs || c == '"' { vec![bs, c] } else { vec![c] }).collect();
    format!("\"{escaped}\"")
}

fn same_path(a: &str, b: &str) -> bool {
    let norm = |s: &str| s.trim_end_matches(['/', char::from(92)]).replace('/', &char::from(92).to_string());
    if cfg!(windows) {
        norm(a).eq_ignore_ascii_case(&norm(b))
    } else {
        norm(a) == norm(b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn win(parts: &[&str]) -> String {
        parts.join(&char::from(92).to_string())
    }

    #[test]
    fn a_config_without_the_table_gets_it_at_the_end_and_keeps_every_other_byte() {
        let p = win(&["C:", "Users", "a b", ".pithio", "sandbox"]);
        let text = "model = \"gpt\"\r\n\r\n[windows]\r\nsandbox = \"elevated\"\r\n";
        let out = add_root(text, &p).unwrap().unwrap();
        assert!(out.starts_with(text));
        assert!(out.ends_with(&format!("[sandbox_workspace_write]\r\nwritable_roots = ['{p}']\r\n")));
        assert!(has_root(&out, &p));
        assert_eq!(add_root(&out, &p).unwrap(), None);
        assert_eq!(remove_root(&out, &p).as_deref(), Some(text));
        assert_eq!(remove_root(&add_root("", &p).unwrap().unwrap(), &p).as_deref(), Some(""));
    }

    #[test]
    fn existing_roots_are_kept_in_one_line_and_many_line_arrays() {
        let p = "/home/a/.pithio/sandbox";
        let one =
            "[sandbox_workspace_write]\nnetwork_access = true\nwritable_roots = [\"/tmp/x\"] # mine\n[other]\nk = 1\n";
        let out = add_root(one, p).unwrap().unwrap();
        assert!(out.contains("writable_roots = [\"/tmp/x\", '/home/a/.pithio/sandbox'] # mine\n"), "{out}");
        assert!(out.contains("[other]\nk = 1\n"));
        assert_eq!(remove_root(&out, p).as_deref(), Some(one));
        let many = "[sandbox_workspace_write]\nwritable_roots = [\n    \"/tmp/x\"\n]\n";
        let out = add_root(many, p).unwrap().unwrap();
        assert_eq!(
            out,
            "[sandbox_workspace_write]\nwritable_roots = [\n    \"/tmp/x\",\n    '/home/a/.pithio/sandbox',\n]\n"
        );
        assert!(has_root(&out, p));
        let empty = "[sandbox_workspace_write]\nwritable_roots = []\n";
        assert_eq!(
            add_root(empty, p).unwrap().unwrap(),
            "[sandbox_workspace_write]\nwritable_roots = ['/home/a/.pithio/sandbox']\n"
        );
        let no_key = "[sandbox_workspace_write]\nnetwork_access = false\n";
        assert_eq!(
            add_root(no_key, p).unwrap().unwrap(),
            "[sandbox_workspace_write]\nwritable_roots = ['/home/a/.pithio/sandbox']\nnetwork_access = false\n"
        );
        assert_eq!(remove_root(&add_root(no_key, p).unwrap().unwrap(), p).as_deref(), Some(no_key));
    }

    #[test]
    fn forms_it_cannot_edit_safely_are_refused_and_left_alone() {
        let p = "/home/a/.pithio/sandbox";
        assert!(add_root("sandbox_workspace_write.network_access = true\n", p).is_err());
        assert!(add_root("sandbox_workspace_write = { network_access = true }\n", p).is_err());
    }

    #[test]
    fn a_path_with_a_quote_is_written_as_an_escaped_string() {
        let p = win(&["C:", "Users", "o'brien", ".pithio", "sandbox"]);
        let out = add_root("", &p).unwrap().unwrap();
        assert!(has_root(&out, &p), "{out}");
    }

    #[test]
    fn full_access_means_no_sandbox_to_open() {
        assert!(unsandboxed("sandbox_mode = \"danger-full-access\"\n[x]\n"));
        assert!(!unsandboxed("sandbox_mode = \"workspace-write\"\n"));
        assert!(!unsandboxed("[profiles.a]\nsandbox_mode = \"danger-full-access\"\n"));
    }
}
