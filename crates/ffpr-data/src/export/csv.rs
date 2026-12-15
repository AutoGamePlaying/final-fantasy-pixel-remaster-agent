//! CSV readers for extracted master tables (`docs/migration-plan.md` §6 M2a,
//! `docs/rust-plan.md` §2).
//!
//! Corresponds to `src/data/export/csv.ts`.

use indexmap::IndexMap;
use serde_json::Value;

/// One keyed row returned by [`parse_csv_table`], preserving header column order.
pub type CsvRow = IndexMap<String, String>;

/// Matches ECMAScript `String.prototype.trim()` whitespace (WhiteSpace + LineTerminator).
pub(crate) fn is_js_whitespace(ch: char) -> bool {
    (ch.is_whitespace() && ch != '\u{0085}') || ch == '\u{FEFF}'
}

/// Converts a finite integer-valued `f64` within the exact `i64` range to `i64`.
pub(crate) fn f64_as_i64_if_integer(value: f64) -> Option<i64> {
    if !value.is_finite() || value.fract() != 0.0 {
        return None;
    }
    if value < (i64::MIN as f64) || value >= 9_223_372_036_854_775_808.0 {
        return None;
    }
    Some(value as i64)
}

/// RFC-4180-ish CSV parser: quoted commas, doubled quotes, CRLF, standalone CR, and a leading
/// UTF-8 BOM. Mirrors `parseCsv` in `src/data/export/csv.ts` verbatim.
pub fn parse_csv(csv_text: &str) -> Vec<Vec<String>> {
    let body = csv_text.strip_prefix('\u{FEFF}').unwrap_or(csv_text);
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut chars = body.chars().peekable();

    while let Some(ch) = chars.next() {
        if quoted {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    quoted = false;
                }
            } else {
                field.push(ch);
            }
            continue;
        }
        match ch {
            '"' => {
                quoted = true;
            }
            ',' => {
                row.push(std::mem::take(&mut field));
            }
            '\n' => {
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
            }
            '\r' => {
                if chars.peek() != Some(&'\n') {
                    row.push(std::mem::take(&mut field));
                    rows.push(std::mem::take(&mut row));
                }
            }
            other => {
                field.push(other);
            }
        }
    }

    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows
}

/// Parses CSV text with a header row into keyed rows, skipping rows whose cells are all empty.
pub fn parse_csv_table(csv_text: &str) -> Vec<CsvRow> {
    let rows = parse_csv(csv_text);
    let Some((header, body)) = rows.split_first() else {
        return Vec::new();
    };
    body.iter()
        .filter(|row| row.iter().any(|cell| !cell.is_empty()))
        .map(|row| {
            let mut result = CsvRow::with_capacity(header.len());
            for (index, column) in header.iter().enumerate() {
                let cell = row.get(index).cloned().unwrap_or_default();
                result.insert(column.clone(), cell);
            }
            result
        })
        .collect()
}

/// Parses a string using ECMAScript `Number(s)` + `Number.isInteger` rules, returning `None` for
/// empty/whitespace strings, non-integers, or non-finite values.
pub fn csv_integer_str(value: &str) -> Option<i64> {
    let trimmed = value.trim_matches(is_js_whitespace);
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(parsed) = trimmed.parse::<i64>() {
        return Some(parsed);
    }
    // ECMAScript `Number()` accepts unsigned `0x`/`0o`/`0b` literals (never signed).
    if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        if !hex.is_empty() && !hex.starts_with(['+', '-']) {
            return i64::from_str_radix(hex, 16).ok();
        }
        return None;
    }
    if let Some(oct) = trimmed
        .strip_prefix("0o")
        .or_else(|| trimmed.strip_prefix("0O"))
    {
        if !oct.is_empty() && !oct.starts_with(['+', '-']) {
            return i64::from_str_radix(oct, 8).ok();
        }
        return None;
    }
    if let Some(bin) = trimmed
        .strip_prefix("0b")
        .or_else(|| trimmed.strip_prefix("0B"))
    {
        if !bin.is_empty() && !bin.starts_with(['+', '-']) {
            return i64::from_str_radix(bin, 2).ok();
        }
        return None;
    }
    let parsed = trimmed.parse::<f64>().ok()?;
    f64_as_i64_if_integer(parsed)
}

/// Parses an optional CSV cell string as an integer (`None` when missing or not an integer).
pub fn csv_integer(value: Option<&str>) -> Option<i64> {
    value.and_then(csv_integer_str)
}

/// Parses an untyped JSON [`Value`] as an integer, accepting integer numbers and numeric strings,
/// mirroring `csvInteger(value: unknown)` in `src/data/export/csv.ts`.
pub fn csv_integer_value(value: &Value) -> Option<i64> {
    match value {
        Value::Number(number) => {
            if let Some(integer) = number.as_i64() {
                Some(integer)
            } else if let Some(unsigned) = number.as_u64() {
                i64::try_from(unsigned).ok()
            } else {
                number.as_f64().and_then(f64_as_i64_if_integer)
            }
        }
        Value::String(text) => csv_integer_str(text),
        _ => None,
    }
}

/// Trims an optional CSV cell and maps `""` or `"None"` to `None`, mirroring `noneAsNull` in
/// `src/data/export/csv.ts`.
pub fn none_as_null(value: Option<&str>) -> Option<String> {
    let trimmed = value.unwrap_or("").trim_matches(is_js_whitespace);
    if trimmed.is_empty() || trimmed == "None" {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use indexmap::IndexMap;
    use serde_json::json;

    use super::{
        csv_integer, csv_integer_str, csv_integer_value, none_as_null, parse_csv, parse_csv_table,
    };

    #[test]
    fn csv_keeps_quoted_commas_doubled_quotes_crlf_and_bom() {
        let rows = parse_csv_table("\u{feff}id,text\r\n1,\"甲,乙\"\r\n2,\"他说\"\"嗨\"\"\"\r\n");
        let expected = vec![
            IndexMap::from([
                ("id".to_owned(), "1".to_owned()),
                ("text".to_owned(), "甲,乙".to_owned()),
            ]),
            IndexMap::from([
                ("id".to_owned(), "2".to_owned()),
                ("text".to_owned(), "他说\"嗨\"".to_owned()),
            ]),
        ];
        assert_eq!(rows, expected);
    }

    #[test]
    fn parse_csv_handles_standalone_cr_multiline_quotes_and_empty_inputs() {
        assert_eq!(parse_csv(""), Vec::<Vec<String>>::new());
        assert_eq!(parse_csv("\u{feff}"), Vec::<Vec<String>>::new());
        assert_eq!(
            parse_csv("a,b\r1,\"line1\nline2\"\r2,tail"),
            vec![
                vec!["a".to_owned(), "b".to_owned()],
                vec!["1".to_owned(), "line1\nline2".to_owned()],
                vec!["2".to_owned(), "tail".to_owned()],
            ]
        );
        assert_eq!(
            parse_csv("a,b\n,\n1,\n"),
            vec![
                vec!["a".to_owned(), "b".to_owned()],
                vec!["".to_owned(), "".to_owned()],
                vec!["1".to_owned(), "".to_owned()],
            ]
        );
    }

    #[test]
    fn parse_csv_table_skips_blank_rows_and_preserves_header_order() {
        let rows = parse_csv_table("z,a,m\n,,\n10,20\n");
        assert_eq!(rows.len(), 1);
        let keys: Vec<&str> = rows[0].keys().map(String::as_str).collect();
        assert_eq!(keys, vec!["z", "a", "m"]);
        assert_eq!(rows[0].get("z").map(String::as_str), Some("10"));
        assert_eq!(rows[0].get("a").map(String::as_str), Some("20"));
        assert_eq!(rows[0].get("m").map(String::as_str), Some(""));
        assert!(parse_csv_table("").is_empty());
    }

    #[test]
    fn csv_integer_matches_js_number_is_integer_semantics() {
        assert_eq!(csv_integer_str("42"), Some(42));
        assert_eq!(csv_integer_str(" -7 "), Some(-7));
        assert_eq!(csv_integer_str("+12"), Some(12));
        assert_eq!(csv_integer_str("010"), Some(10));
        assert_eq!(csv_integer_str("42.0"), Some(42));
        assert_eq!(csv_integer_str("1e3"), Some(1000));
        assert_eq!(csv_integer_str("0x10"), Some(16));
        assert_eq!(csv_integer_str("0o10"), Some(8));
        assert_eq!(csv_integer_str("0b101"), Some(5));
        assert_eq!(csv_integer_str("-0x10"), None);
        assert_eq!(csv_integer_str("+0x10"), None);
        assert_eq!(csv_integer_str(""), None);
        assert_eq!(csv_integer_str("   "), None);
        assert_eq!(csv_integer_str("42.5"), None);
        assert_eq!(csv_integer_str("Infinity"), None);
        assert_eq!(csv_integer_str("NaN"), None);
        assert_eq!(csv_integer_str("12abc"), None);

        assert_eq!(csv_integer(None), None);
        assert_eq!(csv_integer(Some("99")), Some(99));

        assert_eq!(csv_integer_value(&json!(5)), Some(5));
        assert_eq!(csv_integer_value(&json!(5.0)), Some(5));
        assert_eq!(csv_integer_value(&json!(-0.0)), Some(0));
        assert_eq!(csv_integer_value(&json!(5.5)), None);
        assert_eq!(csv_integer_value(&json!("15")), Some(15));
        assert_eq!(csv_integer_value(&json!(true)), None);
        assert_eq!(csv_integer_value(&json!(null)), None);
    }

    #[test]
    fn none_as_null_trims_and_maps_empty_or_none_to_none() {
        assert_eq!(none_as_null(None), None);
        assert_eq!(none_as_null(Some("")), None);
        assert_eq!(none_as_null(Some("   ")), None);
        assert_eq!(none_as_null(Some("None")), None);
        assert_eq!(none_as_null(Some(" None ")), None);
        assert_eq!(
            none_as_null(Some("  MAP_TEST  ")),
            Some("MAP_TEST".to_owned())
        );
        assert_eq!(none_as_null(Some("none")), Some("none".to_owned()));
    }
}
