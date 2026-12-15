//! `hello`: the first record of every connection and every game start. It names the bridge
//! plugin, the game and the Unity build.

use serde::Serialize;
use serde_json::Value;

use crate::replies::ReplyError;
use crate::replies::common::{name_or_null, string_or_null};

use super::common::{StreamHeader, event_of, header_of};

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HelloEvent {
    #[serde(flatten)]
    pub header: StreamHeader,
    /// Bridge plugin version (`Plugin.Version`), e.g. "0.14.10".
    pub plugin: Option<String>,
    /// `Application.productName`.
    pub product: Option<String>,
    /// `Application.version`.
    pub game_version: Option<String>,
    /// `Application.unityVersion`.
    pub unity: Option<String>,
}

const ACTION: &str = "解析 hello 事件";

pub fn parse_hello_event(value: &Value) -> Result<HelloEvent, ReplyError> {
    let body = event_of(value, ACTION)?;
    Ok(HelloEvent {
        header: header_of(body, ACTION)?,
        plugin: string_or_null(body.get("plugin"), "hello.plugin", ACTION)?,
        product: name_or_null(body.get("product"), "hello.product", ACTION)?,
        game_version: string_or_null(body.get("gameVersion"), "hello.gameVersion", ACTION)?,
        unity: string_or_null(body.get("unity"), "hello.unity", ACTION)?,
    })
}
