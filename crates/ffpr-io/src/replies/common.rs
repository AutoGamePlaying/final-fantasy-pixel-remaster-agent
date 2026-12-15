//! Shared narrowing for the bridge replies in this directory. The bridge is external data, so
//! every member is first `serde_json::Value`: a field whose absence is meaningless becomes `None`
//! or an empty `Vec`, while a field of the wrong type returns a Chinese error that names the call
//! and the field. `list_or_empty` is only for fields where missing, `null`, and `[]` really mean
//! the same thing; a field where "not sent / unreadable" differs from "read and empty" uses
//! `list_or_null` or an explicit `None`/`Null -> None` check. Names leave this layer with their
//! `<IC_...>` icon markers stripped, so callers can compare game words directly (11-10: a rule
//! said `白魔法:治疗` while the reply said `<IC_WMGC>治疗`).
//!
//! Corresponds to TypeScript `src/io/replies/common.ts` (`docs/migration-plan.md` §3 L2 and §4).

use std::error::Error;
use std::fmt;

use serde::{Serialize, Serializer};
use serde_json::{Map, Number, Value};

/// Grid cell `(x, y)` with `x` growing right and `y` growing down.
pub type Cell = [i64; 2];

/// Two-dimensional coordinates `(x, y)` that may carry fractional Unity values (e.g. `entity.tile`,
/// `entity.pos`, and `route.cells`), serialized without `.0` when whole numbers.
pub type Point = [f64; 2];

/// Shorthand for a JSON object map.
pub type JsonMap = Map<String, Value>;

/// Maximum JavaScript safe integer (`2^53 - 1`), used to emit whole floats as JSON integers.
const MAX_SAFE_INT_F64: f64 = 9_007_199_254_740_991.0;

/// Error returned when a bridge/pilot reply is malformed or reports `ok: false`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplyError(pub String);

impl ReplyError {
    /// Creates a new reply error with the given Chinese message.
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }

    /// Returns the error message text.
    pub fn message(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ReplyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Error for ReplyError {}

fn is_record(value: &Value) -> bool {
    ffpr_data::shared::values::is_record(value)
}

pub(crate) fn clean_name(value: &str) -> String {
    ffpr_data::shared::text::clean_name(value)
}

/// Wrapper that serializes finite whole-number `f64` values as JSON integers (matching JS
/// `JSON.stringify`, so `10.0` serializes as `10` and `-0.0` as `0`).
struct JsF64(f64);

impl Serialize for JsF64 {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let value = self.0;
        if value == 0.0 {
            return serializer.serialize_i64(0);
        }
        if value.is_finite()
            && value.fract() == 0.0
            && (-MAX_SAFE_INT_F64..=MAX_SAFE_INT_F64).contains(&value)
        {
            return serializer.serialize_i64(value as i64);
        }
        serializer.serialize_f64(value)
    }
}

/// Serializes an `Option<f64>` matching JS `JSON.stringify` number formatting.
pub(crate) fn serialize_option_js_f64<S: Serializer>(
    value: &Option<f64>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    value.map(JsF64).serialize(serializer)
}

/// Serializes an `Option<Point>` matching JS `JSON.stringify` number formatting.
pub(crate) fn serialize_option_js_point<S: Serializer>(
    value: &Option<Point>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    value
        .map(|point| [JsF64(point[0]), JsF64(point[1])])
        .serialize(serializer)
}

/// Serializes a slice of `Point`s matching JS `JSON.stringify` number formatting.
pub(crate) fn serialize_js_points<S: Serializer>(
    points: &[Point],
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.collect_seq(
        points
            .iter()
            .map(|point| [JsF64(point[0]), JsF64(point[1])]),
    )
}

/// Returns `true` when `value` is a JSON object (matching TS `isReply`).
pub fn is_reply(value: &Value) -> bool {
    is_record(value)
}

/// Extracts `member` from a `{ok, ...}` reply. A bridge error (`ok: false`) is returned as an
/// `Err` because the call did not happen; a missing member returns `Ok(None)` so the caller can
/// default it.
pub fn reply_member<'a>(
    reply: &'a Value,
    member: &str,
    action: &str,
) -> Result<Option<&'a Value>, ReplyError> {
    if !is_reply(reply) {
        return Err(ReplyError::new(format!(
            "{action}失败:桥插件的回复不是对象"
        )));
    }
    let Some(obj) = reply.as_object() else {
        return Err(ReplyError::new(format!(
            "{action}失败:桥插件的回复不是对象"
        )));
    };
    if obj.get("ok") == Some(&Value::Bool(false)) {
        return Err(ReplyError::new(format!(
            "{action}失败:{}",
            error_text(obj.get("error"))
        )));
    }
    Ok(obj.get(member))
}

/// Validates a direct command reply (`walkpath`, `keys`, `story`, ...), which has no nested member.
pub fn direct_reply<'a>(reply: &'a Value, action: &str) -> Result<&'a JsonMap, ReplyError> {
    match reply {
        Value::Object(map) => Ok(map),
        _ => Err(ReplyError::new(format!(
            "{action}失败:桥插件的回复不是对象"
        ))),
    }
}

/// Reads `ok` on a direct reply: absent or `null` means `false`; a non-boolean is an error.
pub fn ok_of(reply: &JsonMap, action: &str) -> Result<bool, ReplyError> {
    match reply.get("ok") {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(flag)) => Ok(*flag),
        Some(_) => Err(ReplyError::new(format!("{action}失败:ok 不是布尔值"))),
    }
}

/// Reads `error` on a direct reply.
pub fn error_of(reply: &JsonMap, action: &str) -> Result<Option<String>, ReplyError> {
    string_or_null(reply.get("error"), "error", action)
}

fn error_text(value: Option<&Value>) -> &str {
    match value {
        Some(Value::String(text)) if !text.is_empty() => text.as_str(),
        _ => "桥插件没有说明原因",
    }
}

/// A nested object; missing or `null` becomes `None`, a wrong type returns an error.
pub fn record_or_null<'a>(
    value: Option<&'a Value>,
    path: &str,
    action: &str,
) -> Result<Option<&'a JsonMap>, ReplyError> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Object(map)) => Ok(Some(map)),
        Some(_) => Err(ReplyError::new(format!("{action}失败:{path} 不是对象"))),
    }
}

/// Converts a JSON number to an exact `i64`, accepting whole-number floats such as `12.0` or `-0.0`.
pub(crate) fn number_as_i64(number: &Number) -> Option<i64> {
    if let Some(integer) = number.as_i64() {
        return Some(integer);
    }
    if let Some(unsigned) = number.as_u64() {
        return i64::try_from(unsigned).ok();
    }
    let float = number.as_f64()?;
    if !float.is_finite() || float.fract() != 0.0 {
        return None;
    }
    if float == 0.0 {
        return Some(0);
    }
    if (-9_223_372_036_854_775_808.0..9_223_372_036_854_775_808.0).contains(&float) {
        Some(float as i64)
    } else {
        None
    }
}

/// A finite floating-point number; missing or `null` becomes `None`, a wrong type returns an error.
pub fn number_or_null(
    value: Option<&Value>,
    path: &str,
    action: &str,
) -> Result<Option<f64>, ReplyError> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(number)) => match number.as_f64() {
            Some(float) if float.is_finite() => Ok(Some(float)),
            _ => Err(ReplyError::new(format!("{action}失败:{path} 不是数字"))),
        },
        Some(_) => Err(ReplyError::new(format!("{action}失败:{path} 不是数字"))),
    }
}

/// An integer number; missing or `null` becomes `None`, a wrong type returns an error.
pub fn int_or_null(
    value: Option<&Value>,
    path: &str,
    action: &str,
) -> Result<Option<i64>, ReplyError> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(number)) => match number_as_i64(number) {
            Some(integer) => Ok(Some(integer)),
            None => Err(ReplyError::new(format!("{action}失败:{path} 不是数字"))),
        },
        Some(_) => Err(ReplyError::new(format!("{action}失败:{path} 不是数字"))),
    }
}

/// A string; missing or `null` becomes `None`, a wrong type returns an error.
pub fn string_or_null(
    value: Option<&Value>,
    path: &str,
    action: &str,
) -> Result<Option<String>, ReplyError> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(ReplyError::new(format!("{action}失败:{path} 不是字符串"))),
    }
}

/// A display name: icon tags removed and surrounding spaces trimmed; missing stays `None`.
pub fn name_or_null(
    value: Option<&Value>,
    path: &str,
    action: &str,
) -> Result<Option<String>, ReplyError> {
    Ok(string_or_null(value, path, action)?.map(|text| clean_name(&text)))
}

/// Missing or `null` reads as `false`, like TS `value === true`; any other type is an error.
pub fn boolean_or_false(
    value: Option<&Value>,
    path: &str,
    action: &str,
) -> Result<bool, ReplyError> {
    match value {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(flag)) => Ok(*flag),
        Some(_) => Err(ReplyError::new(format!("{action}失败:{path} 不是布尔值"))),
    }
}

/// A boolean; missing or `null` stays `None`, a wrong type returns an error.
pub fn boolean_or_null(
    value: Option<&Value>,
    path: &str,
    action: &str,
) -> Result<Option<bool>, ReplyError> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(flag)) => Ok(Some(*flag)),
        Some(_) => Err(ReplyError::new(format!("{action}失败:{path} 不是布尔值"))),
    }
}

/// An integer `[x, y]` cell; missing or `null` stays `None`.
pub fn cell_or_null(
    value: Option<&Value>,
    path: &str,
    action: &str,
) -> Result<Option<Cell>, ReplyError> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(raw) => cell_of(raw, path, action).map(Some),
    }
}

/// Parses an integer `[x, y]` (or `[x, y, ...]`) cell; ignores extra trailing elements.
pub fn cell_of(value: &Value, path: &str, action: &str) -> Result<Cell, ReplyError> {
    let Some(items) = value.as_array() else {
        return Err(ReplyError::new(format!("{action}失败:{path} 不是 [x, y]")));
    };
    if items.len() < 2 {
        return Err(ReplyError::new(format!("{action}失败:{path} 不是 [x, y]")));
    }
    let Some(x) = items[0].as_number().and_then(number_as_i64) else {
        return Err(ReplyError::new(format!("{action}失败:{path} 不是 [x, y]")));
    };
    let Some(y) = items[1].as_number().and_then(number_as_i64) else {
        return Err(ReplyError::new(format!("{action}失败:{path} 不是 [x, y]")));
    };
    Ok([x, y])
}

/// A floating-point `[x, y]` point; missing or `null` stays `None`.
pub fn point_or_null(
    value: Option<&Value>,
    path: &str,
    action: &str,
) -> Result<Option<Point>, ReplyError> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(raw) => point_of(raw, path, action).map(Some),
    }
}

/// Parses a finite floating-point `[x, y]` (or `[x, y, ...]`) point; ignores extra trailing
/// elements (e.g. `z`).
pub fn point_of(value: &Value, path: &str, action: &str) -> Result<Point, ReplyError> {
    let Some(items) = value.as_array() else {
        return Err(ReplyError::new(format!("{action}失败:{path} 不是 [x, y]")));
    };
    if items.len() < 2 {
        return Err(ReplyError::new(format!("{action}失败:{path} 不是 [x, y]")));
    }
    let Some(x) = items[0].as_f64().filter(|v| v.is_finite()) else {
        return Err(ReplyError::new(format!("{action}失败:{path} 不是 [x, y]")));
    };
    let Some(y) = items[1].as_f64().filter(|v| v.is_finite()) else {
        return Err(ReplyError::new(format!("{action}失败:{path} 不是 [x, y]")));
    };
    Ok([x, y])
}

/// A list; missing or `null` is empty, a wrong type returns an error. Elements are checked by the
/// caller.
pub fn list_or_empty<'a>(
    value: Option<&'a Value>,
    path: &str,
    action: &str,
) -> Result<&'a [Value], ReplyError> {
    match value {
        None | Some(Value::Null) => Ok(&[]),
        Some(Value::Array(items)) => Ok(items.as_slice()),
        Some(_) => Err(ReplyError::new(format!("{action}失败:{path} 不是数组"))),
    }
}

/// A list where "not sent / unreadable" is meaningful: missing and `null` stay `None`.
pub fn list_or_null<'a>(
    value: Option<&'a Value>,
    path: &str,
    action: &str,
) -> Result<Option<&'a [Value]>, ReplyError> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(items)) => Ok(Some(items.as_slice())),
        Some(_) => Err(ReplyError::new(format!("{action}失败:{path} 不是数组"))),
    }
}

/// Integer numbers that the bridge may report as `null` (e.g. a missing spell slot id).
pub fn nullable_numbers_or_empty(
    value: Option<&Value>,
    path: &str,
    action: &str,
) -> Result<Vec<Option<i64>>, ReplyError> {
    let items = list_or_empty(value, path, action)?;
    let mut out = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        out.push(int_or_null(
            Some(item),
            &format!("{path}[{index}]"),
            action,
        )?);
    }
    Ok(out)
}

/// Strings in draw order; missing or `null` is empty, a non-string element returns an error.
pub fn strings_or_empty(
    value: Option<&Value>,
    path: &str,
    action: &str,
) -> Result<Vec<String>, ReplyError> {
    let items = list_or_empty(value, path, action)?;
    let mut out = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let Some(text) = item.as_str() else {
            return Err(ReplyError::new(format!(
                "{action}失败:{path}[{index}] 不是字符串"
            )));
        };
        out.push(text.to_owned());
    }
    Ok(out)
}

/// Display names in draw order, each with its icon tags removed.
pub fn names_or_empty(
    value: Option<&Value>,
    path: &str,
    action: &str,
) -> Result<Vec<String>, ReplyError> {
    Ok(strings_or_empty(value, path, action)?
        .into_iter()
        .map(|text| clean_name(&text))
        .collect())
}
