//! Operations on decoded JSON values, with Python's rules (truthiness, `str()`, `repr()`, `==`, `dict.get`,
//! iteration, `str.join`). A type mismatch (`.get` on a string, joining a non-string) is a `ValErr`; the pipeline
//! returns it and the entry points pass the output through unchanged.

use crate::formats::json::{float_repr, Val};
use unicode_general_category::{get_general_category, GeneralCategory as G};

#[derive(Debug, Clone, PartialEq)]
pub struct ValErr(pub String);
pub type ValRes<T> = Result<T, ValErr>;

pub fn err<T>(m: &str) -> ValRes<T> {
    Err(ValErr(m.to_string()))
}

/// Python truthiness of a JSON value.
pub fn truthy(v: &Val) -> bool {
    match v {
        Val::Null => false,
        Val::Bool(b) => *b,
        Val::Int(s) => s != "0",
        Val::Float(f) => *f != 0.0,
        Val::Str(s) => !s.is_empty(),
        Val::List(l) => !l.is_empty(),
        Val::Dict(d) => !d.is_empty(),
    }
}

/// `a or b` (returns the first truthy operand, else the last).
pub fn or<'a>(a: &'a Val, b: &'a Val) -> &'a Val {
    if truthy(a) {
        a
    } else {
        b
    }
}

fn float_str(f: f64) -> String {
    if f.is_nan() {
        "nan".into()
    } else if f.is_infinite() {
        if f > 0.0 {
            "inf".into()
        } else {
            "-inf".into()
        }
    } else {
        float_repr(f)
    }
}

/// Python `str(v)` (also what f-strings print).
pub fn to_text(v: &Val) -> String {
    match v {
        Val::Str(s) => s.clone(),
        _ => repr(v),
    }
}

fn printable(c: char) -> bool {
    if c == ' ' {
        return true;
    }
    !matches!(
        get_general_category(c),
        G::Control
            | G::Format
            | G::Surrogate
            | G::PrivateUse
            | G::Unassigned
            | G::LineSeparator
            | G::ParagraphSeparator
            | G::SpaceSeparator
    )
}

/// Python `repr(str)`.
pub fn str_repr(s: &str) -> String {
    let q = if s.contains('\'') && !s.contains('"') { '"' } else { '\'' };
    let mut out = String::new();
    out.push(q);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == q => {
                out.push('\\');
                out.push(c);
            }
            c if printable(c) => out.push(c),
            c => {
                let n = c as u32;
                if n < 0x100 {
                    out.push_str(&format!("\\x{n:02x}"))
                } else if n < 0x10000 {
                    out.push_str(&format!("\\u{n:04x}"))
                } else {
                    out.push_str(&format!("\\U{n:08x}"))
                }
            }
        }
    }
    out.push(q);
    out
}

/// Python `repr(v)` for decoded JSON values.
pub fn repr(v: &Val) -> String {
    match v {
        Val::Null => "None".into(),
        Val::Bool(b) => {
            if *b {
                "True".into()
            } else {
                "False".into()
            }
        }
        Val::Int(s) => s.clone(),
        Val::Float(f) => float_str(*f),
        Val::Str(s) => str_repr(s),
        Val::List(l) => format!("[{}]", l.iter().map(repr).collect::<Vec<_>>().join(", ")),
        Val::Dict(d) => format!(
            "{{{}}}",
            d.iter().map(|(k, x)| format!("{}: {}", str_repr(k), repr(x))).collect::<Vec<_>>().join(", ")
        ),
    }
}

fn as_f64(v: &Val) -> Option<f64> {
    match v {
        Val::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        Val::Int(s) => s.parse::<f64>().ok(),
        Val::Float(f) => Some(*f),
        _ => None,
    }
}

/// Python `a == b` for decoded JSON values (1 == 1.0 == True; containers element-wise).
pub fn loose_eq(a: &Val, b: &Val) -> bool {
    match (a, b) {
        (Val::Null, Val::Null) => true,
        (Val::Str(x), Val::Str(y)) => x == y,
        (Val::Int(x), Val::Int(y)) => x == y,
        (Val::List(x), Val::List(y)) => x.len() == y.len() && x.iter().zip(y).all(|(p, q)| loose_eq(p, q)),
        (Val::Dict(x), Val::Dict(y)) => {
            x.len() == y.len() && x.iter().all(|(k, p)| y.get(k).is_some_and(|q| loose_eq(p, q)))
        }
        _ => match (as_f64(a), as_f64(b)) {
            (Some(x), Some(y)) => x == y,
            _ => false,
        },
    }
}

pub fn is_str(v: &Val, s: &str) -> bool {
    matches!(v, Val::Str(x) if x == s)
}

pub static NONE: Val = Val::Null;

/// `v.get(key)` → `None` (Python None → `&Val::Null` when missing); AttributeError if v is not a dict.
pub fn get<'a>(v: &'a Val, key: &str) -> ValRes<&'a Val> {
    match v {
        Val::Dict(d) => Ok(d.get(key).unwrap_or(&NONE)),
        Val::Str(_) => err("'str' object has no attribute 'get'"),
        Val::List(_) => err("'list' object has no attribute 'get'"),
        _ => err("object has no attribute 'get'"),
    }
}

/// `v.get(key, default)`.
pub fn get_or<'a>(v: &'a Val, key: &str, default: &'a Val) -> ValRes<&'a Val> {
    match v {
        Val::Dict(d) => Ok(d.get(key).unwrap_or(default)),
        _ => get(v, key),
    }
}

/// `d.get(k)` where k is itself a value (Python hashes it): str keys look up, other scalars never match a JSON key,
/// lists/dicts raise TypeError (unhashable).
pub fn get_by<'a>(v: &'a Val, key: &Val) -> ValRes<&'a Val> {
    match key {
        Val::Str(k) => get(v, k),
        Val::List(_) | Val::Dict(_) => err("unhashable type"),
        _ => get(v, "\u{0}\u{0}no-such-key\u{0}"),
    }
}

/// `k in d` for a dict d (TypeError if not a container that supports it).
pub fn contains_key(v: &Val, key: &str) -> ValRes<bool> {
    match v {
        Val::Dict(d) => Ok(d.contains_key(key)),
        Val::List(l) => Ok(l.iter().any(|x| is_str(x, key))),
        Val::Str(s) => Ok(s.contains(key)),
        _ => err("argument of type is not iterable"),
    }
}

/// `for x in v` (lists yield items, dicts yield keys, strings yield characters).
pub fn iter(v: &Val) -> ValRes<Vec<Val>> {
    match v {
        Val::List(l) => Ok(l.clone()),
        Val::Dict(d) => Ok(d.keys().map(|k| Val::Str(k.clone())).collect()),
        Val::Str(s) => Ok(s.chars().map(|c| Val::Str(c.to_string())).collect()),
        _ => err("object is not iterable"),
    }
}

/// `sep.join(items)` (TypeError if an item is not a str).
pub fn join(sep: &str, items: &[Val]) -> ValRes<String> {
    let mut parts = Vec::with_capacity(items.len());
    for (i, x) in items.iter().enumerate() {
        match x {
            Val::Str(s) => parts.push(s.as_str()),
            _ => return err(&format!("sequence item {i}: expected str instance")),
        }
    }
    Ok(parts.join(sep))
}

/// `a + b` where a is a str (TypeError unless b is a str).
pub fn concat(a: &str, b: &Val) -> ValRes<String> {
    match b {
        Val::Str(s) => Ok(format!("{a}{s}")),
        _ => err("can only concatenate str (not other) to str"),
    }
}

/// Python `int(v)`.
pub fn to_int(v: &Val) -> ValRes<i64> {
    match v {
        Val::Bool(b) => Ok(*b as i64),
        Val::Int(s) => s.parse::<i64>().or_else(|_| err("int too large")),
        Val::Float(f) if f.is_finite() => Ok(f.trunc() as i64),
        Val::Float(_) => err("cannot convert float NaN or infinity to integer"),
        Val::Str(s) => {
            crate::formats::text::strip(s).replace('_', "").parse::<i64>().or_else(|_| err("invalid literal for int()"))
        }
        _ => err("int() argument must be a string or a number"),
    }
}

pub fn s(x: &str) -> Val {
    Val::Str(x.to_string())
}
