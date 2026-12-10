//! Structural shaping of connector JSON: drop empty values, avatar/icon links, API
//! self-links and URL templates, opaque internal ids, duplicated rich-text copies; flatten person / named-enum
//! wrappers; never touch keys, ids, numbers, user-facing links, bodies, dates. Every removal is counted (`Removed`)
//! and reported by `removed_note`, a counter the caller clears per output.

use crate::formats::doctree;
use crate::formats::json::Val;
use crate::formats::text;
use crate::formats::value::{is_str, truthy, ValRes};
use indexmap::IndexMap;
use regex::Regex;
use std::collections::{BTreeSet, HashMap};
use std::sync::OnceLock;

const DROP_KEYS: &[&str] = &[
    "_highlightResult",
    "_snippetResult",
    "avatar_url",
    "avatarUrls",
    "avatarUrl",
    "gravatar_id",
    "node_id",
    "_links",
    "iconUrl",
    "icon_url",
    "icons",
    "expand",
    "statusCategory",
    "user_profile",
    "client_msg_id",
    "app_id",
    "events_url",
    "received_events_url",
    "followers_url",
    "following_url",
    "gists_url",
    "starred_url",
    "subscriptions_url",
    "organizations_url",
    "repos_url",
];
const KEEP_URL_KEYS: &[&str] =
    &["html_url", "permalink", "webUrl", "web_url", "browse_url", "url_private", "download_url"];
const ENUM_KEYS: &[&str] = &[
    "self",
    "id",
    "name",
    "description",
    "iconUrl",
    "statusCategory",
    "key",
    "colorName",
    "value",
    "subtask",
    "avatarId",
    "hierarchyLevel",
    "entityId",
    "untranslatedName",
    "statusColor",
];
const USER_NOISE: &[&str] =
    &["login", "id", "node_id", "type", "site_admin", "user_view_type", "gravatar_id", "avatar_url"];

fn api_url() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"https?://api\.github\.com/|/rest/api/|\{[/?]").unwrap())
}

fn obj_dump() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"\b[a-z]\w*(\.\w+){2,}@[0-9a-f]{6,}").unwrap())
}

/// What one shaping pass removed, by kind: how many, and the field names (so the agent knows what exists and can
/// fetch it, e.g. `node_id` for a GraphQL call).
/// More distinct people than this: none are listed (the list would cost more than it saves).
pub const MAX_PEOPLE: usize = 40;

#[derive(Default, Debug)]
pub struct Removed(pub HashMap<String, (usize, BTreeSet<String>)>, pub Vec<Val>);

impl Removed {
    /// Each distinct person object reduced to its name above, in full, in the order first seen, so fields such as `id`,
    /// `node_id` and `site_admin` stay visible.
    pub fn people(&self) -> &[Val] {
        &self.1
    }
    fn add_person(&mut self, d: &IndexMap<String, Val>) {
        let kept: IndexMap<String, Val> = d.iter()
            .filter(|(k, v)| (*k == "node_id" || !DROP_KEYS.contains(&k.as_str())) && !is_empty(v)
                && !matches!(v, Val::Str(s) if !KEEP_URL_KEYS.contains(&k.as_str()) && (k.ends_with("_url") || *k == "url") && api_url().is_match(s)))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let v = Val::Dict(kept);
        if self.1.len() <= MAX_PEOPLE && !self.1.contains(&v) {
            self.1.push(v);
        }
    }
    fn add(&mut self, kind: &str) {
        self.0.entry(kind.to_string()).or_default().0 += 1;
    }
    fn add_field(&mut self, kind: &str, field: &str) {
        let e = self.0.entry(kind.to_string()).or_default();
        e.0 += 1;
        e.1.insert(field.to_string());
    }
    /// `removed_note()`: kinds by count (desc), then name.
    pub fn note(&self) -> String {
        let mut items: Vec<(&String, &(usize, BTreeSet<String>))> = self.0.iter().collect();
        items.sort_by(|a, b| b.1 .0.cmp(&a.1 .0).then(a.0.cmp(b.0)));
        let parts: Vec<String> = items
            .iter()
            .map(|(k, (n, fields))| {
                if fields.is_empty() {
                    return format!("{k} {n}");
                }
                let mut names: Vec<&str> = fields.iter().take(12).map(String::as_str).collect();
                if fields.len() > 12 {
                    names.push("...");
                }
                format!("{k} {n} ({})", names.join(", "))
            })
            .collect();
        if parts.is_empty() {
            String::new()
        } else {
            format!("removed or simplified (all kept in the original): {}", parts.join(", "))
        }
    }
}

pub fn is_empty(v: &Val) -> bool {
    match v {
        Val::Null => true,
        Val::Str(s) => s.is_empty(),
        Val::List(l) => l.is_empty(),
        Val::Dict(d) => d.is_empty(),
        _ => false,
    }
}

fn keys_subset(d: &IndexMap<String, Val>, allowed: &[&str]) -> bool {
    d.keys().all(|k| allowed.contains(&k.as_str()))
}

fn flatten(d: &IndexMap<String, Val>) -> Option<String> {
    if let Some(Val::Str(login)) = d.get("login") {
        if d.contains_key("id") || d.contains_key("html_url") || d.contains_key("type") {
            let has_info = d
                .iter()
                .any(|(k, v)| !USER_NOISE.contains(&k.as_str()) && !k.ends_with("_url") && k != "url" && !is_empty(v));
            return if has_info { None } else { Some(login.clone()) };
        }
    }
    if let Some(Val::Str(dn)) = d.get("displayName") {
        if ["accountId", "emailAddress", "accountType", "name", "key"].iter().any(|k| d.contains_key(*k)) {
            let user = ["accountId", "name"].iter().find_map(|k| match d.get(*k) {
                Some(Val::Str(u)) if !u.is_empty() && u != dn => Some(u.as_str()),
                _ => None,
            });
            return Some(match user {
                Some(u) => format!("{dn} ({u})"),
                None => dn.clone(),
            });
        }
    }
    if let Some(Val::Str(name)) = d.get("name") {
        if d.len() <= 9
            && (d.contains_key("self") || d.contains_key("iconUrl") || d.contains_key("statusCategory"))
            && keys_subset(d, ENUM_KEYS)
        {
            return Some(name.clone());
        }
    }
    if let Some(Val::Str(rn)) = d.get("real_name") {
        if d.contains_key("is_bot") {
            if let Some(Val::Str(id)) = d.get("id") {
                return Some(format!("{rn} ({id})"));
            }
        }
    }
    None
}

fn typed_wrapper(d: &IndexMap<String, Val>) -> Option<&Val> {
    let Some(Val::Str(t)) = d.get("type") else { return None };
    if d.contains_key(t.as_str())
        && d.keys().all(|k| ["id", "type", "has_more", "next_cursor"].contains(&k.as_str()) || k == t)
    {
        let v = &d[t.as_str()];
        if !matches!(v, Val::Null) {
            return Some(v);
        }
    }
    None
}

pub fn shape(obj: &Val, removed: &mut Removed) -> ValRes<Val> {
    stacker::maybe_grow(64 * 1024, 2 * 1024 * 1024, || shape_inner(obj, removed))
}

fn shape_inner(obj: &Val, removed: &mut Removed) -> ValRes<Val> {
    if let Some(conv) = doctree::inline(obj)? {
        removed.add("rich-text document written as Markdown");
        return Ok(Val::Str(conv));
    }
    match obj {
        Val::Dict(d) => {
            if let Some(tw) = typed_wrapper(d) {
                return shape(tw, removed);
            }
            if d.get("object").is_some_and(|o| is_str(o, "user"))
                && keys_subset(d, &["object", "id", "name", "avatar_url", "type", "person", "bot"])
            {
                let name = d.get("name").cloned().unwrap_or(Val::Null);
                let id = d.get("id").cloned().unwrap_or(Val::Null);
                removed.add("person object reduced to its name and id");
                return Ok(match (&name, &id) {
                    (Val::Str(n), Val::Str(i)) if !n.is_empty() => Val::Str(format!("{n} ({i})")),
                    _ if truthy(&name) => name,
                    _ => id,
                });
            }
            if let Some(Val::Str(name)) = d.get("name") {
                if keys_subset(d, &["id", "name", "color", "description", "default", "node_id", "url"])
                    && d.contains_key("color")
                    && d.get("description").is_none_or(is_empty)
                {
                    removed.add("label object reduced to its name");
                    return Ok(Val::Str(name.clone()));
                }
            }
            if let Some(flat) = flatten(d) {
                removed.add("person, status or priority object reduced to its name (a person's id kept)");
                if d.contains_key("login") {
                    removed.add_person(d);
                }
                return Ok(Val::Str(flat));
            }
            let text_is_str = matches!(d.get("text"), Some(Val::Str(_)));
            let mut out: IndexMap<String, Val> = IndexMap::new();
            for (k, v) in d {
                let slack_team = k == "team"
                    && matches!(v, Val::Str(t) if t.len() >= 7 && t.starts_with('T') && t.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()));
                if DROP_KEYS.contains(&k.as_str()) || slack_team {
                    removed.add_field("link, avatar, icon or API metadata field", k);
                    continue;
                }
                if k == "blocks" && text_is_str {
                    removed.add_field("duplicate rich-text copy", k);
                    continue;
                }
                if let Val::Str(sv) = v {
                    if !KEEP_URL_KEYS.contains(&k.as_str())
                        && (k == "self" || k.ends_with("_url") || k == "url")
                        && api_url().is_match(sv)
                    {
                        removed.add_field("API link field", k);
                        continue;
                    }
                }
                let sv = shape(v, removed)?;
                if is_empty(&sv) {
                    removed.add_field(
                        if is_empty(v) {
                            "empty field (null, \"\", [] or {})"
                        } else {
                            "field left empty by the above"
                        },
                        k,
                    );
                    continue;
                }
                out.insert(k.clone(), sv);
            }
            Ok(Val::Dict(out))
        }
        Val::List(l) => {
            let mut out = Vec::with_capacity(l.len());
            for v in l {
                out.push(shape(v, removed)?);
            }
            Ok(Val::List(out))
        }
        Val::Str(s) if text::len(s) > 200 && obj_dump().find_iter(s).count() >= 3 => {
            removed.add("internal object dump");
            Ok(Val::Str(format!("[internal object dump, {} chars, omitted]", text::len(s))))
        }
        _ => Ok(obj.clone()),
    }
}
