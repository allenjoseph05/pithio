//! What a view with line numbers writes where it leaves lines out.

use crate::formats::text;

/// A note costs about as much as this many characters of text: a shorter gap is shown instead of announced.
pub const NOTE_CHARS: usize = 60;

/// One line of a view with line numbers.
pub fn numbered(at: usize, line: &str) -> String {
    format!("{}: {line}", at + 1)
}

/// What stands for `lines[from..to]`, `problems` of which name a problem: nothing when they are blank, the lines
/// themselves when they are at most `shown` characters, otherwise a note with their numbers.
pub fn left_out(lines: &[&str], from: usize, to: usize, problems: usize, shown: usize) -> Vec<String> {
    let hidden: Vec<usize> = (from..to).filter(|&i| !lines[i].trim().is_empty()).collect();
    let chars: usize = hidden.iter().map(|&i| text::len(lines[i])).sum();
    if chars <= shown {
        return hidden.iter().map(|&i| numbered(i, lines[i])).collect();
    }
    let note = match (to - from, problems) {
        (1, 0) => format!("[… line {to} NOT shown]"),
        (1, _) => format!("[… line {to} NOT shown, it names a problem]"),
        (n, 0) => format!("[… lines {}-{to} NOT shown: {n} lines]", from + 1),
        (n, p) => format!("[… lines {}-{to} NOT shown: {n} lines, {p} of them naming a problem]", from + 1),
    };
    vec![note]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_gap_is_announced_only_when_the_note_is_shorter_than_what_it_hides() {
        let long = "x".repeat(70);
        let lines = ["a", "", "  ", "short line", "b", &long, "c", "one", "two", "d"];
        assert!(left_out(&lines, 1, 3, 0, NOTE_CHARS).is_empty());
        assert_eq!(left_out(&lines, 1, 4, 0, NOTE_CHARS), ["4: short line"]);
        assert_eq!(left_out(&lines, 7, 9, 0, NOTE_CHARS), ["8: one", "9: two"]);
        assert_eq!(left_out(&lines, 5, 6, 0, NOTE_CHARS), ["[… line 6 NOT shown]"]);
        assert_eq!(left_out(&lines, 5, 6, 1, NOTE_CHARS), ["[… line 6 NOT shown, it names a problem]"]);
        assert_eq!(left_out(&lines, 4, 9, 2, 0), ["[… lines 5-9 NOT shown: 5 lines, 2 of them naming a problem]"]);
    }
}
