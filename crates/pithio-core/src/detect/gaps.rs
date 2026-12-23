//! What a view with line numbers writes where it leaves lines out.

use crate::formats::text;
use std::sync::Arc;

/// A note costs about as much as this many characters of text: a shorter gap is shown instead of announced.
pub const NOTE_CHARS: usize = 60;

/// The number of each line of a text in the original. Pre-steps remove lines and write some of their own, so a line's
/// place in the text they give is not its number.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Numbers(Option<Arc<[usize]>>);

impl Numbers {
    /// The numbers after one more step: `from` holds, for each line that step gives, the 1-based line it was made
    /// from, or 0 for a line the step wrote itself.
    pub fn after(&self, from: &[usize]) -> Numbers {
        let numbers = from.iter().map(|n| n.checked_sub(1).and_then(|at| self.of(at)).unwrap_or(0));
        Numbers(Some(numbers.collect()))
    }

    /// The number in the original of the line at index `at`; None when a pre-step wrote it.
    pub fn of(&self, at: usize) -> Option<usize> {
        match &self.0 {
            None => Some(at + 1),
            Some(numbers) => numbers.get(at).copied().filter(|n| *n > 0),
        }
    }

    /// One line of a view, with its number.
    pub fn line(&self, at: usize, text: &str) -> String {
        self.of(at).map_or_else(|| text.to_string(), |n| format!("{n}: {text}"))
    }

    /// What stands for `lines[from..to]`, `problems` of which name a problem: nothing when they are blank, the lines
    /// themselves when they are at most `shown` characters, otherwise a note with the numbers of all the lines of the
    /// original between those shown before and after.
    pub fn left_out(&self, lines: &[&str], from: usize, to: usize, problems: usize, shown: usize) -> Vec<String> {
        let hidden: Vec<usize> = (from..to).filter(|&i| !lines[i].trim().is_empty()).collect();
        let chars: usize = hidden.iter().map(|&i| text::len(lines[i])).sum();
        if chars <= shown || !hidden.iter().any(|&i| self.of(i).is_some()) {
            return hidden.iter().map(|&i| self.line(i, lines[i])).collect();
        }
        let first = (0..from).rev().find_map(|i| self.of(i)).map_or(1, |n| n + 1);
        let after = (to..lines.len()).find_map(|i| self.of(i)).map(|n| n - 1);
        let last = after.or_else(|| (from..to).rev().find_map(|i| self.of(i))).unwrap_or(first);
        let note = match (last + 1 - first, problems) {
            (1, 0) => format!("[… line {last} NOT shown]"),
            (1, _) => format!("[… line {last} NOT shown, it names a problem]"),
            (n, 0) => format!("[… lines {first}-{last} NOT shown: {n} lines]"),
            (n, p) => format!("[… lines {first}-{last} NOT shown: {n} lines, {p} of them naming a problem]"),
        };
        vec![note]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_gap_is_announced_only_when_the_note_is_shorter_than_what_it_hides() {
        let long = "x".repeat(70);
        let lines = ["a", "", "  ", "short line", "b", &long, "c", "one", "two", "d"];
        assert!(Numbers::default().left_out(&lines, 1, 3, 0, NOTE_CHARS).is_empty());
        assert_eq!(Numbers::default().left_out(&lines, 1, 4, 0, NOTE_CHARS), ["4: short line"]);
        assert_eq!(Numbers::default().left_out(&lines, 7, 9, 0, NOTE_CHARS), ["8: one", "9: two"]);
        assert_eq!(Numbers::default().left_out(&lines, 5, 6, 0, NOTE_CHARS), ["[… line 6 NOT shown]"]);
        assert_eq!(
            Numbers::default().left_out(&lines, 5, 6, 1, NOTE_CHARS),
            ["[… line 6 NOT shown, it names a problem]"]
        );
        assert_eq!(
            Numbers::default().left_out(&lines, 4, 9, 2, 0),
            ["[… lines 5-9 NOT shown: 5 lines, 2 of them naming a problem]"]
        );
    }
    #[test]
    fn a_view_of_a_rewritten_text_keeps_the_numbers_of_the_original() {
        let numbers = Numbers::default().after(&[0, 3, 4, 0, 9, 10, 20]).after(&[1, 2, 3, 4, 5, 7]);
        assert_eq!(
            (0..7).map(|i| numbers.of(i)).collect::<Vec<_>>(),
            [None, Some(3), Some(4), None, Some(9), Some(20), None]
        );
        let long = "a line that is longer than the note about it would be, so it is left out";
        let lines = ["== job ==", "three", long, "[folded]", long, "twenty"];
        assert_eq!(numbers.line(0, lines[0]), "== job ==");
        assert_eq!(numbers.line(5, lines[5]), "20: twenty");
        assert_eq!(numbers.left_out(&lines, 2, 5, 0, NOTE_CHARS), ["[… lines 4-19 NOT shown: 16 lines]"]);
        assert_eq!(numbers.left_out(&lines, 0, 1, 0, 0), ["== job =="]);
        assert_eq!(
            numbers.left_out(&lines, 4, 6, 1, NOTE_CHARS),
            ["[… lines 5-20 NOT shown: 16 lines, 1 of them naming a problem]"]
        );
    }
}
