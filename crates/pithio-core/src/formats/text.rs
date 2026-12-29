//! String rules matching Python's `str` (whitespace, case, digits, slicing by characters), so output is the same
//! as the JSON and text conventions agents' tools produce.

/// Python `str.isspace()` for one character: Rust's Unicode White_Space plus U+001C..U+001F.
pub fn is_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// Python `s.strip()`.
pub fn strip(s: &str) -> &str {
    s.trim_matches(is_space)
}

/// Python `s.split()` (no argument): runs of whitespace, no empty pieces.
pub fn split_ws(s: &str) -> Vec<&str> {
    s.split(is_space).filter(|p| !p.is_empty()).collect()
}

/// Python `len(s)` (code points).
pub fn len(s: &str) -> usize {
    s.chars().count()
}

/// Python `s[:n]` (first n code points).
pub fn head(s: &str, n: usize) -> &str {
    match s.char_indices().nth(n) {
        Some((i, _)) => &s[..i],
        None => s,
    }
}

use unicode_general_category::{get_general_category, GeneralCategory as G};

const DIGIT_EXTRA: &[(u32, u32)] = &[
    (0xB2, 0xB3),
    (0xB9, 0xB9),
    (0x1369, 0x1371),
    (0x19DA, 0x19DA),
    (0x2070, 0x2070),
    (0x2074, 0x2079),
    (0x2080, 0x2089),
    (0x2460, 0x2468),
    (0x2474, 0x247C),
    (0x2488, 0x2490),
    (0x24EA, 0x24EA),
    (0x24F5, 0x24FD),
    (0x24FF, 0x24FF),
    (0x2776, 0x277E),
    (0x2780, 0x2788),
    (0x278A, 0x2792),
    (0x10A40, 0x10A43),
    (0x10E60, 0x10E68),
    (0x11052, 0x1105A),
    (0x1F100, 0x1F10A),
];

fn is_digit_char(c: char) -> bool {
    get_general_category(c) == G::DecimalNumber || DIGIT_EXTRA.iter().any(|(a, b)| (*a..=*b).contains(&(c as u32)))
}

/// `1 line`, `2 lines`: a count with its noun, which takes an `s`.
pub fn count(n: usize, noun: &str) -> String {
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}

/// How many lines a text has; a line ending at the end of the text does not start another line.
pub fn line_count(text: &str) -> usize {
    text.matches('\n').count() + usize::from(!text.is_empty() && !text.ends_with('\n'))
}

/// Python `s.isdigit()` (False for "").
pub fn isdigit(s: &str) -> bool {
    !s.is_empty() && s.chars().all(is_digit_char)
}

/// Python `s[a:b]` by code points (clamped like Python slicing; b = None → end).
pub fn slice(s: &str, a: usize, b: Option<usize>) -> &str {
    let start = s.char_indices().nth(a).map(|(i, _)| i).unwrap_or(s.len());
    let end = match b {
        Some(b) if b <= a => return "",
        Some(b) => s.char_indices().nth(b).map(|(i, _)| i).unwrap_or(s.len()),
        None => s.len(),
    };
    &s[start..end.max(start)]
}

/// Regex class text equal to Python's `\s` (Rust's `\s` lacks U+001C..U+001F).
pub const S: &str = r"[\s\x1c-\x1f]";
/// Regex class text equal to Python's `\S`.
pub const NS: &str = r"[^\s\x1c-\x1f]";

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn python_whitespace() {
        assert_eq!(strip("\x1c a b \u{a0}\n"), "a b");
        assert_eq!(split_ws(" a\x1fb  c\t"), vec!["a", "b", "c"]);
        assert_eq!(len("héllo🚀"), 6);
        assert_eq!(head("héllo🚀", 2), "hé");
        assert_eq!(head("ab", 5), "ab");
    }
}
