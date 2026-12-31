//! Safe mode: an output that looks like it holds a secret is passed through whole
//! and never written to the store or the hook's record folder. The rules are ASCII-based:
//! word boundaries and case folding are ASCII (`(?-u)`), lowercase is ASCII,
//! lengths count characters, no floating point.

use regex::Regex;
use std::sync::OnceLock;

const FORMATS: &[(&str, &str)] = &[
    ("aws-access-key", r"(?-u)\b(AKIA|ASIA|ABIA|ACCA)[A-Z0-9]{16}\b"),
    ("github-token", r"(?-u)\b(ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{36,}"),
    ("github-pat", r"(?-u)\bgithub_pat_[A-Za-z0-9_]{50,}"),
    ("gitlab-token", r"(?-u)\bgl(pat|dt|ptt|rt|soat|ft|cbt|imt|agent)-[A-Za-z0-9_-]{20,}"),
    ("slack-token", r"(?-u)\bxox[abposre]-[A-Za-z0-9-]{10,}"),
    ("slack-app-token", r"(?-u)\bxapp-[0-9]-[A-Z0-9]+-[0-9]+-[A-Za-z0-9]{20,}"),
    ("slack-webhook", r"(?-u)https://hooks\.slack\.com/(services|workflows|triggers)/T[A-Za-z0-9_]+/[A-Za-z0-9_/]+"),
    ("stripe-key", r"(?-u)\b(sk|rk)_(live|test)_[A-Za-z0-9]{16,}"),
    ("stripe-webhook-secret", r"(?-u)\bwhsec_[A-Za-z0-9]{24,}"),
    ("google-api-key", r"(?-u)\bAIza[0-9A-Za-z_-]{35}"),
    ("google-oauth-secret", r"(?-u)\bGOCSPX-[A-Za-z0-9_-]{20,}"),
    ("anthropic-key", r"(?-u)\bsk-ant-[A-Za-z0-9_-]{20,}"),
    ("openai-key", r"(?-u)\bsk-(proj-|svcacct-|admin-)?[A-Za-z0-9_-]{32,}"),
    ("npm-token", r"(?-u)\bnpm_[A-Za-z0-9]{36}\b"),
    ("pypi-token", r"(?-u)\bpypi-AgEIcHlwaS5vcmc[A-Za-z0-9_-]{50,}"),
    ("rubygems-key", r"(?-u)\brubygems_[a-f0-9]{48}\b"),
    ("huggingface-token", r"(?-u)\b(hf_|api_org_)[A-Za-z0-9]{34,}"),
    ("sendgrid-key", r"(?-u)\bSG\.[A-Za-z0-9_-]{22}\.[A-Za-z0-9_-]{43}"),
    ("digitalocean-token", r"(?-u)\bdo[opr]_v1_[a-f0-9]{64}\b"),
    ("doppler-token", r"(?-u)\bdp\.(pt|st|sa|ct|scim|audit)\.[A-Za-z0-9]{40,}"),
    ("figma-token", r"(?-u)\bfig[dou]_[A-Za-z0-9_-]{40,}"),
    ("grafana-token", r"(?-u)\b(glc_[A-Za-z0-9+/]{32,}|glsa_[A-Za-z0-9]{32}_[A-Fa-f0-9]{8})"),
    ("groq-key", r"(?-u)\bgsk_[A-Za-z0-9]{48,}"),
    ("vault-token", r"(?-u)\bhv[sbr]\.[A-Za-z0-9_-]{24,}"),
    ("terraform-token", r"(?-u)\b[A-Za-z0-9]{14}\.atlasv1\.[A-Za-z0-9_-]{60,}"),
    ("linear-key", r"(?-u)\blin_(api|oauth)_[A-Za-z0-9]{40,}"),
    ("notion-token", r"(?-u)\b(secret_[A-Za-z0-9]{43}|ntn_[A-Za-z0-9]{40,})\b"),
    ("postman-key", r"(?-u)\bPMAK-[a-f0-9]{24}-[a-f0-9]{34}\b"),
    ("replicate-token", r"(?-u)\br8_[A-Za-z0-9]{37,}"),
    ("sentry-token", r"(?-u)\bsntr[ysu]_[A-Za-z0-9+/=_-]{40,}"),
    ("sentry-dsn", r"(?-u)https://[a-f0-9]{32}@[A-Za-z0-9.-]*sentry\.io/[0-9]+"),
    ("shopify-token", r"(?-u)\bshp(at|ca|pa|ss)_[a-fA-F0-9]{32}\b"),
    ("supabase-key", r"(?-u)\b(sbp_[a-f0-9]{40}|sb_secret_[A-Za-z0-9_-]{20,})"),
    ("tailscale-key", r"(?-u)\btskey-[a-z]+-[A-Za-z0-9]+-[A-Za-z0-9]+"),
    ("telegram-bot-token", r"(?-u)\b[0-9]{8,10}:AA[A-Za-z0-9_-]{33}\b"),
    ("databricks-token", r"(?-u)\bdapi[a-f0-9]{32}(-[0-9]+)?\b"),
    ("onepassword-token", r"(?-u)\bops_eyJ[A-Za-z0-9+/=_-]{60,}"),
    ("docker-token", r"(?-u)\bdckr_pat_[A-Za-z0-9_-]{20,}"),
    ("jwt", r"(?-u)\beyJ[A-Za-z0-9_-]{8,}\.eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}"),
    ("azure-storage-key", r"(?-u)AccountKey=(?P<value>[A-Za-z0-9+/]{60,})"),
    (
        "auth-header",
        r"(?i-u)\b(proxy-)?authorization[ \t]*:[ \t]*(bearer|basic|token)[ \t]+(?P<value>[A-Za-z0-9._~+/=-]{16,})",
    ),
];

const STRONG: &[&str] = &[
    "password",
    "passwd",
    "passphrase",
    "secret",
    "token",
    "apikey",
    "accesskey",
    "privatekey",
    "credential",
    "clientkey",
    "signingkey",
    "encryptionkey",
    "masterkey",
    "authkey",
    "sessionkey",
];
const STRONG_END: &[&str] = &["pwd", "pass"];
const NOT_NAMES: &[&str] = &[
    "nexttoken",
    "pagetoken",
    "continuationtoken",
    "cursortoken",
    "synctoken",
    "allowcredentials",
    "tokens",
    "tokenizer",
    "tokentype",
    "tokenurl",
    "tokenendpoint",
    "secretname",
    "secretref",
    "keyid",
    "keyname",
    "keytype",
    "keypath",
    "keyfile",
    "bypass",
    "compass",
];
const EXACT_NOT: &[&str] = &["pwd", "oldpwd"];
const ID_END: &[&str] = &[
    "id",
    "ids",
    "uuid",
    "guid",
    "hash",
    "digest",
    "checksum",
    "sha",
    "sha1",
    "sha256",
    "sha512",
    "md5",
    "h1",
    "crc",
    "crc32",
    "etag",
    "version",
    "revision",
    "rev",
    "oid",
    "commit",
    "ref",
    "url",
    "uri",
    "href",
    "src",
    "path",
    "file",
    "filename",
    "name",
    "title",
    "type",
    "kind",
    "mode",
    "format",
    "locale",
    "cursor",
    "nonce",
    "integrity",
    "fingerprint",
    "thumbprint",
    "sig",
    "sigs",
    "signature",
    "signatures",
];
const WORDS: &[&str] = &[
    "null",
    "none",
    "nil",
    "true",
    "false",
    "undefined",
    "empty",
    "string",
    "str",
    "int",
    "bool",
    "required",
    "optional",
    "secret",
    "password",
    "token",
    "redacted",
    "hidden",
    "masked",
    "changeme",
    "example",
    "sample",
    "dummy",
    "placeholder",
    "value",
    "default",
    "bearer",
    "basic",
];
const PLACEHOLDER: &[&str] = &[
    "xxx",
    "***",
    "...",
    "<",
    ">",
    "{",
    "}",
    "[",
    "]",
    "$",
    "%(",
    "example",
    "your",
    "changeme",
    "placeholder",
    "dummy",
    "redacted",
    "masked",
    "sample",
    "fake",
    "test",
];
const SECRET_WORDS: &[&str] = &["password", "passwd", "secret", "token", "key", "credential"];
const SEQUENCES: &[&str] = &["0123456789", "abcdefghijklmnopqrstuvwxyz", "qwertyuiop"];
const LONGEST_VALUE: usize = 300;
const HASH_PREFIX: &[&str] = &["sha1-", "sha256-", "sha384-", "sha512-", "md5-"];

struct Rx {
    pem: Regex,
    pem_block: Regex,
    formats: Vec<(&'static str, Regex)>,
    url: Regex,
    assign: Regex,
    alone: Regex,
    version: Regex,
    code_ref: Regex,
    letters: Regex,
    phrase: Regex,
    number: Regex,
    token: Regex,
    hex: Regex,
    b64_body: Regex,
    identifier: Regex,
    not_secret_after: Regex,
    cache_input: Regex,
    name_part: Regex,
}

fn rx() -> &'static Rx {
    static R: OnceLock<Rx> = OnceLock::new();
    R.get_or_init(|| Rx {
        pem: Regex::new(r"-----BEGIN ([A-Z0-9]+ )*PRIVATE KEY( BLOCK)?-----").unwrap(),
        pem_block: Regex::new(r"-----BEGIN [A-Z0-9 ]{1,40}-----[\s\S]*?-----END [A-Z0-9 ]{1,40}-----").unwrap(),
        formats: FORMATS.iter().map(|(n, p)| (*n, Regex::new(p).unwrap())).collect(),
        url: Regex::new(r"(?-u:\b)[A-Za-z][A-Za-z0-9+.-]{1,20}://([^ \t\r\n\x0b\x0c/:@]{1,100}):([^ \t\r\n\x0b\x0c/@]{1,200})@[A-Za-z0-9.\[-]").unwrap(),
        assign: Regex::new(r#"([A-Za-z0-9_.-]{1,60})["']?[ \t]*[:=][ \t]*"#).unwrap(),
        alone: Regex::new(r#"(?m)^[ \t]*[-+*>]?[ \t]*["']?([A-Za-z0-9+/=_-]{20,300})["']?,?[ \t]*$"#).unwrap(),
        version: Regex::new(r"^(?:v?[0-9]+(\.[0-9]+)+([-+][A-Za-z0-9.]+)?)$").unwrap(),
        code_ref: Regex::new(r"^(?:[A-Za-z_][A-Za-z0-9_]*(\.[A-Za-z_][A-Za-z0-9_]*)+)$").unwrap(),
        letters: Regex::new(r"^(?:[A-Za-z_-]+:?)$").unwrap(),
        phrase: Regex::new(r"^(?:[A-Za-z][A-Za-z ,.'-]*)$").unwrap(),
        number: Regex::new(r"^(?:[-+]?[0-9]*\.?[0-9]+([eE][-+]?[0-9]+)?)$").unwrap(),
        token: Regex::new(r"^(?:[A-Za-z0-9+/=_-]+)$").unwrap(),
        hex: Regex::new(r"^(?:[0-9a-f]+|[0-9A-F]+)$").unwrap(),
        b64_body: Regex::new(r"^(?:[A-Za-z0-9+/=]+)$").unwrap(),
        identifier: Regex::new(r"^(?:[a-z]{2,})?(?:[A-Z][a-z]{2,}|[0-9]{1,4})+$").unwrap(),
        not_secret_after: Regex::new(r"(?i)(cache hit for|cache restored from key|cache saved with key|cache not found for input keys|docker build( [^\n]*)? (-t|--tag)|#[0-9]+ (naming|unpacking|pushing) to( [a-z0-9.-]+/[a-z0-9._/-]*)?)[: ]*$").unwrap(),
        name_part: Regex::new(r"^(?:[A-Za-z][a-z]+[0-9]{0,2}|[A-Z]{1,5}[0-9]{0,2}|[0-9]{1,3}(\.[0-9])?[A-Za-z]{0,2}|v[0-9]{1,3})$").unwrap(),
        cache_input: Regex::new(r"(?im)^[^\n]*\bRun [A-Za-z0-9_.-]+/[A-Za-z0-9_.-]*cache[A-Za-z0-9_./-]*@").unwrap(),
    })
}

fn norm(key: &str) -> String {
    key.chars().map(|c| c.to_ascii_lowercase()).filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit()).collect()
}

fn has(s: &str, lo: char, hi: char) -> bool {
    s.chars().any(|c| lo <= c && c <= hi)
}

fn distinct(s: &str) -> usize {
    let mut v: Vec<char> = s.chars().collect();
    v.sort_unstable();
    v.dedup();
    v.len()
}

fn real_value(value: &str, quoted: bool, phrase_ok: bool) -> bool {
    let r = rx();
    let low = value.to_ascii_lowercase();
    let len = value.chars().count();
    if len < 6 || WORDS.contains(&low.as_str()) || PLACEHOLDER.iter().any(|p| low.contains(p)) {
        return false;
    }
    if value.contains(' ') && r.phrase.is_match(value) && !phrase_ok {
        return false;
    }
    let first = value.chars().next().unwrap();
    if "=:/~@&|!".contains(first) || (first == '.' && !quoted) {
        return false;
    }
    if r.version.is_match(value) || r.number.is_match(value) {
        return false;
    }
    if value.chars().all(|c| c.is_ascii_digit() || ":.,-/".contains(c)) {
        return false;
    }
    if r.letters.is_match(value) && !(quoted && len >= 8 && has(value, 'a', 'z') && has(value, 'A', 'Z')) {
        return false;
    }
    let n = norm(value);
    if SECRET_WORDS.iter().any(|w| n.contains(w)) {
        return false;
    }
    if !quoted && (r.code_ref.is_match(value) || value.chars().any(|c| "()[]".contains(c))) {
        return false;
    }
    if distinct(&low) <= 2 || SEQUENCES.iter().any(|s| s.contains(low.as_str())) {
        return false;
    }
    true
}

fn kind(c: char) -> u8 {
    if c.is_ascii_uppercase() {
        0
    } else if c.is_ascii_lowercase() {
        1
    } else if c.is_ascii_digit() {
        2
    } else {
        3
    }
}

fn random(value: &str) -> bool {
    let r = rx();
    let len = value.chars().count();
    if !(20..=200).contains(&len) || !r.token.is_match(value) {
        return false;
    }
    let low = value.to_ascii_lowercase();
    if HASH_PREFIX.iter().any(|p| value.starts_with(p)) || low.contains("example") || low.contains("xxxx") {
        return false;
    }
    if value.starts_with('/') || value.contains("__") || value.trim_end_matches('=').contains('=') {
        return false;
    }
    if r.hex.is_match(value) {
        return len != 40 && len != 64 && has(value, '0', '9') && has(&low, 'a', 'f');
    }
    if r.identifier.is_match(value) && value.chars().filter(|c| c.is_ascii_uppercase()).count() >= 3 {
        return false;
    }
    let parts: Vec<&str> = value.split(|c: char| "-_./".contains(c)).filter(|p| !p.is_empty()).collect();
    if parts.len() >= 3 && parts.iter().all(|p| r.name_part.is_match(p)) {
        return false;
    }
    let mut seg = "";
    for s in value.split('/') {
        if s.len() > seg.len() {
            seg = s;
        }
    }
    let b: Vec<char> = seg.chars().collect();
    let changes = b.windows(2).filter(|w| kind(w[0]) != kind(w[1])).count();
    b.len() >= 20
        && has(seg, 'a', 'z')
        && has(seg, 'A', 'Z')
        && has(seg, '0', '9')
        && distinct(seg) >= 12
        && 5 * changes >= 2 * b.len()
}

fn url_secret(text: &str, c: &regex::Captures) -> bool {
    let end = c.get(0).unwrap().end();
    let host: String = text[end - 1..].chars().take(61).collect::<String>().to_ascii_lowercase();
    let first = host.split('/').next().unwrap_or("");
    real_value(c.get(2).unwrap().as_str(), true, false) && !host.starts_with("example") && !first.contains(".example")
}

fn after_label(text: &str, a: &Assignment) -> bool {
    let line_start = text[..a.start].rfind('\n').map_or(0, |i| i + 1);
    let before = &text[line_start..a.value_start];
    let r = rx();
    if r.not_secret_after.is_match(&text[line_start..a.start]) || r.not_secret_after.is_match(before) {
        return true;
    }
    let near: String =
        before.chars().rev().take(20).collect::<String>().chars().rev().collect::<String>().to_ascii_lowercase();
    if near.contains("uuid") || near.contains("guid") {
        return true;
    }
    if matches!(a.name.as_str(), "key" | "restorekeys" | "primarykey") {
        let mut from = line_start;
        for _ in 0..12 {
            if from == 0 {
                break;
            }
            from = text[..from - 1].rfind('\n').map_or(0, |i| i + 1);
        }
        return r.cache_input.is_match(&text[from..line_start]);
    }
    false
}

/// Measurement only (`pithio debug process` with `"safe": false`): what pithio would do without safe mode.
#[cfg(feature = "measurement")]
pub static DISABLED_FOR_MEASUREMENT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Why `text` must not be compressed or stored (a rule name), or None. Terminal colours around a value do not hide it.
pub fn sensitive(text: &str) -> Option<&'static str> {
    let text = &*super::without_ansi(text);
    static MEMO: std::sync::Mutex<Vec<(u64, usize, Option<&'static str>)>> = std::sync::Mutex::new(Vec::new());
    if text.len() < 64 * 1024 {
        check(text, false)
    } else {
        crate::formats::tokens::remembered(text, &MEMO, |t| check(t, false))
    }
}

/// The strong rules only (private keys, provider formats, URL passwords, credential lines), for GitHub Actions logs:
/// GitHub masks every registered secret as `***` there, and the random-looking values left are ids, hashes and cache
/// keys. Accepted risk: an unregistered secret in no known format and on no credential line is not caught in a
/// CI log.
pub fn sensitive_strong(text: &str) -> Option<&'static str> {
    let text = &*super::without_ansi(text);
    static MEMO: std::sync::Mutex<Vec<(u64, usize, Option<&'static str>)>> = std::sync::Mutex::new(Vec::new());
    if text.len() < 64 * 1024 {
        check(text, true)
    } else {
        crate::formats::tokens::remembered(text, &MEMO, |t| check(t, true))
    }
}

fn check(text: &str, strong_only: bool) -> Option<&'static str> {
    #[cfg(feature = "measurement")]
    if DISABLED_FOR_MEASUREMENT.load(std::sync::atomic::Ordering::Relaxed) {
        return None;
    }
    let mut found = strong_secrets(text).next();
    if found.is_none() && !strong_only {
        found = random_secrets(text).next();
    }
    found.map(|(rule, _)| rule)
}

/// Every secret value in `line`, so that other lines with the same value can be found.
pub fn secret_values(line: &str) -> Vec<&str> {
    strong_secrets(line).chain(random_secrets(line)).map(|(_, value)| bare(value)).collect()
}

fn bare(value: &str) -> &str {
    let first = value.split('&').next().unwrap_or(value).trim_end_matches(|c: char| c.is_ascii_punctuation());
    if real_value(first, false, false) {
        first
    } else {
        value
    }
}

fn strong_secrets(text: &str) -> impl Iterator<Item = (&'static str, &str)> {
    let r = rx();
    let private_keys = r.pem.find_iter(text).map(|m| ("private-key", m.as_str()));
    let known_formats = r.formats.iter().flat_map(move |(rule, re)| {
        re.find_iter(text).filter(|m| !m.as_str().to_ascii_lowercase().contains("example")).map(move |m| {
            let value = re.captures_at(text, m.start()).and_then(|c| c.name("value")).unwrap_or(m);
            (*rule, value.as_str())
        })
    });
    let url_passwords = r.url.captures_iter(text).filter(move |c| url_secret(text, c));
    let credentials = assignments(text)
        .filter(|a| names_a_secret(&a.name) && real_value(a.value, a.quoted, a.name.contains("pass")))
        .map(|a| ("credential", a.value));
    private_keys
        .chain(known_formats)
        .chain(url_passwords.map(|c| ("url-password", c.get(2).unwrap().as_str())))
        .chain(credentials)
}

fn random_secrets(text: &str) -> impl Iterator<Item = (&'static str, &str)> {
    let r = rx();
    let values = assignments(text)
        .filter(move |a| {
            !a.inside_quotes
                && !names_a_secret(&a.name)
                && !ID_END.iter().any(|w| a.name.ends_with(w))
                && random(a.value)
                && !after_label(text, a)
        })
        .map(|a| ("random-value", a.value));
    let blocks: Vec<_> = if text.contains("-----BEGIN ") {
        r.pem_block.find_iter(text).map(|m| m.range()).collect()
    } else {
        Vec::new()
    };
    let lines = r.alone.captures_iter(text).filter_map(move |c| {
        let value = c.get(1).unwrap().as_str();
        let in_block = blocks.iter().any(|b| b.contains(&c.get(0).unwrap().start()));
        let base64_body = matches!(value.len(), 64 | 76) && r.b64_body.is_match(value);
        (!in_block && !base64_body && random(value)).then_some(("random-line", value))
    });
    values.chain(lines)
}

fn names_a_secret(name: &str) -> bool {
    STRONG.iter().any(|w| name.contains(w)) || STRONG_END.iter().any(|w| name.ends_with(w))
}

struct Assignment<'a> {
    start: usize,
    value_start: usize,
    name: String,
    value: &'a str,
    quoted: bool,
    inside_quotes: bool,
}

fn assignments(text: &str) -> impl Iterator<Item = Assignment<'_>> {
    let (mut from, mut outer_end, mut outer_quoted) = (0, 0, false);
    std::iter::from_fn(move || loop {
        let found = rx().assign.find_at(text, from)?;
        let (start, value_start) = (found.start(), found.end());
        from = value_start;
        let Some((value, quoted)) = assigned_value(&text[value_start..]) else { continue };
        let inside_quotes = outer_quoted && value_start < outer_end;
        if start >= outer_end {
            outer_end = value_start + value.len() + 2 * usize::from(quoted);
            outer_quoted = quoted;
        }
        let label = found.as_str().trim_end_matches(['"', '\'', ' ', '\t', ':', '=']);
        let name = norm(label);
        let test_result = matches!(label, "PASS" | "FAIL" | "SKIP") && text[..start].ends_with("--- ");
        let harmless = NOT_NAMES.iter().any(|n| name.ends_with(n)) || EXACT_NOT.contains(&name.as_str());
        if !name.is_empty() && !test_result && !harmless {
            return Some(Assignment { start, value_start, name, value, quoted, inside_quotes });
        }
    })
}

fn assigned_value(text: &str) -> Option<(&str, bool)> {
    if let Some(quote) = text.chars().next().filter(|c| matches!(c, '"' | '\'')) {
        let value = up_to(&text[1..], |c| c == quote || c == '\n');
        return text[1 + value.len()..].starts_with(quote).then_some((value, true));
    }
    let value = up_to(text, |c| " \t\r\n\x0b\x0c\"',;}]".contains(c));
    (!value.is_empty()).then_some((value, false))
}

fn up_to(text: &str, ends: impl Fn(char) -> bool) -> &str {
    let end = text.char_indices().enumerate().find(|&(n, (_, c))| n == LONGEST_VALUE || ends(c));
    end.map_or(text, |(_, (at, _))| &text[..at])
}

/// The raw hook event, and every string inside it decoded (JSON escapes hide quotes and line breaks).
pub fn sensitive_event(raw: &str) -> bool {
    if sensitive(raw).is_some() {
        return true;
    }
    fn strings<'a>(v: &'a serde_json::Value, out: &mut Vec<&'a str>) {
        match v {
            serde_json::Value::String(s) => out.push(s),
            serde_json::Value::Array(a) => a.iter().for_each(|x| strings(x, out)),
            serde_json::Value::Object(o) => o.values().for_each(|x| strings(x, out)),
            _ => {}
        }
    }
    match serde_json::from_str::<serde_json::Value>(raw) {
        Ok(v) => {
            let mut out = Vec::new();
            strings(&v, &mut out);
            sensitive(&out.join("\n")).is_some()
        }
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    //! One test per rule group in docs/safety-rules.md. Fake tokens are assembled at run time so the source never
    //! contains anything shaped like a real token.
    use super::{secret_values, sensitive};

    const R: &str = "A1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q7r8S9t0U1v2W3x4Y5z6";

    fn cat(parts: &[&str]) -> String {
        parts.concat()
    }

    #[test]
    fn rule1_private_key() {
        assert_eq!(sensitive(&cat(&["-----BEGIN ", "OPENSSH PRIVATE KEY-----\nabc"])), Some("private-key"));
    }

    #[test]
    fn rule2_provider_formats() {
        let cases = [
            ("aws-access-key", cat(&["id = ", "AKIA", "Q3EGRT7XK2MZP4WN"])),
            ("github-token", cat(&["ghp", "_", &R[..36]])),
            ("github-pat", cat(&["github", "_pat_", R])),
            ("slack-token", cat(&["xoxb", "-1234567890-", &R[..24]])),
            ("stripe-key", cat(&["sk", "_live_", &R[..24]])),
            ("anthropic-key", cat(&["sk-", "ant-api03-", &R[..40]])),
            ("openai-key", cat(&["sk-", "proj-", &R[..40]])),
            ("huggingface-token", cat(&["hf", "_", &R[..34]])),
            ("jwt", cat(&["eyJ", "hbGciOiJIUzI1NiJ9.", "eyJ", "zdWIiOiIxMjM0NSJ9.", &R[..30]])),
            ("auth-header", cat(&["Authorization: Bearer ", &R[..30]])),
        ];
        for (rule, text) in cases {
            assert_eq!(sensitive(&text), Some(rule), "{rule}");
        }
        assert_eq!(sensitive(&cat(&["AKIA", "IOSFODNN7EXAMPLE"])), None);
    }

    #[test]
    fn rule3_url_password() {
        assert_eq!(sensitive(&cat(&["postgres://app:", "Qz7xK29mPw", "@db.internal/prod"])), Some("url-password"));
        assert_eq!(sensitive(&cat(&["https://user:", "Qz7xK29mPw", "@example.com/x"])), None);
        assert_eq!(sensitive("https://user:password@db.internal/x"), None);
    }

    #[test]
    fn rule4_credential_lines() {
        let s = cat(&["Qz7", "xK29m!Pw"]);
        for line in [
            format!("DB_PASSWORD={s}"),
            format!("  password: {s}"),
            format!("\"client_secret\": \"{s}\""),
            format!("SUPER_SECRET_VALUES = '{s}'"),
            "secret = 'notHighEnoughEntropy'".to_string(),
        ] {
            assert_eq!(sensitive(&line), Some("credential"), "{line}");
        }
        for line in [
            "fix: password reset flow",
            "max_tokens: 4096",
            "password: ${DB_PASSWORD}",
            "api_key = os.environ[\"API_KEY\"]",
            "token: 1.2.3",
            "\"nextToken\": \"eyJhbGciOi\"",
            "PWD=/home/dev/project",
            "token=\"access_token\"",
            "Access-Control-Allow-Credentials: true",
            "token_description = \"My Item\"",
            "password: ********",
            "input_cost_per_token: 1.25e-05",
        ] {
            assert_eq!(sensitive(line), None, "{line}");
        }
    }

    #[test]
    fn rule5_and_6_random_values_and_lines() {
        let key = cat(&["q8Rz", "T2vNw7Lk", "P4mXc9Bf", "J6hYd3Gs"]);
        assert_eq!(sensitive(&format!("key=\"{key}\"")), Some("random-value"));
        assert_eq!(sensitive(&format!("mimi={key}")), Some("random-value"));
        assert_eq!(sensitive(&format!("    \"{key}\",")), Some("random-line"));
        for text in [
            "commit 3f9a1c2e4b5d6f7081928374655647382910abcd".to_string(),
            format!("\"id\": \"1Bxi{}\"", "MVs0XRA5nFMdKvBdBZjgmUUqptlbs74OgvE2upms"),
            format!("\"sig\": \"MEYCIQ{key}\""),
            "\"md5\": \"68f6982cc07dde78f4b500db829860bd\"".to_string(),
            "cwd: /workspace/DavidVujic__python-polylith__stable-37".to_string(),
            "input_spec = Generate5ttInputSpec".to_string(),
            format!("golang.org/x/text v0.3.7 h1:{}", "olpwvP2KacW1ZWvsR7uQhoyTYvKAupfQrRGBFM352Gk="),
            format!("-----BEGIN CERTIFICATE-----\n{key}{key}\n-----END CERTIFICATE-----"),
        ] {
            assert_eq!(sensitive(&text), None, "{text}");
        }
    }

    #[test]
    fn a_secret_is_found_behind_colours_and_line_numbers() {
        let s = cat(&["Qz7", "xK29m!Pw"]);
        for line in [
            format!("\x1b[33mpassword={s}\x1b[0m"),
            format!("password=\x1b[1;33m{s}\x1b[0m"),
            format!("src/settings.py:12:api_key = '{s}'"),
            format!("src/settings.py-13-api_key='{s}'"),
            format!("12:api_key = \"{s}\""),
            format!(".env:API_KEY={s}"),
            format!("config/app.yml:password: {s}"),
            format!("GET https://api.internal/v1/items?page=2&api_key={s}"),
            format!("config.json:12:  \"db_password\": \"{s}\","),
            format!("settings.py:12:    'password': '{s}'"),
            format!("app.yml:7: \"api_key\": \"{s}\""),
            format!("C:\\app\\config.json:12:  \"db_password\": \"{s}\""),
        ] {
            assert_eq!(sensitive(&line), Some("credential"), "{line}");
        }
        for line in [
            "src/settings.py:12:api_key = os.environ[\"API_KEY\"]",
            "src/login.ts:40:const token: string = readToken()",
            "src/login.rs:7:    pub token: Token,",
            "docs/setup.md:3:password: ${DB_PASSWORD}",
            "\x1b[32mtest token_limit.rs:12:5 ... ok\x1b[0m",
            "config.json:12:  \"token_type\": \"bearer\",",
            "config.json:12:  \"password\": \"",
        ] {
            assert_eq!(sensitive(line), None, "{line}");
        }
    }

    #[test]
    fn a_secret_is_found_inside_a_quoted_value() {
        let s = cat(&["Qz7", "xK29m!Pw"]);
        for line in [
            format!("docker run -e 'DB_PASSWORD={s}' app"),
            format!("conn = \"Server=x;Password={s};Db=1\""),
            format!("body = '{{\"password\": \"{s}\"}}'"),
            format!("run.sh:12: \"export TOKEN='{s}'\""),
            format!("test.py:12: '{{\"api_key\": \"{s}\"}}'"),
        ] {
            assert_eq!(sensitive(&line), Some("credential"), "{line}");
        }
        assert_eq!(sensitive(&format!("sign.py:9: \"key={}\"", &R[..32])), Some("random-value"));
        assert_eq!(sensitive("<link rel=\"icon\" href=\"/icon.png?v=8944a05a8b601855de116c8a56d3b3ae\">"), None);
    }

    #[test]
    fn every_secret_value_of_a_line_is_listed() {
        let (a, b) = (cat(&["Qz7", "xK29m!Pw"]), &R[..30]);
        let line = format!("login password={a} Authorization: Bearer {b} postgres://app:{a}@db.internal/x");
        let mut values = secret_values(&line);
        values.sort_unstable();
        values.dedup();
        assert_eq!(values, [b, a.as_str()]);
        assert_eq!(secret_values(&format!("GET /v1/items?api_key={b}&page=2")), [b]);
        assert_eq!(secret_values(&format!("sent Authorization: Bearer {b}.")), [b]);
        let short = &a[..6];
        assert_eq!(secret_values(&format!("GET /v1/items?api_key={short}&page=2")), [short]);
        assert_eq!(secret_values(&format!("password={short}.")), [short]);
        assert_eq!(secret_values("token=select&x=1"), ["select&x=1"]);
        assert!(secret_values("max_tokens: 4096").is_empty());
    }

    #[test]
    fn ci_log_false_alarms_and_what_still_counts() {
        let key = cat(&["q8Rz", "T2vNw7Lk", "P4mXc9Bf", "J6hYd3Gs"]);
        for text in [
            "thread 'main' panicked at crates\\cli\\tests\\output_token_limit.rs:123:45:".to_string(),
            "lld-link: warning: duplicate symbol: BrotliSafeReadBits32Slow".to_string(),
            format!("Cache hit for: node-cache-Linux-x64-npm-{key}"),
            format!("Cache restored from key: Linux-cargo-{key}"),
            format!("/usr/bin/docker build -t fe{key}:{key} -f Dockerfile ."),
            format!("#10 naming to docker.io/library/fe{key}:{key} done"),
            "\"model\": \"Qwen/Qwen3-VL-Reranker-8B-Instruct\"".to_string(),
            "model_id = meta-llama/Llama-3.1-8B-Instruct-GGUF".to_string(),
            "InvalidUuidStringException: Invalid UUID string: 1ee9aa1b6510f3e2b2b9cd9e5a6f4a3c".to_string(),
            "    --- PASS: FuzzParse/seed#0 (0.00s)".to_string(),
            format!("##[group]Run actions/cache@v4\nwith:\n  path: ~/.npm\n  key: Linux-node-{key}\n  restore-keys: Linux-node-\n"),
        ] {
            assert_eq!(sensitive(&text), None, "{text}");
        }
        assert_eq!(sensitive(&format!("Cache key: {key}")), Some("random-value"));
        assert_eq!(sensitive("dd_api_key: 1ee9aa1b6510f3e2b2b9cd9e5a6f4a3c"), Some("credential"));
        assert_eq!(sensitive("token: 1ee9aa1b6510f3e2b2b9cd9e5a6f4a3c"), Some("credential"));
        assert_eq!(sensitive("db pass: Zx81qPw7mN4/rT2#9"), Some("credential"));
        assert_eq!(sensitive("PASS: Zx81qPw7mN4/rT2#9"), Some("credential"));
        assert_eq!(sensitive(&format!("##[group]Run ./deploy.sh\nwith:\n  key: {key}\n")), Some("random-value"));
        assert_eq!(
            sensitive(&format!("Run actions/cache@v4\n{}  key: {key}\n", "x\n".repeat(14))),
            Some("random-value")
        );
        assert_eq!(sensitive(&format!("deploy_key: {key}")), Some("random-value"));
        assert_eq!(sensitive("api_token: 9f8a7Bq21Lp0xZ"), Some("credential"));
        assert_eq!(sensitive("password = hunter2:123"), Some("credential"));
        assert_eq!(sensitive(&format!("value: Ab{key}")), Some("random-value"));
        assert_eq!(sensitive(&format!("value: q8Rz-{}-x9", cat(&["T2vNw7Lk", "P4mXc9Bf"]))), Some("random-value"));
    }
}
