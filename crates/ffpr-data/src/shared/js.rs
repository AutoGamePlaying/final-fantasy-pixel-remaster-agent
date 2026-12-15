//! JavaScript-compatible number formatting and rounding helpers for TS/Rust parity
//! (`docs/rust-plan.md` §3).
//!
//! Provides ECMAScript `Number::toString` (ECMA-262 §6.1.6.1.20) formatting so numbers render
//! identically to JavaScript's `String(x)` and `JSON.stringify(x)` (for finite values), and
//! ECMAScript `Math.round` (ECMA-262 §21.3.2.28) where halves round toward `+Infinity`.

use std::fmt::Write as _;

/// Smallest positive `f64` (`2^52`) at or above which every finite `f64` is already an integer.
const TWO_POW_52: f64 = 4_503_599_627_370_496.0;

/// Formats an `f64` using ECMAScript `Number::toString` (base 10) rules.
///
/// Examples:
/// - `1.0` -> `"1"`, `-0.0` -> `"0"`, `1.5` -> `"1.5"`
/// - `0.1 + 0.2` -> `"0.30000000000000004"`
/// - `1e20` -> `"100000000000000000000"`, `1e21` -> `"1e+21"`
/// - `1e-6` -> `"0.000001"`, `1e-7` -> `"1e-7"`
/// - `NaN` -> `"NaN"`, `Infinity` -> `"Infinity"`, `-Infinity` -> `"-Infinity"`
pub fn format_js_number(value: f64) -> String {
    let mut output = String::new();
    write_js_number(value, &mut output);
    output
}

/// Appends an `f64` formatted with ECMAScript `Number::toString` (base 10) rules into `out`.
pub fn write_js_number(value: f64, out: &mut String) {
    if value.is_nan() {
        out.push_str("NaN");
        return;
    }
    if value.is_infinite() {
        if value.is_sign_negative() {
            out.push_str("-Infinity");
        } else {
            out.push_str("Infinity");
        }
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

/// JavaScript `Math.round(x)` (ECMA-262 §21.3.2.28): ties (`.5`) round toward `+Infinity`.
///
/// Unlike Rust's `f64::round` (ties away from zero, where `(-1.5).round() == -2.0`), JS rounds
/// `-1.5` to `-1.0`, `-0.5` to `-0.0`, and preserves `-0.0` for inputs in `[-0.5, -0.0]`.
/// Unlike naive `(x + 0.5).floor()`, this also preserves `0.49999999999999994` -> `0.0` and
/// large odd integers at `>= 2^52`.
pub fn js_round(value: f64) -> f64 {
    if !value.is_finite() || value == 0.0 || value.abs() >= TWO_POW_52 {
        return value;
    }
    if (-0.5..0.0).contains(&value) {
        return -0.0;
    }
    if value > 0.0 && value < 0.5 {
        return 0.0;
    }

    // For 0.5 <= |value| < 2^52, `value - floor` is exact in IEEE-754 by Sterbenz's lemma.
    let floor = value.floor();
    if value - floor >= 0.5 {
        floor + 1.0
    } else {
        floor
    }
}

#[cfg(test)]
mod tests {
    use super::{format_js_number, js_round};

    #[test]
    fn formats_numbers_matching_js_number_to_string() {
        assert_eq!(format_js_number(0.0), "0");
        assert_eq!(format_js_number(-0.0), "0");
        assert_eq!(format_js_number(1.0), "1");
        assert_eq!(format_js_number(-42.0), "-42");
        assert_eq!(format_js_number(1.5), "1.5");
        assert_eq!(format_js_number(0.1_f64 + 0.2_f64), "0.30000000000000004");
        assert_eq!(format_js_number(1e20), "100000000000000000000");
        assert_eq!(format_js_number(1e21), "1e+21");
        assert_eq!(format_js_number(1.5e21), "1.5e+21");
        assert_eq!(format_js_number(-1e21), "-1e+21");
        assert_eq!(format_js_number(1e-6), "0.000001");
        assert_eq!(format_js_number(1e-7), "1e-7");
        assert_eq!(format_js_number(2.5e-7), "2.5e-7");
        assert_eq!(format_js_number(5e-324), "5e-324");
        assert_eq!(format_js_number(f64::MAX), "1.7976931348623157e+308");
        assert_eq!(format_js_number(f64::NAN), "NaN");
        assert_eq!(format_js_number(f64::INFINITY), "Infinity");
        assert_eq!(format_js_number(f64::NEG_INFINITY), "-Infinity");
    }

    #[test]
    fn js_round_rounds_halves_toward_positive_infinity_and_handles_edge_cases() {
        assert_eq!(js_round(0.5), 1.0);
        assert_eq!(js_round(1.5), 2.0);
        assert_eq!(js_round(2.5), 3.0);
        assert_eq!(js_round(2.4), 2.0);
        assert_eq!(js_round(-1.5), -1.0);
        assert_eq!(js_round(-2.5), -2.0);
        assert_eq!(js_round(-2.6), -3.0);

        // Negative values in [-0.5, -0.0] round to -0.0 in ECMAScript.
        let neg_half = js_round(-0.5);
        assert_eq!(neg_half, 0.0);
        assert!(neg_half.is_sign_negative());
        let neg_tenth = js_round(-0.1);
        assert_eq!(neg_tenth, 0.0);
        assert!(neg_tenth.is_sign_negative());
        let neg_zero = js_round(-0.0);
        assert_eq!(neg_zero, 0.0);
        assert!(neg_zero.is_sign_negative());

        // Positive zero stays +0.0.
        let pos_zero = js_round(0.0);
        assert_eq!(pos_zero, 0.0);
        assert!(pos_zero.is_sign_positive());

        // Edge cases broken by naive `(x + 0.5).floor()`:
        let just_below_half = 0.5_f64.next_down();
        assert_eq!(js_round(just_below_half), 0.0);
        assert!(js_round(just_below_half).is_sign_positive());

        let just_below_neg_half = (-0.5_f64).next_down();
        assert_eq!(js_round(just_below_neg_half), -1.0);

        let large_odd = 4_503_599_627_370_497.0_f64; // 2^52 + 1
        assert_eq!(js_round(large_odd), large_odd);
        assert_eq!(js_round(-large_odd), -large_odd);

        assert!(js_round(f64::NAN).is_nan());
        assert_eq!(js_round(f64::INFINITY), f64::INFINITY);
        assert_eq!(js_round(f64::NEG_INFINITY), f64::NEG_INFINITY);
    }
}
