# 21. What a view says about itself, and what counts as source code

Status: accepted

## Context
A review of stored views found four faults with one cause: the text around a view did not match the view.
- Every shortened output ended in the same hint, "Parts may be left out of this view", also when nothing was.
- A web page with many links, or a failing test run that prints source, was read as source code. Its outline showed a
  few unimportant lines, and the saving was false.
- A file read with line numbers looked like a two-column table, and its note listed every hidden line number.
- A log digest showed half of a stack trace, and notes hid single lines at the price of the line itself.
- In a digest of a whole CI or build log the line numbers counted the lines left after pithio's own clean-up, so
  `--start LINE` read other lines.
- `pithio audit` failed correct views that it had no check for, so a real failure was hard to see.

## Decision
- **The hint follows the level.** Level 1: "Nothing is left out". Otherwise it says that parts may be left out. A query is
  offered only from 20 rows and never over paragraphs.
- **Order of detection** (adds to [0004](0004-shape-detection-order.md)): after HTML come diffs, files with line numbers
  (`N<TAB>`, `N→`, `N: ` rising by one) and source code. Links, list items and URLs are never signs of code. Lines that only a program
  run prints (a pytest failure, a Python traceback, a Rust panic, `npm ERR!`) make an output a log, never code or config. A top-level
  key repeated five times or more is a log label, unless `---` separates that many YAML documents.
- **A gap is announced only when the note is shorter than what it hides.** Up to 60 characters are shown instead.
- **Stack traces in a log digest are shown whole.** Each different line counts once, so a repeated or recursive trace costs
  nothing more. When they do not fit, the innermost and outermost frames come first and the note says how many lines are missing.
- **A digest says how many long lines it cut.** When nine tenths of the text would be cut away, because it is a few huge
  lines and not a log, the output passes whole.
- **Line numbers are always those of the stored original.** A step that removes or adds lines before the view is made (CI
  prefixes, build noise, test-runner frames) passes on the number of every line it keeps. Lines pithio wrote carry none.
- **A large search result accounts for every line**: matches in files of any name are counted, lines that are no match are
  shown (up to ten), context lines are counted, and the heading says how many of the files are listed.
- **A view inside another names its original once**, with the size of the whole output.
- **The audit has three results: verified, wrong, not checked.** A view without a check, or whose text was not kept, is
  counted as not checked and never as passed or failed. Every numbered line must be that line of the original, and every
  gap must be announced. Commit headers, JSON after other lines and search results are now decoded and compared.

## Consequences
Large web pages and test runs save less than before, because the earlier saving left out what was asked for. `pithio audit`
no longer fails a view only because it has no check for it.
