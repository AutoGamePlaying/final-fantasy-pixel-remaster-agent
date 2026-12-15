//! Chinese text shared by the menu skills. `show` formats a value a failure message embeds, so a
//! missing field reads `None` rather than `undefined`. The activity-log formatting (`key_runs`) is
//! kept from the old cursor diagnostic, which named a repeated key as `Down×3`.
//!
//! Corresponds to TypeScript `src/skills/menu/format.ts`.

use serde::Serialize;
use serde_json::Value;

/// Formats any serializable value using Python-style `None`/`True`/`False` and single-quoted
/// object keys, matching TypeScript `show(value)`.
pub fn show<T: Serialize>(value: &T) -> String {
    match serde_json::to_value(value) {
        Ok(json) => show_value(&json),
        Err(_) => "None".to_owned(),
    }
}

/// Formats a `serde_json::Value` the same way TypeScript `show(value)` formats runtime values.
pub fn show_value(value: &Value) -> String {
    match value {
        Value::Null => "None".to_owned(),
        Value::String(text) => text.clone(),
        Value::Bool(flag) => {
            if *flag {
                "True".to_owned()
            } else {
                "False".to_owned()
            }
        }
        Value::Number(number) => format_js_number(number),
        Value::Array(items) => {
            let parts: Vec<String> = items.iter().map(show_value).collect();
            format!("[{}]", parts.join(", "))
        }
        Value::Object(map) => {
            let mut numeric: Vec<(u32, &str, &Value)> = Vec::new();
            let mut other: Vec<(&str, &Value)> = Vec::new();
            for (key, item) in map {
                if let Some(index) = js_array_index(key) {
                    numeric.push((index, key.as_str(), item));
                } else {
                    other.push((key.as_str(), item));
                }
            }
            numeric.sort_by_key(|(index, _, _)| *index);
            let mut pairs = Vec::with_capacity(map.len());
            for (_, key, item) in numeric {
                pairs.push(format!("'{key}': {}", show_value(item)));
            }
            for (key, item) in other {
                pairs.push(format!("'{key}': {}", show_value(item)));
            }
            format!("{{{}}}", pairs.join(", "))
        }
    }
}

fn js_array_index(key: &str) -> Option<u32> {
    let parsed = key.parse::<u32>().ok()?;
    if parsed == u32::MAX {
        return None;
    }
    (parsed.to_string() == key).then_some(parsed)
}

fn format_js_number(number: &serde_json::Number) -> String {
    if let Some(int) = number.as_i64() {
        return int.to_string();
    }
    if let Some(uint) = number.as_u64() {
        return uint.to_string();
    }
    if let Some(float) = number.as_f64() {
        if float == 0.0 {
            return "0".to_owned();
        }
        if float.is_finite() && float.fract() == 0.0 && float.abs() < 9_007_199_254_740_992.0 {
            return format!("{}", float as i64);
        }
        return float.to_string();
    }
    number.to_string()
}

/// Formats a key sequence as `Tab→Down→Enter×2` for a failure report.
pub fn key_runs<S: AsRef<str>>(keys: &[S]) -> String {
    let mut runs: Vec<String> = Vec::new();
    let mut key = "";
    let mut count: usize = 0;
    for next in keys {
        let next = next.as_ref();
        if next == key {
            count += 1;
            continue;
        }
        if !key.is_empty() {
            runs.push(if count == 1 {
                key.to_owned()
            } else {
                format!("{key}×{count}")
            });
        }
        key = next;
        count = 1;
    }
    if !key.is_empty() {
        runs.push(if count == 1 {
            key.to_owned()
        } else {
            format!("{key}×{count}")
        });
    }
    runs.join("→")
}
