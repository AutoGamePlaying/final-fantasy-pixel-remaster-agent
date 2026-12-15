//! The two pieces every menu skill needs: typed bridge reads and the `GameIO` clock/cancellation
//! handle. All bridge replies are narrowed exclusively through `ffpr_io::replies`
//! (`docs/migration-plan.md` §3, task M5); no skill parses a raw reply itself.
//!
//! Corresponds to TypeScript `src/skills/menu/context.ts`.

use ffpr_io::client::KeysOptions;
use ffpr_io::replies::{
    ActionResult, BattleMenu, Gameover, Items, KeysReply, LeaveResult, Menu, Position, ReplyError,
    Sample, SaveUi, Shop, Title, WalkResult, parse_battle_menu, parse_gameover, parse_hold,
    parse_items, parse_keys, parse_leave, parse_menu, parse_pos, parse_sample, parse_save_ui,
    parse_shop, parse_stop, parse_title, parse_walk_result,
};
use ffpr_io::types::{Fields, GameIO, GameIoError};
use serde_json::{Map, Value, json};
use thiserror::Error;
use tokio_util::sync::CancellationToken;

/// Failure returned by any menu skill: transport error, reply shape error, or a Chinese failure
/// message explaining which guard or step stopped.
#[derive(Debug, Error)]
pub enum MenuError {
    #[error(transparent)]
    Io(#[from] GameIoError),
    #[error(transparent)]
    Reply(#[from] ReplyError),
    #[error("{0}")]
    Failed(String),
}

impl MenuError {
    pub fn failed(message: impl Into<String>) -> Self {
        Self::Failed(message.into())
    }
}

/// Shared execution context passed between menu skill helpers: borrows a `GameIO` and its
/// cancellation token, and exposes typed bridge ops parsed with `ffpr_io::replies`.
#[derive(Clone, Copy)]
pub struct MenuContext<'a> {
    pub io: &'a dyn GameIO,
    pub cancel: &'a CancellationToken,
}

/// Creates a `MenuContext` borrowing `io` and `cancel`.
pub fn menu_context<'a>(io: &'a dyn GameIO, cancel: &'a CancellationToken) -> MenuContext<'a> {
    MenuContext { io, cancel }
}

impl MenuContext<'_> {
    async fn send_raw(
        &self,
        op: &str,
        fields: Option<Fields>,
        wait_ms: Option<u64>,
    ) -> Result<Value, MenuError> {
        let reply = self.io.send(op, fields, wait_ms, self.cancel).await?;
        Ok(Value::Object(reply))
    }

    async fn query_raw(&self, query: &str) -> Result<Value, MenuError> {
        let reply = self.io.query(query, None, self.cancel).await?;
        Ok(Value::Object(reply))
    }

    /// Sleeps using `GameIO::sleep`, honouring the fake clock and cancellation token.
    pub async fn sleep(&self, ms: u64) -> Result<(), MenuError> {
        self.io.sleep(ms, self.cancel).await?;
        Ok(())
    }

    /// Reads the monotonic clock from `GameIO::now` in milliseconds.
    pub fn now(&self) -> f64 {
        self.io.now()
    }

    pub async fn pos(&self) -> Result<Position, MenuError> {
        Ok(parse_pos(&self.send_raw("pos", None, None).await?)?)
    }

    pub async fn keys<S: AsRef<str>>(
        &self,
        keys: &[S],
        options: KeysOptions,
    ) -> Result<KeysReply, MenuError> {
        let list: Vec<&str> = keys.iter().map(AsRef::as_ref).collect();
        let mut fields = Map::new();
        fields.insert("keys".to_owned(), json!(list));
        fields.insert("gap".to_owned(), json!(options.gap.unwrap_or(120)));
        if let Some(via) = options.via {
            fields.insert("via".to_owned(), json!(via));
        }
        Ok(parse_keys(
            &self.send_raw("keys", Some(fields), None).await?,
        )?)
    }

    pub async fn hold(
        &self,
        key: &str,
        down: bool,
        ms: Option<u64>,
    ) -> Result<ActionResult, MenuError> {
        let fields = Map::from_iter([
            ("key".to_owned(), json!(key)),
            ("down".to_owned(), json!(down)),
            ("ms".to_owned(), json!(ms.unwrap_or(2500))),
        ]);
        Ok(parse_hold(
            &self.send_raw("hold", Some(fields), None).await?,
        )?)
    }

    pub async fn stop(&self) -> Result<ActionResult, MenuError> {
        Ok(parse_stop(
            &self.send_raw("stop", Some(Map::new()), None).await?,
        )?)
    }

    pub async fn wait(
        &self,
        timeout: Option<u64>,
        wait_ms: Option<u64>,
    ) -> Result<WalkResult, MenuError> {
        let fields = Map::from_iter([("timeout".to_owned(), json!(timeout.unwrap_or(30_000)))]);
        Ok(parse_walk_result(
            &self.send_raw("wait", Some(fields), wait_ms).await?,
        )?)
    }

    pub async fn leave(&self) -> Result<LeaveResult, MenuError> {
        Ok(parse_leave(
            &self
                .send_raw("leave", Some(Map::new()), Some(30_000))
                .await?,
        )?)
    }

    pub async fn sample(&self) -> Result<Sample, MenuError> {
        Ok(parse_sample(&self.query_raw("sample").await?)?)
    }

    pub async fn items(&self) -> Result<Items, MenuError> {
        Ok(parse_items(&self.query_raw("items").await?)?)
    }

    pub async fn menu(&self) -> Result<Menu, MenuError> {
        Ok(parse_menu(&self.query_raw("menu").await?)?)
    }

    pub async fn saveui(&self) -> Result<SaveUi, MenuError> {
        Ok(parse_save_ui(&self.query_raw("saveui").await?)?)
    }

    pub async fn shop(&self) -> Result<Shop, MenuError> {
        Ok(parse_shop(&self.query_raw("shop").await?)?)
    }

    pub async fn title(&self) -> Result<Title, MenuError> {
        Ok(parse_title(&self.query_raw("title").await?)?)
    }

    pub async fn gameover(&self) -> Result<Gameover, MenuError> {
        Ok(parse_gameover(&self.query_raw("gameover").await?)?)
    }

    pub async fn battlemenu(&self) -> Result<BattleMenu, MenuError> {
        Ok(parse_battle_menu(&self.query_raw("battlemenu").await?)?)
    }
}

/// Press a key sequence and fail when the bridge says it did not happen.
pub async fn press<S: AsRef<str>>(
    context: &MenuContext<'_>,
    keys: &[S],
    options: KeysOptions,
) -> Result<(), MenuError> {
    let reply = context.keys(keys, options).await?;
    if !reply.ok {
        let reason = reply.error.as_deref().unwrap_or("桥插件没有说明原因");
        return Err(MenuError::failed(format!("按键失败:{reason}")));
    }
    Ok(())
}
