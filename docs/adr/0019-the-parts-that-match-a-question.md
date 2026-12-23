# 19. `--about` answers with parts of bounded size and a correct place

Status: accepted

## Context
`--about` split an original at blank lines and long sentences. A log, a table or JSON has neither, so the whole original
was one "paragraph" and came back in full: millions of tokens for a large log. On a stored web page the line numbers
were those of the text made from the page, while `--start` reads the stored HTML, so they led to another place. Finding
the line of every paragraph also took time that grew with the square of the length.

## Decision
- **Parts follow the shape of the original.** Paragraphs of a document; lines of a log, table or search result, with the
  indented lines that follow them; items of the main list of JSON, with the number `--item` takes. A long record is
  given as the values that match, each with its path. JSON values outside the list, and text before or after the JSON,
  are parts too. A line longer than a part is cut into pieces, each with the byte where it starts.
- **The answer has a fixed size.** The labels that say where a part stands count toward it. Nothing is exempt, also not
  the first part.
- **A place is given only when it is certain.** For a web page the letters of a passage are looked up in the letters of
  the stored HTML. If they are there once, that line is named. If they are there several times or not at all, the
  passage has no line number.
- **Only text that starts as HTML is read as a page.** A diff or a search result that contains tags is read by lines.
- **Large originals are narrowed first.** Above 1 MB, the parts that hold the question's words (or words that start the
  same) are ranked, with rare words counting more. If they are few, evenly spaced other parts join them. The ranking
  itself is the one documents use.
- **At most three lines of one kind come first.** Lines that differ only in numbers, or only in the CI job they come
  from, would otherwise fill the answer.
- **Exact names count more than their pieces.** A version, address, path, long number or code name in the question is
  looked for as a whole. A field of a record that the question names comes before look-alike values.
- **A question about a failure looks for failures.** If it asks what failed or went wrong, lines that the log view treats
  as decisive, and records with a failed status, rank higher. In a CI log the indented lines under such a line stay with
  it.

## Consequences
- In very large originals a part that shares no word with the question can be missed, although its meaning fits.
- Repeated passages of a web page have no line number; `--grep` finds them.
- `compress_documents` and the documents view use the same ranking as before, with unchanged output.
