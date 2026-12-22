# 14. What counts as a repeat

Status: accepted (narrows the folding rule of [0006](0006-logs-and-ci.md))

## Context
Level 2 promises that every kind of line is shown and only repeats are counted. A kind used to be a line with its
numbers, ids and addresses masked, whatever the line was. Printed tables, metrics, prices, hashes and file lists also
look alike once their numbers are masked, so their rows were hidden as "other numbers" although the numbers were the
answer. Errors that differed only in a number were hidden the same way. The audit masked digits too, so it could not
notice.

## Decision
- Only an event can repeat: a line with a clock time or a log level followed by a message in words, a passing test, a
  progress line, or a line of a CI log. Any other line is data or text and is shown, except that a run of identical
  lines directly after each other is still counted.
- Two events are repeats when they say the same thing apart from times, durations, counters, ids and addresses. A
  different decimal, version or status, exit or error code is a different event.
- A line naming a problem repeats only when nothing but its time or process id differs.
- A line with two numbers side by side is a table row, not a message, and is never folded by its numbers.
- `formats/repeats.rs` holds the rule. The fold uses it to choose, and `pithio audit` applies it to the stored view and
  the original, so a view stored by an older version that hid rows of data now fails its audit.
- The audit verifies three more level 2 views from the original instead of failing them: progress redraws, diffs (every
  change at its line number, and the exact count of context lines dropped), and it accepts a cut line or a listed
  search match only when it points to that exact line of the original.

## Consequences
Tables, lists and unlabelled output that used to fold are now shown whole when they fit and as a declared focused view
(level 3) when they do not. Savings on such output are lower; no value is hidden behind a claim that it was a repeat.
