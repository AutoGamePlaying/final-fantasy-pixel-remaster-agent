//! Canonical JSON formatting shared by Rust and TypeScript parity dumps (`docs/rust-plan.md` §3).
//!
//! Canonicalization rules (mirrored verbatim in `src/host/cli/parity-dump.ts`):
//! 1. Object keys are sorted recursively by Unicode code point order (`str::cmp`).
//! 2. Array element order is preserved.
//! 3. Nested non-empty objects and arrays use 2-space indentation; empty objects and arrays render
//!    as `{}` and `[]`.
//! 4. Strings use standard JSON escaping (control characters escaped; non-ASCII UTF-8 such as
//!    Chinese emitted unescaped).
//! 5. Numbers match JavaScript's `JSON.stringify` formatting (`-0.0` -> `0`, `1.0` -> `1`,
//!    `1e20` -> fixed, `1e21` -> `1e+21`, `1e-6` -> `0.000001`, `1e-7` -> `1e-7`).
//! 6. Output always ends with a single `\n`.

use std::fmt::Write as _;

use serde::Serialize;
use serde_json::{Number, Value};

/// Formats a [`Value`] into canonical parity JSON ending with a single newline.
pub fn canonical_json(value: &Value) -> String {
    let mut output = String::new();
    write_value(value, 0, false, &mut output);
    output.push('\n');
    output
}

/// Formats a [`Value`] into compact canonical parity JSON (no indentation or trailing newline),
/// sharing key sorting and JavaScript number formatting with [`canonical_json`].
pub fn canonical_json_compact(value: &Value) -> String {
    let mut output = String::new();
    write_value(value, 0, true, &mut output);
    output
}

/// Serializes any [`Serialize`] value to [`Value`] and formats it as canonical parity JSON.
pub fn to_canonical_json<T: Serialize>(value: &T) -> Result<String, serde_json::Error> {
    let json_value = serde_json::to_value(value)?;
    Ok(canonical_json(&json_value))
}

/// Serializes any [`Serialize`] value to [`Value`] and formats it as compact canonical parity
/// JSON.
pub fn to_canonical_json_compact<T: Serialize>(value: &T) -> Result<String, serde_json::Error> {
    let json_value = serde_json::to_value(value)?;
    Ok(canonical_json_compact(&json_value))
}

fn write_indent(depth: usize, out: &mut String) {
    for _ in 0..depth {
        out.push_str("  ");
    }
}

fn write_value(value: &Value, depth: usize, compact: bool, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Number(number) => write_number(number, out),
        Value::String(text) => write_json_string(text, out),
        Value::Array(items) => write_array(items, depth, compact, out),
        Value::Object(entries) => write_object(entries, depth, compact, out),
    }
}

fn write_array(items: &[Value], depth: usize, compact: bool, out: &mut String) {
    if items.is_empty() {
        out.push_str("[]");
        return;
    }
    if compact {
        out.push('[');
        for (index, item) in items.iter().enumerate() {
            if index > 0 {
                out.push(',');
            }
            write_value(item, depth + 1, true, out);
        }
        out.push(']');
        return;
    }
    out.push_str("[\n");
    for (index, item) in items.iter().enumerate() {
        if index > 0 {
            out.push_str(",\n");
        }
        write_indent(depth + 1, out);
        write_value(item, depth + 1, false, out);
    }
    out.push('\n');
    write_indent(depth, out);
    out.push(']');
}

fn write_object(
    entries: &serde_json::Map<String, Value>,
    depth: usize,
    compact: bool,
    out: &mut String,
) {
    if entries.is_empty() {
        out.push_str("{}");
        return;
    }
    let mut keys: Vec<&str> = entries.keys().map(String::as_str).collect();
    // UTF-8 byte order (`str::cmp`) is identical to Unicode scalar value (code point) order.
    keys.sort_unstable();

    if compact {
        out.push('{');
        for (index, key) in keys.iter().enumerate() {
            if index > 0 {
                out.push(',');
            }
            write_json_string(key, out);
            out.push(':');
            if let Some(value) = entries.get(*key) {
                write_value(value, depth + 1, true, out);
            }
        }
        out.push('}');
        return;
    }

    out.push_str("{\n");
    for (index, key) in keys.iter().enumerate() {
        if index > 0 {
            out.push_str(",\n");
        }
        write_indent(depth + 1, out);
        write_json_string(key, out);
        out.push_str(": ");
        if let Some(value) = entries.get(*key) {
            write_value(value, depth + 1, false, out);
        }
    }
    out.push('\n');
    write_indent(depth, out);
    out.push('}');
}

fn write_json_string(text: &str, out: &mut String) {
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0C}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn write_number(number: &Number, out: &mut String) {
    if let Some(integer) = number.as_i64() {
        let _ = write!(out, "{integer}");
        return;
    }
    if let Some(unsigned) = number.as_u64() {
        let _ = write!(out, "{unsigned}");
        return;
    }
    if let Some(float) = number.as_f64() {
        write_js_f64(float, out);
        return;
    }
    out.push_str("null");
}

/// Formats a finite `f64` using ECMAScript `Number::toString` (ECMA-262 §6.1.6.1.20) rules so
/// Rust matches JavaScript's `JSON.stringify` for integer-valued floats, `-0.0`, and scientific
/// notation boundaries.
fn write_js_f64(value: f64, out: &mut String) {
    if !value.is_finite() {
        out.push_str("null");
        return;
    }
    if value == 0.0 {
        out.push('0');
        return;
    }
    let abs = if value < 0.0 {
        out.push('-');
        -value
    } else {
        value
    };

    let sci = format!("{abs:e}");
    let Some((mantissa, exp_str)) = sci.split_once('e') else {
        out.push_str(&sci);
        return;
    };
    let Ok(exp) = exp_str.parse::<i32>() else {
        out.push_str(&sci);
        return;
    };

    let digits: String = mantissa.chars().filter(|&ch| ch != '.').collect();
    let k = digits.len() as i32;
    let n = exp + 1;

    if k <= n && n <= 21 {
        out.push_str(&digits);
        for _ in 0..(n - k) {
            out.push('0');
        }
    } else if 0 < n && n <= 21 {
        if let Some((whole, frac)) = digits.split_at_checked(n as usize) {
            out.push_str(whole);
            out.push('.');
            out.push_str(frac);
        } else {
            out.push_str(&digits);
        }
    } else if -6 < n && n <= 0 {
        out.push_str("0.");
        for _ in 0..(-n) {
            out.push('0');
        }
        out.push_str(&digits);
    } else if let Some((first, rest)) = digits.split_at_checked(1) {
        out.push_str(first);
        if !rest.is_empty() {
            out.push('.');
            out.push_str(rest);
        }
        out.push('e');
        if exp >= 0 {
            out.push('+');
        }
        let _ = write!(out, "{exp}");
    } else {
        out.push_str(&sci);
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{
        canonical_json, canonical_json_compact, to_canonical_json, to_canonical_json_compact,
    };

    #[test]
    fn sorts_object_keys_by_unicode_code_point_and_preserves_array_order() {
        // U+E000 (BMP private use) must sort before U+1F600 (astral emoji) by Unicode code point,
        // even though UTF-16 code-unit order puts the surrogate pair first.
        let value = json!({
            "z": 1,
            "a": { "b": true, "a": null },
            "B": 2,
            "10": 3,
            "2": 4,
            "\u{1F600}": "emoji",
            "\u{E000}": "bmp",
            "list": [
                { "z": 2, "a": 1 },
                {},
                []
            ]
        });

        let formatted = canonical_json(&value);
        let expected = concat!(
            "{\n",
            "  \"10\": 3,\n",
            "  \"2\": 4,\n",
            "  \"B\": 2,\n",
            "  \"a\": {\n",
            "    \"a\": null,\n",
            "    \"b\": true\n",
            "  },\n",
            "  \"list\": [\n",
            "    {\n",
            "      \"a\": 1,\n",
            "      \"z\": 2\n",
            "    },\n",
            "    {},\n",
            "    []\n",
            "  ],\n",
            "  \"z\": 1,\n",
            "  \"\u{E000}\": \"bmp\",\n",
            "  \"\u{1F600}\": \"emoji\"\n",
            "}\n",
        );
        assert_eq!(formatted, expected);
    }

    #[test]
    fn formats_numbers_matching_js_json_stringify() {
        let value = json!({
            "zero": 0,
            "neg_zero": -0.0_f64,
            "float_whole": 1.0_f64,
            "float_hundred": 100.0_f64,
            "neg_int": -42,
            "frac": 1.5_f64,
            "half": 0.5_f64,
            "sum": 0.1_f64 + 0.2_f64,
            "small_fixed": 1e-6_f64,
            "small_sci": 1e-7_f64,
            "small_sci_frac": 2.5e-7_f64,
            "large_fixed": 1e20_f64,
            "large_sci": 1e21_f64,
            "large_sci_frac": 1.5e21_f64,
            "neg_large_sci": -1e21_f64,
            "timeout": 120_000_u64,
        });

        let formatted = canonical_json(&value);
        let expected = concat!(
            "{\n",
            "  \"float_hundred\": 100,\n",
            "  \"float_whole\": 1,\n",
            "  \"frac\": 1.5,\n",
            "  \"half\": 0.5,\n",
            "  \"large_fixed\": 100000000000000000000,\n",
            "  \"large_sci\": 1e+21,\n",
            "  \"large_sci_frac\": 1.5e+21,\n",
            "  \"neg_int\": -42,\n",
            "  \"neg_large_sci\": -1e+21,\n",
            "  \"neg_zero\": 0,\n",
            "  \"small_fixed\": 0.000001,\n",
            "  \"small_sci\": 1e-7,\n",
            "  \"small_sci_frac\": 2.5e-7,\n",
            "  \"sum\": 0.30000000000000004,\n",
            "  \"timeout\": 120000,\n",
            "  \"zero\": 0\n",
            "}\n",
        );
        assert_eq!(formatted, expected);
    }

    #[test]
    fn preserves_chinese_unescaped_and_escapes_control_characters() {
        let value = json!({
            "说明": "第 1 章（1–23）：风之水晶\n换行\t制表\"引号\"\\反斜杠\u{0000}\u{0008}\u{000C}\r\u{001F}"
        });

        let formatted = canonical_json(&value);
        let expected = concat!(
            "{\n",
            "  \"说明\": \"第 1 章（1–23）：风之水晶\\n换行\\t制表\\\"引号\\\"\\\\反斜杠\\u0000\\b\\f\\r\\u001f\"\n",
            "}\n",
        );
        assert_eq!(formatted, expected);

        let reparsed: Value = serde_json::from_str(&formatted).expect("valid JSON");
        assert_eq!(reparsed, value);
    }

    #[test]
    fn to_canonical_json_serializes_struct_with_sorted_keys() {
        #[derive(serde::Serialize)]
        struct Sample {
            z: i32,
            a: &'static str,
        }

        let formatted = to_canonical_json(&Sample {
            z: 2,
            a: "风之神殿",
        })
        .expect("serialization succeeds");
        assert_eq!(formatted, "{\n  \"a\": \"风之神殿\",\n  \"z\": 2\n}\n");

        let compact = to_canonical_json_compact(&Sample {
            z: 2,
            a: "风之神殿",
        })
        .expect("compact serialization succeeds");
        assert_eq!(compact, "{\"a\":\"风之神殿\",\"z\":2}");

        let nested = json!({
            "z": [1.0_f64, -0.0_f64, {}, []],
            "a": { "b": true, "a": null },
        });
        assert_eq!(
            canonical_json_compact(&nested),
            "{\"a\":{\"a\":null,\"b\":true},\"z\":[1,0,{},[]]}"
        );
    }
}
