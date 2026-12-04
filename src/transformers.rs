//! Table detection and conversion between tab-separated, CSV, GitHub Markdown,
//! and JSON forms.
//!
//! NOTE(AI): These transforms are pure and allocation-bounded by the caller's
//! text limit.  Detection is deliberately conservative: a false "table" menu
//! would paste mangled prose over the user's selection.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)] // NOTE(AI): consumed by the rich menu in a later task.
pub enum TableFormat {
    Csv,
    Markdown,
    Json,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Table {
    pub headers: Vec<String>,
    pub rows: Vec<Vec<String>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TransformError {
    #[allow(dead_code)] // NOTE(AI): menu wiring reports this in a later task.
    NotATable,
    Malformed(&'static str),
    Serialization(String),
    #[allow(dead_code)] // NOTE(AI): file-encoding paths report this in a later task.
    Encoding(String),
}

impl std::fmt::Display for TransformError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotATable => f.write_str("not a table"),
            Self::Malformed(reason) => write!(f, "malformed table: {reason}"),
            Self::Serialization(reason) => write!(f, "serialization failed: {reason}"),
            Self::Encoding(reason) => write!(f, "encoding failed: {reason}"),
        }
    }
}

impl std::error::Error for TransformError {}

/// Detect a supported table shape and return its header row plus body rows.
///
/// Order matters: a Markdown table may contain commas, so tab and Markdown are
/// tried before CSV.  All detection is conservative; `None` means "do not show
/// table actions for this text".
pub fn detect_table(text: &str) -> Option<Table> {
    detect_tsv(text)
        .or_else(|| detect_markdown(text))
        .or_else(|| detect_csv(text))
}

fn normalize_newlines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// Drop trailing empty lines without touching spaces inside the last field.
fn trim_trailing_newlines(text: &str) -> String {
    let mut owned = normalize_newlines(text);
    while owned.ends_with('\n') {
        owned.pop();
    }
    owned
}

fn detect_tsv(text: &str) -> Option<Table> {
    let normalized = trim_trailing_newlines(text);
    if !normalized.contains('\t') {
        return None;
    }
    let records = parse_records(&normalized, '\t')?;
    validate_records(&records, 2)
}

fn detect_markdown(text: &str) -> Option<Table> {
    let normalized = normalize_newlines(text);
    let mut lines: Vec<&str> = normalized.split('\n').collect();
    while lines
        .last()
        .map(|line| line.trim().is_empty())
        .unwrap_or(false)
    {
        lines.pop();
    }
    if lines.len() < 2 {
        return None;
    }

    let headers = split_markdown_row(lines[0])?;
    let separator = split_markdown_row(lines[1])?;
    if headers.len() < 2 || separator.len() != headers.len() {
        return None;
    }
    if !separator.iter().all(|cell| is_markdown_separator(cell)) {
        return None;
    }

    let mut rows = Vec::new();
    for line in &lines[2..] {
        if line.trim().is_empty() {
            return None;
        }
        let cells = split_markdown_row(line)?;
        if cells.len() != headers.len() {
            return None;
        }
        rows.push(cells);
    }
    Some(Table { headers, rows })
}

fn detect_csv(text: &str) -> Option<Table> {
    let normalized = trim_trailing_newlines(text);
    if !normalized.contains(',') {
        return None;
    }
    let records = parse_records(&normalized, ',')?;
    // Requiring three logical records is what keeps two-line prose with a comma
    // from being offered as a table.
    if records.len() < 3 {
        return None;
    }
    let table = validate_records(&records, 2)?;

    // Prose guard: a normal CSV value rarely ends in sentence punctuation, but
    // every line of a paragraph does.  Two such rows are enough to opt out.
    let sentence_rows = records
        .iter()
        .filter(|row| {
            row.iter().any(|field| {
                let trimmed = field.trim_end();
                trimmed.ends_with('.')
                    || trimmed.ends_with('!')
                    || trimmed.ends_with('?')
                    || trimmed.ends_with('…')
            })
        })
        .count();
    if sentence_rows >= 2 {
        return None;
    }
    Some(table)
}

fn validate_records(records: &[Vec<String>], min_rows: usize) -> Option<Table> {
    if records.len() < min_rows {
        return None;
    }
    let width = records.first()?.len();
    if width < 2 {
        return None;
    }
    if records.iter().any(|row| row.len() != width) {
        return None;
    }
    if records
        .iter()
        .any(|row| row.iter().all(|field| field.trim().is_empty()))
    {
        return None;
    }
    Some(Table {
        headers: records[0].clone(),
        rows: records[1..].to_vec(),
    })
}

/// RFC 4180-style record parser shared by TSV and CSV detection.
///
/// Quotes may only open a field at its start.  A quote inside an unquoted field,
/// an unterminated quoted field, or any character between a closing quote and
/// the next delimiter/newline rejects the whole parse.
fn parse_records(input: &str, delimiter: char) -> Option<Vec<Vec<String>>> {
    let chars: Vec<char> = input.chars().collect();
    let mut records: Vec<Vec<String>> = Vec::new();
    let mut record: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut field_started = false;
    let mut after_quote = false;
    let mut index = 0;

    while index < chars.len() {
        let current = chars[index];

        if in_quotes {
            if current == '"' {
                if chars.get(index + 1) == Some(&'"') {
                    field.push('"');
                    index += 2;
                    continue;
                }
                in_quotes = false;
                after_quote = true;
                index += 1;
                continue;
            }
            field.push(current);
            index += 1;
            continue;
        }

        if current == '"' {
            if field_started || after_quote {
                return None;
            }
            in_quotes = true;
            field_started = true;
            index += 1;
            continue;
        }

        if current == delimiter {
            record.push(std::mem::take(&mut field));
            field_started = false;
            after_quote = false;
            index += 1;
            continue;
        }

        if current == '\n' {
            record.push(std::mem::take(&mut field));
            records.push(std::mem::take(&mut record));
            field_started = false;
            after_quote = false;
            index += 1;
            continue;
        }

        if after_quote {
            return None;
        }
        field.push(current);
        field_started = true;
        index += 1;
    }

    if in_quotes {
        return None;
    }
    if field_started || !field.is_empty() || !record.is_empty() {
        record.push(field);
        records.push(record);
    }
    Some(records)
}

fn split_markdown_row(line: &str) -> Option<Vec<String>> {
    let trimmed = line.trim();
    if !trimmed.contains('|') {
        return None;
    }

    let mut chars = trimmed.chars().peekable();
    if chars.peek() == Some(&'|') {
        chars.next();
    }

    let mut cells = Vec::new();
    let mut cell = String::new();
    let mut last_was_pipe = false;
    while let Some(current) = chars.next() {
        match current {
            '\\' => {
                match chars.next() {
                    Some('|') => cell.push('|'),
                    Some('\\') => cell.push('\\'),
                    Some(other) => {
                        cell.push('\\');
                        cell.push(other);
                    }
                    None => return None,
                }
                last_was_pipe = false;
            }
            '|' => {
                cells.push(cell.trim().to_string());
                cell.clear();
                last_was_pipe = true;
            }
            _ => {
                cell.push(current);
                last_was_pipe = false;
            }
        }
    }
    if !last_was_pipe {
        cells.push(cell.trim().to_string());
    }
    Some(cells)
}

fn is_markdown_separator(cell: &str) -> bool {
    let mut trimmed = cell.trim();
    if let Some(rest) = trimmed.strip_prefix(':') {
        trimmed = rest;
    }
    if let Some(rest) = trimmed.strip_suffix(':') {
        trimmed = rest;
    }
    trimmed.len() >= 3 && trimmed.chars().all(|c| c == '-')
}

/// RFC 4180 output: CRLF between records, quote fields containing separators,
/// quotes, line breaks, or leading/trailing whitespace.
pub fn to_csv(table: &Table) -> Result<String, TransformError> {
    if table.headers.is_empty() {
        return Err(TransformError::Malformed("empty header row"));
    }
    let mut lines = Vec::with_capacity(table.rows.len() + 1);
    lines.push(csv_record(&table.headers));
    for row in &table.rows {
        let padded: Vec<String> = (0..table.headers.len())
            .map(|index| row.get(index).cloned().unwrap_or_default())
            .collect();
        lines.push(csv_record(&padded));
    }
    Ok(lines.join("\r\n"))
}

fn csv_record(cells: &[String]) -> String {
    cells
        .iter()
        .map(|cell| csv_field(cell))
        .collect::<Vec<_>>()
        .join(",")
}

fn csv_field(field: &str) -> String {
    let needs_quotes = field.contains(',')
        || field.contains('"')
        || field.contains('\r')
        || field.contains('\n')
        || field.starts_with(char::is_whitespace)
        || field.ends_with(char::is_whitespace);
    if needs_quotes {
        format!("\"{}\"", field.replace('"', "\"\""))
    } else {
        field.to_string()
    }
}

/// GitHub-flavored Markdown.  GFM cells are single-line, so embedded line
/// breaks are flattened to one space; backslashes and pipes are escaped.
pub fn to_markdown(table: &Table) -> Result<String, TransformError> {
    if table.headers.is_empty() {
        return Err(TransformError::Malformed("empty header row"));
    }
    let mut lines = Vec::with_capacity(table.rows.len() + 2);
    lines.push(markdown_record(&table.headers));
    let separators: Vec<String> = table.headers.iter().map(|_| "---".to_string()).collect();
    lines.push(markdown_record(&separators));
    for row in &table.rows {
        let padded: Vec<String> = (0..table.headers.len())
            .map(|index| row.get(index).cloned().unwrap_or_default())
            .collect();
        lines.push(markdown_record(&padded));
    }
    Ok(lines.join("\n"))
}

fn markdown_record(cells: &[String]) -> String {
    let rendered: Vec<String> = cells.iter().map(|cell| markdown_cell(cell)).collect();
    format!("| {} |", rendered.join(" | "))
}

fn markdown_cell(cell: &str) -> String {
    let flattened = cell.replace("\r\n", " ").replace(['\r', '\n'], " ");
    let mut out = String::with_capacity(flattened.len());
    for current in flattened.chars() {
        match current {
            '\\' => out.push_str("\\\\"),
            '|' => out.push_str("\\|"),
            _ => out.push(current),
        }
    }
    out
}

/// Pretty-printed JSON array of objects.  Every value is a string so numeric
/// strings such as ZIP codes or leading zeros survive unchanged.
pub fn to_json(table: &Table) -> Result<String, TransformError> {
    let keys = json_keys(&table.headers);
    let mut objects = Vec::with_capacity(table.rows.len());
    for row in &table.rows {
        let mut object = serde_json::Map::new();
        for (index, key) in keys.iter().enumerate() {
            let value = row.get(index).cloned().unwrap_or_default();
            object.insert(key.clone(), serde_json::Value::String(value));
        }
        objects.push(serde_json::Value::Object(object));
    }
    serde_json::to_string_pretty(&objects)
        .map_err(|error| TransformError::Serialization(error.to_string()))
}

fn json_keys(headers: &[String]) -> Vec<String> {
    let mut used: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut keys = Vec::with_capacity(headers.len());
    for (index, header) in headers.iter().enumerate() {
        let base = if header.trim().is_empty() {
            format!("column_{}", index + 1)
        } else {
            header.clone()
        };
        let mut candidate = base.clone();
        let mut suffix = 2;
        while used.contains(&candidate) {
            candidate = format!("{base}_{suffix}");
            suffix += 1;
        }
        used.insert(candidate.clone());
        keys.push(candidate);
    }
    keys
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(headers: &[&str], rows: &[&[&str]]) -> Table {
        Table {
            headers: headers.iter().map(|h| h.to_string()).collect(),
            rows: rows
                .iter()
                .map(|row| row.iter().map(|cell| cell.to_string()).collect())
                .collect(),
        }
    }

    #[test]
    fn detects_tsv_with_empty_cells() {
        let table = detect_table("name\tnote\nalice\t\nbob\tx").unwrap();
        assert_eq!(table.headers, ["name", "note"]);
        assert_eq!(table.rows, vec![vec!["alice", ""], vec!["bob", "x"]]);
    }

    #[test]
    fn tsv_with_quoted_tab_is_one_cell() {
        let table = detect_table("a\tb\n\"x\ty\"\tz").unwrap();
        assert_eq!(table.rows[0], ["x\ty", "z"]);
    }

    #[test]
    fn csv_parses_quotes_and_newlines() {
        let table = detect_table("a,b\n\"x,y\",\"line1\nline2\"\n\"q\"\"q\",z").unwrap();
        assert_eq!(table.rows[0], ["x,y", "line1\nline2"]);
        assert_eq!(table.rows[1], ["q\"q", "z"]);
    }

    #[test]
    fn markdown_requires_separator_and_keeps_escaped_pipes() {
        let table = detect_table("| a | b |\n| --- | --- |\n| x\\|y | z |").unwrap();
        assert_eq!(table.headers, ["a", "b"]);
        assert_eq!(table.rows[0], ["x|y", "z"]);
    }

    #[test]
    fn markdown_alignment_separator_is_accepted() {
        let table = detect_table("|a|b|\n|:---|---:|\n|1|2|").unwrap();
        assert_eq!(table.headers, ["a", "b"]);
    }

    #[test]
    fn prose_with_commas_is_not_a_table() {
        assert!(detect_table("Hello, world.\nGoodbye, moon.\nSee you, soon.").is_none());
    }

    #[test]
    fn ragged_rows_are_rejected() {
        assert!(detect_table("a\tb\n1\t2\t3").is_none());
        assert!(detect_table("a,b\n1,2\n3,4,5").is_none());
    }

    #[test]
    fn unbalanced_quotes_are_rejected() {
        assert!(detect_table("a,b\n\"x,y\n1,2").is_none());
        assert!(detect_table("a,tb\n\"x\ty").is_none());
    }

    #[test]
    fn one_column_and_one_line_are_rejected() {
        assert!(detect_table("only one column, with commas").is_none());
        assert!(detect_table("a,b,c").is_none());
    }

    #[test]
    fn csv_output_uses_crlf_and_rfc4180_quoting() {
        let table = table(&["a", "b"], &[&["x,y", "z"]]);
        assert_eq!(to_csv(&table).unwrap(), "a,b\r\n\"x,y\",z");
    }

    #[test]
    fn csv_quotes_whitespace_and_quotes() {
        let table = table(&[" a ", "q"], &[&["b\"c", ""]]);
        assert_eq!(to_csv(&table).unwrap(), "\" a \",q\r\n\"b\"\"c\",");
    }

    #[test]
    fn markdown_flattens_multiline_cells() {
        let table = table(&["a", "b"], &[&["x\ny", "p|q"]]);
        let out = to_markdown(&table).unwrap();
        assert!(out.contains("x y"));
        assert!(!out.contains("x\ny"));
        assert!(out.contains("p\\|q"));
    }

    #[test]
    fn json_normalizes_duplicate_and_empty_headers() {
        let table = table(&["", "a", "a"], &[&["1", "2", "3"]]);
        let value: serde_json::Value = serde_json::from_str(&to_json(&table).unwrap()).unwrap();
        assert_eq!(value[0]["column_1"], "1");
        assert_eq!(value[0]["a"], "2");
        assert_eq!(value[0]["a_2"], "3");
    }

    #[test]
    fn json_values_are_strings_and_missing_fields_are_empty() {
        let table = table(&["n"], &[&[]]);
        let value: serde_json::Value = serde_json::from_str(&to_json(&table).unwrap()).unwrap();
        assert_eq!(value[0]["n"], "");
    }

    #[test]
    fn header_only_markdown_is_a_table() {
        let table = detect_table("| a | b |\n| --- | --- |").unwrap();
        assert!(table.rows.is_empty());
        assert_eq!(to_json(&table).unwrap().trim(), "[]");
        assert_eq!(to_csv(&table).unwrap(), "a,b");
        assert_eq!(to_markdown(&table).unwrap(), "| a | b |\n| --- | --- |");
    }
}
