# 20. Path lists with other lines in them, and what pytest prints before its results

Status: accepted

## Context
A list of files was grouped by folder only when every line was a path. One heading, one "Permission denied" or one exit
code line was enough to leave the full path on every line. `rg --files` and `grep -rl` print names only, but counted as
file reads and passed whole.

A pytest run was shortened only when it listed passing tests. In short runs most of the text is something else: rule
lines and padding as wide as the terminal, and start-up lines that list plugins and their default settings.

## Decision
- **Path lists: up to a fifth of the lines may be something else.** They stay where they are, unchanged. The view is decoded
  and compared with the original before it is used; if one byte differs, the list passes whole. It must save 10 %.
- **A search that prints only file names is not a file read**, unless a later part of the pipe may open the files
  (`xargs`, `Get-Content`, a loop, anything not known to only sort, count or filter).
- **pytest: the lines on plugins, their settings and the cache are left out**, only between "test session starts" and
  the first blank or "collected" line. Platform, versions, root folder, configuration file and random seed stay,
  because they can explain a failure. Lines shorter than the sentence that announces them stay too. Warnings stay, also those a plugin prints on every run.
- **Rule lines and the padding before the percentage are cut in every pytest run.** The note says so. A run without
  passing tests must save 10 %.
- **The audit accepts exactly these two cuts** and no other change of a result line.

## Consequences
The first look at a repository costs less, whichever tool lists it. Plugin versions need `pithio more`.
