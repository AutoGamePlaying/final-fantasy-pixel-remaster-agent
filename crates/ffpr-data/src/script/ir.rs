//! Typed script IR for unpacked Pixel Remaster map scripts.
//!
//! Corresponds to `src/data/script/ir.ts` (`docs/migration-plan.md` §3 and §6 M2b): the data-layer
//! boundary where untyped JSON becomes checked segments, instructions, and operands.

use std::fmt;
use std::sync::Arc;

use serde::de::{self, Visitor};
use serde::ser::SerializeSeq;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

use super::files::ScriptJson;

/// Fallback script name when the JSON omits `Name` or leaves it empty.
pub const DEFAULT_SCRIPT_NAME: &str = "未命名脚本";

/// Error returned when a raw script JSON fails schema or bounds validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptParseError(String);

impl ScriptParseError {
    /// Creates a new parse error with a user-facing Chinese diagnostic message.
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }

    /// Returns the diagnostic message.
    pub fn message(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ScriptParseError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for ScriptParseError {}

/// Numeric script instruction type (`1` or `2`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum InstructionType {
    Type1 = 1,
    Type2 = 2,
}

impl InstructionType {
    /// Returns the numeric representation (`1` or `2`).
    pub const fn as_u8(self) -> u8 {
        self as u8
    }
}

impl Serialize for InstructionType {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u8(self.as_u8())
    }
}

impl<'de> Deserialize<'de> for InstructionType {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct InstructionTypeVisitor;

        impl Visitor<'_> for InstructionTypeVisitor {
            type Value = InstructionType;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("instruction type 1 or 2")
            }

            fn visit_u64<E: de::Error>(self, value: u64) -> Result<Self::Value, E> {
                match value {
                    1 => Ok(InstructionType::Type1),
                    2 => Ok(InstructionType::Type2),
                    other => Err(E::custom(format!("invalid instruction type: {other}"))),
                }
            }

            fn visit_i64<E: de::Error>(self, value: i64) -> Result<Self::Value, E> {
                match value {
                    1 => Ok(InstructionType::Type1),
                    2 => Ok(InstructionType::Type2),
                    other => Err(E::custom(format!("invalid instruction type: {other}"))),
                }
            }

            fn visit_f64<E: de::Error>(self, value: f64) -> Result<Self::Value, E> {
                if value == 1.0 {
                    Ok(InstructionType::Type1)
                } else if value == 2.0 {
                    Ok(InstructionType::Type2)
                } else {
                    Err(E::custom(format!("invalid instruction type: {value}")))
                }
            }
        }

        deserializer.deserialize_any(InstructionTypeVisitor)
    }
}

/// Contiguous slice of instructions forming one named entry segment.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptSegment {
    pub label: String,
    pub entry_point: usize,
    pub count: usize,
}

/// Typed operand lists attached to one script instruction.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptOperands {
    pub i_values: Vec<i64>,
    #[serde(serialize_with = "serialize_js_f64_vec")]
    pub r_values: Vec<f64>,
    pub s_values: Vec<String>,
}

/// One validated script instruction with its zero-based index in the script.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptInstruction {
    pub index: usize,
    pub label: String,
    pub mnemonic: String,
    #[serde(rename = "type")]
    pub instruction_type: InstructionType,
    pub comment: String,
    pub operands: ScriptOperands,
}

/// Validated script IR with segments and indexed instructions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Script {
    pub name: String,
    pub segments: Vec<ScriptSegment>,
    pub instructions: Vec<ScriptInstruction>,
}

struct RawSegment {
    label: String,
    entry_point: f64,
    count: f64,
}

/// Input accepted by [`parse_script`]: either a materialized [`serde_json::Value`] or a compact
/// [`ScriptJson`] document.
pub trait ScriptJsonSource {
    fn parse_script_with_fallback(
        &self,
        fallback_name: Option<&str>,
    ) -> Result<Script, ScriptParseError>;
}

impl ScriptJsonSource for Value {
    fn parse_script_with_fallback(
        &self,
        fallback_name: Option<&str>,
    ) -> Result<Script, ScriptParseError> {
        parse_script_value(self, fallback_name)
    }
}

impl ScriptJsonSource for Arc<Value> {
    fn parse_script_with_fallback(
        &self,
        fallback_name: Option<&str>,
    ) -> Result<Script, ScriptParseError> {
        parse_script_value(self, fallback_name)
    }
}

impl ScriptJsonSource for ScriptJson {
    fn parse_script_with_fallback(
        &self,
        fallback_name: Option<&str>,
    ) -> Result<Script, ScriptParseError> {
        let fallback = fallback_name.unwrap_or(DEFAULT_SCRIPT_NAME);
        let value = self.to_value().map_err(|source| {
            ScriptParseError::new(format!("脚本 {fallback} 的 JSON 解析失败：{source}"))
        })?;
        parse_script_value(&value, fallback_name)
    }
}

impl<T: ScriptJsonSource + ?Sized> ScriptJsonSource for &T {
    fn parse_script_with_fallback(
        &self,
        fallback_name: Option<&str>,
    ) -> Result<Script, ScriptParseError> {
        (**self).parse_script_with_fallback(fallback_name)
    }
}

/// Validates and parses an unpacked script JSON object into [`Script`].
pub fn parse_script<V: ScriptJsonSource + ?Sized>(
    value: &V,
    fallback_name: Option<&str>,
) -> Result<Script, ScriptParseError> {
    value.parse_script_with_fallback(fallback_name)
}

fn parse_script_value(
    value: &Value,
    fallback_name: Option<&str>,
) -> Result<Script, ScriptParseError> {
    let fallback = fallback_name.unwrap_or(DEFAULT_SCRIPT_NAME);
    let Some(record) = value.as_object() else {
        return Err(ScriptParseError::new(format!(
            "脚本 {fallback} 格式错误：顶层必须是对象"
        )));
    };
    let name = optional_string(record.get("Name"), fallback, "Name")?
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| fallback.to_owned());
    let context = format!("脚本 {name}");

    let raw_segments = match record.get("Segments") {
        None | Some(Value::Null) => &[][..],
        Some(Value::Array(items)) => items.as_slice(),
        Some(_) => {
            return Err(ScriptParseError::new(format!(
                "{context} 格式错误：Segments 必须是数组或空值"
            )));
        }
    };
    let raw_mnemonics = match record.get("Mnemonics") {
        None | Some(Value::Null) => &[][..],
        Some(Value::Array(items)) => items.as_slice(),
        Some(_) => {
            return Err(ScriptParseError::new(format!(
                "{context} 格式错误：Mnemonics 必须是数组或空值"
            )));
        }
    };

    let mut parsed_segments = Vec::with_capacity(raw_segments.len());
    for (index, segment) in raw_segments.iter().enumerate() {
        parsed_segments.push(parse_segment(segment, &name, index)?);
    }

    let mut instructions = Vec::with_capacity(raw_mnemonics.len());
    for (index, instruction) in raw_mnemonics.iter().enumerate() {
        instructions.push(parse_instruction(instruction, &name, index)?);
    }

    let mut segments = Vec::with_capacity(parsed_segments.len());
    for raw in parsed_segments {
        if !is_non_negative_js_integer(raw.entry_point) {
            return Err(ScriptParseError::new(format!(
                "{context} 段 {} 格式错误：EntryPoint 必须是非负整数",
                raw.label
            )));
        }
        if !is_non_negative_js_integer(raw.count) {
            return Err(ScriptParseError::new(format!(
                "{context} 段 {} 格式错误：Count 必须是非负整数",
                raw.label
            )));
        }
        let end = raw.entry_point + raw.count;
        if end > instructions.len() as f64 {
            return Err(ScriptParseError::new(format!(
                "{context} 段 {} 格式错误：范围 {}..{} 超出 {} 条指令",
                raw.label,
                format_js_integer(raw.entry_point),
                format_js_integer(end),
                instructions.len()
            )));
        }
        segments.push(ScriptSegment {
            label: raw.label,
            entry_point: raw.entry_point as usize,
            count: raw.count as usize,
        });
    }

    Ok(Script {
        name,
        segments,
        instructions,
    })
}

/// The script entry a caller runs first: the `Main` segment, else the first segment entry, else 0.
pub fn main_entry_point(script: &Script) -> usize {
    script
        .segments
        .iter()
        .find(|segment| segment.label.eq_ignore_ascii_case("main"))
        .or_else(|| script.segments.first())
        .map_or(0, |segment| segment.entry_point)
}

/// Returns the `index`-th integer operand if present.
pub fn integer_operand(instruction: &ScriptInstruction, index: usize) -> Option<i64> {
    instruction.operands.i_values.get(index).copied()
}

/// Returns the `index`-th real operand if present.
pub fn real_operand(instruction: &ScriptInstruction, index: usize) -> Option<f64> {
    instruction.operands.r_values.get(index).copied()
}

/// Returns the `index`-th string operand if present.
pub fn string_operand(instruction: &ScriptInstruction, index: usize) -> Option<&str> {
    instruction.operands.s_values.get(index).map(String::as_str)
}

fn parse_segment(
    value: &Value,
    script_name: &str,
    index: usize,
) -> Result<RawSegment, ScriptParseError> {
    let context = format!("脚本 {script_name} 的第 {index} 个段");
    let Some(record) = value.as_object() else {
        return Err(ScriptParseError::new(format!(
            "{context} 格式错误：必须是对象"
        )));
    };
    Ok(RawSegment {
        label: optional_string(record.get("Label"), &context, "Label")?.unwrap_or_default(),
        entry_point: required_number(record.get("EntryPoint"), &context, "EntryPoint")?,
        count: required_number(record.get("Count"), &context, "Count")?,
    })
}

fn parse_instruction(
    value: &Value,
    script_name: &str,
    index: usize,
) -> Result<ScriptInstruction, ScriptParseError> {
    let context = format!("脚本 {script_name} 的第 {index} 条指令");
    let Some(record) = value.as_object() else {
        return Err(ScriptParseError::new(format!(
            "{context} 格式错误：必须是对象"
        )));
    };
    let mnemonic = optional_string(record.get("mnemonic"), &context, "mnemonic")?;
    let Some(mnemonic) = mnemonic.filter(|text| !text.is_empty()) else {
        return Err(ScriptParseError::new(format!(
            "{context} 格式错误：mnemonic 必须是非空字符串"
        )));
    };
    let instruction_type = match record.get("type").and_then(Value::as_f64) {
        Some(1.0) => InstructionType::Type1,
        Some(2.0) => InstructionType::Type2,
        _ => {
            return Err(ScriptParseError::new(format!(
                "{context}（{mnemonic}）格式错误：type 只能是 1 或 2"
            )));
        }
    };
    let operands_record = match record.get("operands") {
        None | Some(Value::Null) => None,
        Some(Value::Object(map)) => Some(map),
        Some(_) => {
            return Err(ScriptParseError::new(format!(
                "{context}（{mnemonic}）的 operands 必须是对象或空值"
            )));
        }
    };

    let label = optional_string(record.get("label"), &context, "label")?.unwrap_or_default();
    let comment = optional_string(record.get("comment"), &context, "comment")?.unwrap_or_default();
    let i_values = integer_array(
        operands_record.and_then(|map| map.get("iValues")),
        &context,
        "iValues",
    )?;
    let r_values = real_array(
        operands_record.and_then(|map| map.get("rValues")),
        &context,
        "rValues",
    )?;
    let s_values = string_array(
        operands_record.and_then(|map| map.get("sValues")),
        &context,
        "sValues",
    )?;

    Ok(ScriptInstruction {
        index,
        label,
        mnemonic,
        instruction_type,
        comment,
        operands: ScriptOperands {
            i_values,
            r_values,
            s_values,
        },
    })
}

fn optional_string(
    value: Option<&Value>,
    context: &str,
    field: &str,
) -> Result<Option<String>, ScriptParseError> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(ScriptParseError::new(format!(
            "{context} 的 {field} 必须是字符串"
        ))),
    }
}

fn required_number(
    value: Option<&Value>,
    context: &str,
    field: &str,
) -> Result<f64, ScriptParseError> {
    match value.and_then(Value::as_f64) {
        Some(number) if number.is_finite() => Ok(normalize_zero(number)),
        _ => Err(ScriptParseError::new(format!(
            "{context} 的 {field} 必须是有限数字"
        ))),
    }
}

fn required_integer(
    value: Option<&Value>,
    context: &str,
    field: &str,
) -> Result<i64, ScriptParseError> {
    let Some(Value::Number(number)) = value else {
        return Err(ScriptParseError::new(format!(
            "{context} 的 {field} 必须是有限数字"
        )));
    };
    if let Some(integer) = number.as_i64() {
        return Ok(integer);
    }
    if let Some(unsigned) = number.as_u64()
        && let Ok(integer) = i64::try_from(unsigned)
    {
        return Ok(integer);
    }
    if let Some(float) = number.as_f64()
        && float.is_finite()
        && float.fract() == 0.0
        && float >= (i64::MIN as f64)
        && float < (i64::MAX as f64)
    {
        return Ok(float as i64);
    }
    Err(ScriptParseError::new(format!(
        "{context} 的 {field} 必须是整数"
    )))
}

fn integer_array(
    value: Option<&Value>,
    context: &str,
    field: &str,
) -> Result<Vec<i64>, ScriptParseError> {
    let items = match value {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(items)) => items,
        Some(_) => {
            return Err(ScriptParseError::new(format!(
                "{context} 的 operands.{field} 必须是数组"
            )));
        }
    };
    let item_context = format!("{context} 的 operands.{field}");
    let mut result = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let index_str = index.to_string();
        result.push(required_integer(Some(item), &item_context, &index_str)?);
    }
    Ok(result)
}

fn real_array(
    value: Option<&Value>,
    context: &str,
    field: &str,
) -> Result<Vec<f64>, ScriptParseError> {
    let items = match value {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(items)) => items,
        Some(_) => {
            return Err(ScriptParseError::new(format!(
                "{context} 的 operands.{field} 必须是数组"
            )));
        }
    };
    let item_context = format!("{context} 的 operands.{field}");
    let mut result = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let index_str = index.to_string();
        result.push(required_number(Some(item), &item_context, &index_str)?);
    }
    Ok(result)
}

fn string_array(
    value: Option<&Value>,
    context: &str,
    field: &str,
) -> Result<Vec<String>, ScriptParseError> {
    let items = match value {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(items)) => items,
        Some(_) => {
            return Err(ScriptParseError::new(format!(
                "{context} 的 operands.{field} 必须是数组"
            )));
        }
    };
    let mut result = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let Some(text) = item.as_str() else {
            return Err(ScriptParseError::new(format!(
                "{context} 的 operands.{field}[{index}] 必须是字符串"
            )));
        };
        result.push(text.to_owned());
    }
    Ok(result)
}

fn normalize_zero(value: f64) -> f64 {
    if value == 0.0 { 0.0 } else { value }
}

fn is_non_negative_js_integer(value: f64) -> bool {
    value.is_finite() && value.fract() == 0.0 && value >= 0.0
}

fn format_js_integer(value: f64) -> String {
    if let Some(integer) = js_f64_as_i64(value) {
        integer.to_string()
    } else {
        format!("{value}")
    }
}

/// Converts a finite whole `f64` within JS safe-integer bounds into `i64` so JSON serialization
/// omits a trailing `.0` and normalizes `-0.0` to `0`.
pub(crate) fn js_f64_as_i64(value: f64) -> Option<i64> {
    if !value.is_finite() {
        return None;
    }
    if value == 0.0 {
        return Some(0);
    }
    const MAX_SAFE_INT: f64 = 9_007_199_254_740_991.0;
    if value.fract() == 0.0 && (-MAX_SAFE_INT..=MAX_SAFE_INT).contains(&value) {
        Some(value as i64)
    } else {
        None
    }
}

/// Serializes an `f64` using integer formatting when whole, matching JS `JSON.stringify`.
pub(crate) fn serialize_js_f64<S: Serializer>(
    value: &f64,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    if let Some(integer) = js_f64_as_i64(*value) {
        serializer.serialize_i64(integer)
    } else {
        serializer.serialize_f64(*value)
    }
}

/// Serializes an `Option<f64>` using integer formatting when whole, matching JS `JSON.stringify`.
pub(crate) fn serialize_js_f64_option<S: Serializer>(
    value: &Option<f64>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match value {
        Some(number) => serialize_js_f64(number, serializer),
        None => serializer.serialize_none(),
    }
}

/// Serializes a slice of `f64` using integer formatting for whole numbers.
pub(crate) fn serialize_js_f64_vec<S: Serializer>(
    values: &[f64],
    serializer: S,
) -> Result<S::Ok, S::Error> {
    let mut seq = serializer.serialize_seq(Some(values.len()))?;
    for value in values {
        if let Some(integer) = js_f64_as_i64(*value) {
            seq.serialize_element(&integer)?;
        } else {
            seq.serialize_element(value)?;
        }
    }
    seq.end()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{ScriptOperands, parse_script};
    use crate::script::test_support::fixture_script;

    #[test]
    fn ir_narrows_segments_instructions_and_three_operand_kinds() {
        let script = fixture_script("linear");
        assert_eq!(script.name, "sc_spec_linear");
        assert_eq!(script.segments.first().map(|s| s.count), Some(14));
        assert_eq!(
            script.instructions.get(1).map(|i| i.mnemonic.as_str()),
            Some("SetFlag")
        );
        assert_eq!(
            script
                .instructions
                .get(3)
                .map(|i| i.operands.s_values.as_slice()),
            Some(
                &[
                    "MapLocalVariable".to_owned(),
                    "←".to_owned(),
                    "imm".to_owned()
                ][..]
            )
        );
    }

    #[test]
    fn ir_error_identifies_script_and_instruction_index() {
        let invalid = json!({
            "Name": "sc_spec_bad",
            "Segments": [],
            "Mnemonics": [
                {
                    "mnemonic": "Branch",
                    "type": 1,
                    "operands": { "iValues": ["not-a-number"], "rValues": [], "sValues": [] }
                }
            ]
        });
        let error = parse_script(&invalid, None).expect_err("invalid iValues must fail");
        let message = error.to_string();
        assert!(
            message.contains("脚本 sc_spec_bad 的第 0 条指令")
                && message.contains("operands.iValues"),
            "unexpected error message: {message}"
        );
    }

    #[test]
    fn ir_accepts_null_variants_for_empty_operand_scripts() {
        let script = parse_script(
            &json!({
                "Name": "sc_spec_empty_operands",
                "Segments": null,
                "Mnemonics": null
            }),
            None,
        )
        .expect("null Segments/Mnemonics should succeed");
        assert!(script.segments.is_empty());
        assert!(script.instructions.is_empty());

        let exit = parse_script(
            &json!({
                "Name": "sc_spec_null_operands",
                "Segments": [{ "Label": "Main", "EntryPoint": 0, "Count": 1 }],
                "Mnemonics": [{ "mnemonic": "Exit", "type": 1, "operands": null }]
            }),
            None,
        )
        .expect("null operands should succeed");
        assert_eq!(
            exit.instructions.first().map(|i| &i.operands),
            Some(&ScriptOperands::default())
        );
    }

    #[test]
    fn ir_rejects_segments_extending_past_instruction_array() {
        let invalid = json!({
            "Name": "sc_spec_bad_segment",
            "Segments": [{ "Label": "Main", "EntryPoint": 0, "Count": 2 }],
            "Mnemonics": []
        });
        let error = parse_script(&invalid, None).expect_err("out-of-bounds segment must fail");
        let message = error.to_string();
        assert!(
            message.contains("脚本 sc_spec_bad_segment 段 Main")
                && message.contains("超出 0 条指令"),
            "unexpected error message: {message}"
        );
    }
}
