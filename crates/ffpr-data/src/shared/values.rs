//! Reading the loosely shaped JSON the bridge and exported files produce, with empty-list and
//! empty-dict semantics matching the reference behaviour.
//!
//! Corresponds to `src/shared/values.ts` (`docs/migration-plan.md` §3, `docs/rust-plan.md` §2).

use std::sync::OnceLock;

use serde_json::{Map, Value};

use super::js::js_round;

/// A JSON object (`Record<string, unknown>` in TypeScript).
pub type Json = Map<String, Value>;

fn empty_record() -> &'static Json {
    static EMPTY: OnceLock<Json> = OnceLock::new();
    EMPTY.get_or_init(Json::new)
}

/// Returns `true` when `value` is a JSON object (not null, array, or primitive).
pub fn is_record(value: &Value) -> bool {
    value.is_object()
}

/// Python truthiness: `null`, `false`, `0`, `""`, `[]` and `{}` are false.
pub fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => {
            if let Some(integer) = number.as_i64() {
                integer != 0
            } else if let Some(unsigned) = number.as_u64() {
                unsigned != 0
            } else if let Some(float) = number.as_f64() {
                float != 0.0 && !float.is_nan()
            } else {
                true
            }
        }
        Value::String(s) => !s.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(entries) => !entries.is_empty(),
    }
}

/// `value or {}` for a dict: the object itself, or an empty one for anything else.
pub fn record(value: &Value) -> &Json {
    value.as_object().unwrap_or_else(|| empty_record())
}

/// `value or []` for a list: the array itself, or an empty slice for anything else.
pub fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or(&[])
}

/// A list of dicts; entries that are not objects are left out.
pub fn records(value: &Value) -> Vec<&Json> {
    list(value).iter().filter_map(Value::as_object).collect()
}

/// Narrows a JSON value to `&str`, or `None` for non-strings.
pub fn text(value: &Value) -> Option<&str> {
    value.as_str()
}

/// Narrows a JSON value to a finite `f64`, or `None` for non-numbers or non-finite values.
pub fn num(value: &Value) -> Option<f64> {
    value.as_f64().filter(|number| number.is_finite())
}

/// Python's `round()`: halves go to the even neighbour (`py_round(2.5, 0) == 2.0`,
/// `py_round(0.125, 2) == 0.12`).
///
/// Mirrors `pyRound` in `src/shared/values.ts`, including the `1e-9` half-tie tolerance and
/// `js_round` fallback.
pub fn py_round(value: f64, digits: i32) -> f64 {
    let scale = 10.0_f64.powi(digits);
    let scaled = value * scale;
    let floor = scaled.floor();
    let diff = scaled - floor;
    // Compare with a tolerance: 0.125 * 100 can drift slightly in binary floating point.
    const EPSILON: f64 = 1e-9;
    let rounded = if (diff - 0.5).abs() < EPSILON {
        if floor % 2.0 == 0.0 {
            floor
        } else {
            floor + 1.0
        }
    } else {
        js_round(scaled)
    };
    rounded / scale
}

/// Python's `a // b` (floors toward negative infinity).
///
/// Differs from `i64::div_euclid` when `b < 0` (`floor_div(7, -2) == -4`).
pub fn floor_div(a: i64, b: i64) -> i64 {
    let quotient = a / b;
    let remainder = a % b;
    if remainder != 0 && (remainder < 0) != (b < 0) {
        quotient - 1
    } else {
        quotient
    }
}

/// Python's `a % b` (takes the sign of `b`, or `0` when divisible).
///
/// Differs from `i64::rem_euclid` when `b < 0` (`floor_mod(7, -2) == -1`).
pub fn floor_mod(a: i64, b: i64) -> i64 {
    let remainder = a % b;
    if remainder != 0 && (remainder < 0) != (b < 0) {
        remainder + b
    } else {
        remainder
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{
        Json, floor_div, floor_mod, is_record, list, num, py_round, record, records, text, truthy,
    };

    #[test]
    fn truthiness_follows_python_for_empty_lists_and_dicts() {
        let falsy_values = [
            json!(null),
            json!(false),
            json!(0),
            json!(0.0),
            json!(-0.0),
            json!(""),
            json!([]),
            json!({}),
        ];
        for value in &falsy_values {
            assert!(!truthy(value), "expected falsy for {value}");
        }

        let truthy_values = [
            json!(1),
            json!(-1),
            json!(0.5),
            json!("a"),
            json!([0]),
            json!({ "a": 1 }),
            json!(true),
        ];
        for value in &truthy_values {
            assert!(truthy(value), "expected truthy for {value}");
        }
    }

    #[test]
    fn record_and_list_fall_back_like_python_or_empty() {
        assert!(!is_record(&json!(null)));
        assert!(!is_record(&json!([1])));
        assert!(is_record(&json!({ "a": 1 })));

        assert_eq!(record(&json!(null)), &Json::new());
        assert_eq!(record(&json!([1])), &Json::new());
        let obj = json!({ "a": 1 });
        assert_eq!(record(&obj).get("a"), Some(&json!(1)));

        assert_eq!(list(&json!(null)), &[] as &[Value]);
        assert_eq!(list(&json!({})), &[] as &[Value]);
        assert_eq!(list(&json!([1, "x"])), &[json!(1), json!("x")]);

        let mixed = json!([{ "a": 1 }, 2, null, { "b": 2 }]);
        let filtered = records(&mixed);
        assert_eq!(filtered.len(), 2);
        assert_eq!(filtered[0].get("a"), Some(&json!(1)));
        assert_eq!(filtered[1].get("b"), Some(&json!(2)));
    }

    #[test]
    fn text_and_num_only_accept_their_own_type() {
        assert_eq!(text(&json!("x")), Some("x"));
        assert_eq!(text(&json!(1)), None);
        assert_eq!(num(&json!(3)), Some(3.0));
        assert_eq!(num(&json!(3.5)), Some(3.5));
        assert_eq!(num(&json!(null)), None);
        assert_eq!(num(&json!("3")), None);
    }

    #[test]
    fn py_round_sends_halves_to_even_neighbour() {
        assert_eq!(py_round(2.5, 0), 2.0);
        assert_eq!(py_round(3.5, 0), 4.0);
        assert_eq!(py_round(-2.5, 0), -2.0);
        assert_eq!(py_round(-3.5, 0), -4.0);
        assert_eq!(py_round(-0.5, 0), 0.0);
        assert_eq!(py_round(-1.5, 0), -2.0);
        assert_eq!(py_round(2.6, 0), 3.0);
        assert_eq!(py_round(-2.6, 0), -3.0);
        assert_eq!(py_round(4.0657, 1), 4.1);
        assert_eq!(py_round(0.125, 2), 0.12);
        assert_eq!(py_round(-0.125, 2), -0.12);
        assert_eq!(py_round(0.135, 2), 0.14);
        assert_eq!(py_round(-0.135, 2), -0.14);
        assert_eq!(py_round(125.0, -1), 120.0);
    }

    #[test]
    fn floor_division_and_modulo_match_reference_semantics_for_negatives() {
        assert_eq!(floor_div(7, 2), 3);
        assert_eq!(floor_div(-7, 2), -4);
        assert_eq!(floor_div(7, -2), -4);
        assert_eq!(floor_div(-7, -2), 3);
        assert_eq!(floor_div(6, -2), -3);
        assert_eq!(floor_div(-6, 2), -3);

        assert_eq!(floor_mod(7, 2), 1);
        assert_eq!(floor_mod(-7, 2), 1);
        assert_eq!(floor_mod(7, -2), -1);
        assert_eq!(floor_mod(-7, -2), -1);
        assert_eq!(floor_mod(6, -2), 0);
        assert_eq!(floor_mod(-6, 2), 0);
    }
}
