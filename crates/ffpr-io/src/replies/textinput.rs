//! `query("textinput")`: the naming-box input fields on screen (bridge 0.10.0). Only a real
//! keyboard/`TextEnter` can submit the field; the gamepad's Enter does not type into it.
//!
//! Corresponds to TypeScript `src/io/replies/textinput.ts`.

use serde::Serialize;
use serde_json::Value;

use super::common::{
    ReplyError, boolean_or_false, list_or_empty, name_or_null, record_or_null, reply_member,
    string_or_null,
};

/// One naming-box input field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TextInputField {
    /// Unity GameObject name of the input field.
    pub name: Option<String>,
    /// Current text in the box.
    pub text: Option<String>,
    /// True for the field that receives typing.
    pub focused: bool,
}

/// Reply payload of `query("textinput")`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TextInput {
    /// True when at least one active input field is on screen.
    pub open: bool,
    pub fields: Vec<TextInputField>,
}

const ACTION: &str = "查输入框";

/// Parses a `query("textinput")` reply.
pub fn parse_text_input(reply: &Value) -> Result<TextInput, ReplyError> {
    let member = reply_member(reply, "textinput", ACTION)?;
    let Some(body) = record_or_null(member, "textinput", ACTION)? else {
        return Ok(TextInput {
            open: false,
            fields: Vec::new(),
        });
    };
    let raw_fields = list_or_empty(body.get("fields"), "textinput.fields", ACTION)?;
    let mut fields = Vec::with_capacity(raw_fields.len());
    for (index, item) in raw_fields.iter().enumerate() {
        let path = format!("textinput.fields[{index}]");
        let Some(row) = record_or_null(Some(item), &path, ACTION)? else {
            return Err(ReplyError::new(format!("{ACTION}失败:{path} 不是对象")));
        };
        fields.push(TextInputField {
            name: name_or_null(row.get("name"), &format!("{path}.name"), ACTION)?,
            text: string_or_null(row.get("text"), &format!("{path}.text"), ACTION)?,
            focused: boolean_or_false(row.get("focused"), &format!("{path}.focused"), ACTION)?,
        });
    }
    Ok(TextInput {
        open: boolean_or_false(body.get("open"), "textinput.open", ACTION)?,
        fields,
    })
}
