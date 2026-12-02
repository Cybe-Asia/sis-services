//! RFC 4180 CSV: comma-separated, `"` quotes fields, `""` is a quote inside one, CRLF or LF ends a record.
//! A leading UTF-8 BOM is dropped (spreadsheet exports add it). Blank lines are skipped.

/// The records with their 1-based line in the file, or `Err(line)` where a quoted field never closes.
pub fn parse(text: &str) -> Result<Vec<(usize, Vec<String>)>, usize> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let (mut records, mut record, mut field) = (Vec::new(), Vec::new(), String::new());
    let (mut line, mut start, mut quoted, mut chars) = (1, 1, false, text.chars().peekable());
    while let Some(c) = chars.next() {
        match (quoted, c) {
            (true, '"') if chars.peek() == Some(&'"') => {
                chars.next();
                field.push('"');
            }
            (true, '"') => quoted = false,
            (true, c) => {
                if c == '\n' {
                    line += 1;
                }
                field.push(c);
            }
            (false, '"') if field.is_empty() => quoted = true,
            (false, ',') => record.push(std::mem::take(&mut field)),
            (false, '\r') if chars.peek() == Some(&'\n') => {}
            (false, '\n') => {
                record.push(std::mem::take(&mut field));
                push(&mut records, start, std::mem::take(&mut record));
                line += 1;
                start = line;
            }
            (false, c) => field.push(c),
        }
    }
    if quoted {
        return Err(start);
    }
    record.push(field);
    push(&mut records, start, record);
    Ok(records)
}

fn push(records: &mut Vec<(usize, Vec<String>)>, line: usize, record: Vec<String>) {
    if !(record.len() == 1 && record[0].trim().is_empty()) {
        records.push((line, record));
    }
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn quotes_commas_newlines_and_bom() {
        let text = "\u{feff}name,note\r\n\"Siti, A.\",\"said \"\"hi\"\"\"\n\nBudi,\"two\nlines\"\r\nlast,";
        let rows = parse(text).unwrap();
        assert_eq!(rows[0], (1, vec!["name".to_string(), "note".into()]));
        assert_eq!(rows[1], (2, vec!["Siti, A.".to_string(), "said \"hi\"".into()]));
        assert_eq!(rows[2], (4, vec!["Budi".to_string(), "two\nlines".into()]));
        assert_eq!(rows[3], (6, vec!["last".to_string(), String::new()]));
        assert_eq!(rows.len(), 4);
        assert_eq!(parse("a,b\n\"open,c\n"), Err(2));
        assert_eq!(parse("").unwrap(), vec![]);
    }
}
