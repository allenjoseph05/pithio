//! Python's `csv` module (excel dialect with a chosen delimiter), as `_csv.c` implements it: the reader's state
//! machine over the lines of `io.StringIO(text)` (split after each "\n"), and the QUOTE_MINIMAL writer with
//! `lineterminator="\n"`. Errors Python raises (a "\r" followed by data in an unquoted field, a field over 131,072
//! characters) are returned as Err.

const FIELD_LIMIT: usize = 131_072;

#[derive(PartialEq, Clone, Copy)]
enum St {
    StartRecord,
    StartField,
    InField,
    InQuotedField,
    QuoteInQuotedField,
    EatCrnl,
}

struct Reader {
    delim: char,
    state: St,
    field: String,
    field_len: usize,
    fields: Vec<String>,
}

const QUOTE: char = '"';

impl Reader {
    fn save(&mut self) {
        self.fields.push(std::mem::take(&mut self.field));
        self.field_len = 0;
    }
    fn add(&mut self, c: char) -> Result<(), String> {
        if self.field_len >= FIELD_LIMIT {
            return Err(format!("field larger than field limit ({FIELD_LIMIT})"));
        }
        self.field.push(c);
        self.field_len += 1;
        Ok(())
    }
    fn process(&mut self, c: Option<char>) -> Result<(), String> {
        let is_crnl = |c: Option<char>| matches!(c, Some('\n') | Some('\r'));
        if self.state == St::StartRecord {
            if c.is_none() {
                return Ok(());
            }
            if is_crnl(c) {
                self.state = St::EatCrnl;
                return Ok(());
            }
            self.state = St::StartField;
        }
        match self.state {
            St::StartField => {
                if is_crnl(c) || c.is_none() {
                    self.save();
                    self.state = if c.is_none() { St::StartRecord } else { St::EatCrnl };
                } else if c == Some(QUOTE) {
                    self.state = St::InQuotedField;
                } else if c == Some(self.delim) {
                    self.save();
                } else {
                    if let Some(ch) = c {
                        self.add(ch)?;
                    }
                    self.state = St::InField;
                }
            }
            St::InField => {
                if is_crnl(c) || c.is_none() {
                    self.save();
                    self.state = if c.is_none() { St::StartRecord } else { St::EatCrnl };
                } else if c == Some(self.delim) {
                    self.save();
                    self.state = St::StartField;
                } else {
                    if let Some(ch) = c {
                        self.add(ch)?;
                    }
                }
            }
            St::InQuotedField => {
                if c.is_none() {
                } else if c == Some(QUOTE) {
                    self.state = St::QuoteInQuotedField;
                } else {
                    if let Some(ch) = c {
                        self.add(ch)?;
                    }
                }
            }
            St::QuoteInQuotedField => {
                if c == Some(QUOTE) {
                    self.add(QUOTE)?;
                    self.state = St::InQuotedField;
                } else if c == Some(self.delim) {
                    self.save();
                    self.state = St::StartField;
                } else if is_crnl(c) || c.is_none() {
                    self.save();
                    self.state = if c.is_none() { St::StartRecord } else { St::EatCrnl };
                } else {
                    if let Some(ch) = c {
                        self.add(ch)?;
                    }
                    self.state = St::InField;
                }
            }
            St::EatCrnl => {
                if is_crnl(c) {
                } else if c.is_none() {
                    self.state = St::StartRecord;
                } else {
                    return Err("new-line character seen in unquoted field".into());
                }
            }
            St::StartRecord => unreachable!(),
        }
        Ok(())
    }
}

/// `list(csv.reader(io.StringIO(text), delimiter=delim))`.
pub fn read(text: &str, delim: char) -> Result<Vec<Vec<String>>, String> {
    let mut lines: Vec<&str> = text.split_inclusive('\n').collect();
    if text.is_empty() {
        lines.clear();
    }
    let mut r = Reader { delim, state: St::StartRecord, field: String::new(), field_len: 0, fields: Vec::new() };
    let mut rows = Vec::new();
    let mut li = 0;
    loop {
        r.fields = Vec::new();
        r.field.clear();
        r.field_len = 0;
        loop {
            if li >= lines.len() {
                if r.field_len != 0 || r.state == St::InQuotedField {
                    r.save();
                    rows.push(std::mem::take(&mut r.fields));
                }
                return Ok(rows);
            }
            for c in lines[li].chars() {
                r.process(Some(c))?;
            }
            r.process(None)?;
            li += 1;
            if r.state == St::StartRecord {
                break;
            }
        }
        rows.push(std::mem::take(&mut r.fields));
    }
}

/// One `csv.writer(..., delimiter=delim, lineterminator="\n").writerow(row)` (QUOTE_MINIMAL), without the "\n".
pub fn write_row(row: &[String], delim: char) -> String {
    let mut parts = Vec::with_capacity(row.len());
    for f in row {
        let needs = f.chars().any(|c| c == delim || c == QUOTE || c == '\n' || c == '\r');
        if needs {
            parts.push(format!("\"{}\"", f.replace('"', "\"\"")));
        } else {
            parts.push(f.clone());
        }
    }
    let line = parts.join(&delim.to_string());
    if line.is_empty() && !row.is_empty() {
        return "\"\"".into();
    }
    line
}

/// One line split at `delim` outside double quotes, each field exactly as written (quotes included), so that
/// `fields.join(delim)` is the line. None when a quote is left open (a field continues on the next line).
pub fn raw_fields(line: &str, delim: char) -> Option<Vec<&str>> {
    let mut out = Vec::new();
    let (mut start, mut quoted) = (0, false);
    for (i, ch) in line.char_indices() {
        if ch == QUOTE {
            quoted = !quoted;
        } else if ch == delim && !quoted {
            out.push(&line[start..i]);
            start = i + ch.len_utf8();
        }
    }
    if quoted {
        return None;
    }
    out.push(&line[start..]);
    Some(out)
}

/// The most common number of `delim` separators over the lines (blank lines skipped), with how many lines have it.
pub fn usual_count(lines: &[&str], delim: char) -> (usize, usize) {
    let mut freq: std::collections::BTreeMap<usize, usize> = std::collections::BTreeMap::new();
    for l in lines.iter().filter(|l| !l.trim().is_empty()) {
        *freq.entry(crate::detect::sep_count(l, delim)).or_insert(0) += 1;
    }
    freq.into_iter().max_by_key(|&(c, n)| (n, c)).unwrap_or((0, 0))
}
