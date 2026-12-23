# 6. Logs and CI logs

Status: accepted

## Decision
- Level 2 folds repetition: runs of identical lines are counted; otherwise the first of every repeated event is shown
  with an exact count. [0014](0014-what-counts-as-a-repeat.md) says what counts as a repeat.
- Addresses in folded lines are named (counts for the 20 most frequent, up to 100): an agent reading for who
  connected must see them.
- Level 3 shows lines exactly, with line numbers and in order; every gap says how many lines it holds and how many
  name a problem ([0021](0021-what-a-view-says-about-itself.md): when a gap is worth a note, and stack traces). Problem lines (errors, failures, warnings, stack frames, `file:line`, non-zero exits) come first.
- Field-structured lines (access logs, `ls -l`) are data, never folded like a log.
- GitHub Actions logs: one header per step (first and last time kept) instead of a prefix per line; quiet `##[group]`
  sections fold; the body is then a log whatever it quotes. Colour codes are removed before shapes are read.
- Progress redraws (carriage returns) are shown as a terminal finally displays them; Maven's routine `[INFO]` and
  "Downloading" lines and test-runner frames in stack traces are removed first. The original is always stored.
