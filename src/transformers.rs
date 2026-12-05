//! Table detection and conversion between tab-separated, CSV, GitHub Markdown,
//! and JSON forms.
//!
//! NOTE(AI): These transforms are pure and allocation-bounded by the caller's
//! text limit.  Detection is deliberately conservative: a false "table" menu
//! would paste mangled prose over the user's selection.

use std::io::{self, Read};
use std::path::Path;

use base64::Engine as _;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)] // NOTE(AI): consumed by the rich menu in a later task.
pub enum TableFormat {
    Csv,
    Tsv,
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

/// Drop blank lines at the edges while preserving any internal blank line.
/// Browsers and Excel often put a newline (or a whitespace-only line) around a
/// copied table.
fn trim_blank_edge_lines(text: &str) -> Vec<&str> {
    let mut lines: Vec<&str> = text.split('\n').collect();
    while lines.first().is_some_and(|line| line.trim().is_empty()) {
        lines.remove(0);
    }
    while lines.last().is_some_and(|line| line.trim().is_empty()) {
        lines.pop();
    }
    lines
}

fn detect_tsv(text: &str) -> Option<Table> {
    let normalized = normalize_newlines(text);
    let lines = trim_blank_edge_lines(&normalized);
    if lines.len() < 2 {
        return None;
    }
    // A blank line in the middle is prose/formatting, not a rectangular table.
    if lines.iter().any(|line| line.trim().is_empty()) {
        return None;
    }

    let joined = lines.join("\n");
    // Prefer the quote-aware parser so a quoted tab stays inside one cell.
    if let Some(records) = parse_records(&joined, '\t') {
        if let Some(table) = validate_records(&records, 2) {
            return Some(table);
        }
    }

    // Plain-text tables from browsers/Excel are tab-separated but may contain
    // literal quotes inside cells (`Say "hi"`), which the RFC-style parser
    // rejects.  Fall back to literal splitting when every row has the same
    // number of tabs; this keeps the "rectangular or nothing" prose guard.
    let expected_tabs = lines[0].matches('\t').count();
    if expected_tabs == 0
        || lines
            .iter()
            .any(|line| line.matches('\t').count() != expected_tabs)
    {
        return None;
    }
    let records: Vec<Vec<String>> = lines
        .iter()
        .map(|line| line.split('\t').map(|cell| cell.to_string()).collect())
        .collect();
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

/// TSV for spreadsheet paste.  Excel, Numbers and Google Sheets split cells on
/// tabs when the clipboard contains tab-separated text.  Embedded tabs and line
/// breaks cannot be escaped in TSV, so they are flattened to spaces.
pub fn to_tsv(table: &Table) -> Result<String, TransformError> {
    if table.headers.is_empty() {
        return Err(TransformError::Malformed("empty header row"));
    }
    let mut lines = Vec::with_capacity(table.rows.len() + 1);
    lines.push(tsv_record(&table.headers));
    for row in &table.rows {
        let padded: Vec<String> = (0..table.headers.len())
            .map(|index| row.get(index).cloned().unwrap_or_default())
            .collect();
        lines.push(tsv_record(&padded));
    }
    Ok(lines.join("\r\n"))
}

fn tsv_record(cells: &[String]) -> String {
    cells
        .iter()
        .map(|cell| tsv_cell(cell))
        .collect::<Vec<_>>()
        .join("\t")
}

fn tsv_cell(cell: &str) -> String {
    cell.replace(['\t', '\r', '\n'], " ")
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)] // NOTE(AI): consumed by the rich menu in a later task.
pub enum FileAction {
    RelativePath,
    Filename,
    Base64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PathActionError {
    NotUtf8,
    Missing,
}

impl std::fmt::Display for PathActionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotUtf8 => f.write_str("path is not valid UTF-8"),
            Self::Missing => f.write_str("path has no file name"),
        }
    }
}

impl std::error::Error for PathActionError {}

#[derive(Debug)]
pub enum EncodeError {
    Open(io::Error),
    Read(io::Error),
    TooLarge,
    Allocation,
}

impl std::fmt::Display for EncodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Open(error) => write!(f, "could not open file: {error}"),
            Self::Read(error) => write!(f, "could not read file: {error}"),
            Self::TooLarge => f.write_str("file is too large to encode"),
            Self::Allocation => f.write_str("not enough memory to encode file"),
        }
    }
}

impl std::error::Error for EncodeError {}

/// Relative path when the file is under the chosen base, otherwise absolute.
///
/// The daemon cannot discover the active terminal's CWD, so `$PWD` is used only
/// when it is a real, non-root directory inherited from the launching shell.
/// `$HOME` is the predictable fallback.
pub fn relative_path(
    path: &Path,
    pwd: Option<&Path>,
    home: &Path,
) -> Result<String, PathActionError> {
    let base = match pwd {
        Some(candidate)
            if candidate.is_absolute() && candidate != Path::new("/") && candidate.is_dir() =>
        {
            candidate
        }
        _ => home,
    };
    let relative = path.strip_prefix(base).unwrap_or(path);
    let relative = if relative.as_os_str().is_empty() {
        Path::new(".")
    } else {
        relative
    };
    relative
        .to_str()
        .map(str::to_string)
        .ok_or(PathActionError::NotUtf8)
}

pub fn filename(path: &Path) -> Result<String, PathActionError> {
    match path.file_name() {
        Some(name) => name
            .to_str()
            .map(str::to_string)
            .ok_or(PathActionError::NotUtf8),
        None => Err(PathActionError::Missing),
    }
}

/// Absolute Base64 of a file.  There is deliberately no size cap: the user
/// accepted the possibility of an allocation abort for extreme files.  Errors
/// are still reported instead of panicking where the allocator allows it.
pub fn encode_file_base64(path: &Path) -> Result<String, EncodeError> {
    let metadata = std::fs::metadata(path).map_err(EncodeError::Open)?;
    if metadata.is_dir() {
        return Err(EncodeError::Open(io::Error::new(
            io::ErrorKind::InvalidInput,
            "path is a directory",
        )));
    }
    let expected = usize::try_from(metadata.len()).map_err(|_| EncodeError::TooLarge)?;

    let mut file = std::fs::File::open(path).map_err(EncodeError::Open)?;
    let mut input = Vec::new();
    input
        .try_reserve_exact(expected)
        .map_err(|_| EncodeError::Allocation)?;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer).map_err(EncodeError::Read)?;
        if read == 0 {
            break;
        }
        input
            .try_reserve(read)
            .map_err(|_| EncodeError::Allocation)?;
        input.extend_from_slice(&buffer[..read]);
    }

    if input.is_empty() {
        return Ok(String::new());
    }

    let encoded_len = input
        .len()
        .checked_add(2)
        .and_then(|len| (len / 3).checked_mul(4))
        .ok_or(EncodeError::TooLarge)?;
    let mut output = Vec::new();
    output
        .try_reserve_exact(encoded_len)
        .map_err(|_| EncodeError::Allocation)?;
    output.resize(encoded_len, 0);
    let written = base64::engine::general_purpose::STANDARD
        .encode_slice(&input, &mut output)
        .map_err(|_| EncodeError::Allocation)?;
    output.truncate(written);
    String::from_utf8(output).map_err(|_| EncodeError::Allocation)
}

pub fn base64_warning_threshold() -> u64 {
    104_857_600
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
    fn detects_browser_html_table_copied_as_tsv() {
        // Chrome/Safari put a leading newline and literal quotes around some
        // cell text when an HTML table is selected and copied as plain text.
        let copied = "\nProduct\tPrice\tStock\n\"Wireless\" mouse\t$29\t12\nKeyboard\t$49\t7\n\n";
        let table = detect_table(copied).expect("browser TSV should be a table");
        assert_eq!(table.headers, ["Product", "Price", "Stock"]);
        assert_eq!(table.rows.len(), 2);
        assert_eq!(table.rows[0], ["\"Wireless\" mouse", "$29", "12"]);
        assert_eq!(table.rows[1], ["Keyboard", "$49", "7"]);
    }

    #[test]
    fn tsv_requires_a_rectangular_tab_count() {
        assert!(detect_table("a\tb\n1\t2\t3").is_none());
        assert!(detect_table("a b\n1 2").is_none());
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
    fn tsv_output_uses_tabs_and_crlf() {
        let table = table(&["a", "b"], &[&["1", "2"], &["3", ""]]);
        assert_eq!(to_tsv(&table).unwrap(), "a\tb\r\n1\t2\r\n3\t");
    }

    #[test]
    fn tsv_flattens_embedded_tabs_and_newlines() {
        let table = table(&["a", "b"], &[&["x\ty", "p\nq\rr"]]);
        assert_eq!(to_tsv(&table).unwrap(), "a\tb\r\nx y\tp q r");
    }

    #[test]
    fn tsv_header_only_is_one_record_without_newline() {
        let table = table(&["a", "b"], &[]);
        assert_eq!(to_tsv(&table).unwrap(), "a\tb");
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

    #[test]
    fn relative_path_prefers_valid_pwd() {
        let root = std::env::temp_dir().join(format!("pastlify-path-{}", std::process::id()));
        let pwd = root.join("project");
        let path = pwd.join("src/main.rs");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        assert_eq!(
            relative_path(&path, Some(&pwd), Path::new("/home/alice")).unwrap(),
            "src/main.rs"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn invalid_or_root_pwd_falls_back_to_home() {
        let root = std::env::temp_dir().join(format!("pastlify-home-{}", std::process::id()));
        let home = root.join("alice");
        let path = home.join("docs/a.txt");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        assert_eq!(relative_path(&path, None, &home).unwrap(), "docs/a.txt");
        assert_eq!(
            relative_path(&path, Some(Path::new("/")), &home).unwrap(),
            "docs/a.txt"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn path_outside_base_is_absolute() {
        let path = Path::new("/opt/other/a.txt");
        assert_eq!(
            relative_path(path, Some(Path::new("/work")), Path::new("/home/alice")).unwrap(),
            "/opt/other/a.txt"
        );
    }

    #[test]
    fn filename_handles_unicode_and_no_extension() {
        assert_eq!(filename(Path::new("/tmp/фото")).unwrap(), "фото");
        assert_eq!(filename(Path::new("/tmp/README")).unwrap(), "README");
    }

    #[test]
    fn filename_rejects_non_utf8() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;
        let raw = OsString::from_vec(b"/tmp/na\xFFme".to_vec());
        assert!(matches!(
            filename(Path::new(&raw)),
            Err(PathActionError::NotUtf8)
        ));
    }

    #[test]
    fn base64_round_trips_small_file() {
        let path = std::env::temp_dir().join(format!("pastlify-b64-{}", std::process::id()));
        std::fs::write(&path, b"hello").unwrap();
        assert_eq!(encode_file_base64(&path).unwrap(), "aGVsbG8=");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn base64_of_empty_file_is_empty() {
        let path = std::env::temp_dir().join(format!("pastlify-b64-empty-{}", std::process::id()));
        std::fs::write(&path, b"").unwrap();
        assert_eq!(encode_file_base64(&path).unwrap(), "");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn base64_missing_file_is_typed_error() {
        let path = std::env::temp_dir().join("pastlify-definitely-missing-file");
        let _ = std::fs::remove_file(&path);
        assert!(matches!(encode_file_base64(&path), Err(EncodeError::Open(_))));
    }

    #[test]
    fn base64_directory_is_typed_error() {
        let path = std::env::temp_dir().join(format!("pastlify-b64-dir-{}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        assert!(matches!(encode_file_base64(&path), Err(EncodeError::Open(_))));
        let _ = std::fs::remove_dir_all(path);
    }

    #[test]
    fn warning_threshold_is_100_mib() {
        assert_eq!(base64_warning_threshold(), 104_857_600);
    }
}
