# 4. Shape detection order

Status: accepted

## Decision
An output is classified in this order, each rule before the ones it can resemble:
1. JSON, then JSON Lines (every non-blank line one object, at least 5).
2. GitHub Actions logs (`job<TAB>step<TAB>timestamp` prefixes, or a timestamp on most lines).
3. Search results (`path:line:` on most lines).
4. HTML documents (a doctype or root element).
5. Diffs, files read with line numbers, then source code by its own signals
   ([0021](0021-what-a-view-says-about-itself.md) says what is not code), then config and build files by their syntax (YAML, TOML, INI, XML, Makefiles):
   source code can look like YAML (`Field: value,`), config can look like logs (repeated starts).
6. CSV records whose quoted fields span lines: decided by records, not lines, before the line-based rules (a
   continuation line can open with a date).
7. Logs whose lines open with a date, time or level and then free text, even when they contain commas.
8. Tables (one usual separator count per line); a table with HTML inside its fields is still a table.
9. Logs, code or prose by line statistics.
A comma inside a time (`17:41:44,747`) separates milliseconds, not columns.
