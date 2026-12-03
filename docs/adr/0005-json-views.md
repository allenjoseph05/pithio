# 5. JSON views

Status: accepted

## Decision
- **Shaping** removes what an agent does not read and says so: empty values, avatar and icon links, API self-links and
  URL templates, opaque internal ids, duplicated rich-text copies. Person, status and label objects become their name.
  Every removal is counted in the note.
- Each distinct person reduced to a name is listed once below the table with its fields (at most 40 people, a sixth
  of the budget), so ids and flags of people stay visible.
- Value counts over all items accompany a capped list. All-unique integers are skipped only when the name says
  identifier (`id`, `objectID`); counts and timestamps keep their min and max.
- Over budget, nested lists and keyed collections (npm's `versions`) are cut before the main list shows fewer items,
  since deep nesting multiplies; records keep every field until the last step, which cuts long text to previews and
  wide records to their first fields, each cut naming what it left out.
- A record list inside a top-level array (`[meta, [records]]`) is found and summarised.
- JSON after a preamble, or cut off by its source, keeps every complete record; the preamble and trailer stay.
