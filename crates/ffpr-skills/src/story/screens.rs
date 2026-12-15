//! Screens that interrupt story paging: the first-visit `FieldHelp` overlay and the naming box.
//! They are handled here, once, rather than by menu code or by the io `story` composite.
//!
//! Corresponds to TypeScript `src/skills/story/screens.ts` (`docs/game-split.md` §2.2 and §4).

use ffpr_io::{GameIO, TextInput, TextInputField};
use serde::Serialize;
use tokio_util::sync::CancellationToken;

use super::{StoryError, read_pos, read_text_input, send_keys};

/// Error text returned when three `PadStart` presses still leave `FieldHelp` open.
pub const FIELD_HELP_STUCK: &str =
    "关不掉操作提示:按了 3 次 PadStart 还在 FieldHelp,先手动关掉再试";

/// Outcome of attempting to close the first-visit `FieldHelp` overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FieldHelpResult {
    Absent,
    Closed,
    Stuck,
}

async fn press(
    io: &dyn GameIO,
    keys: &[&str],
    cancel: &CancellationToken,
) -> Result<(), StoryError> {
    let result = send_keys(io, keys, 250, "game", cancel).await?;
    if !result.ok {
        return Err(StoryError::new(format!(
            "剧情按键失败:{}",
            result.error.as_deref().unwrap_or("桥插件没有说明原因")
        )));
    }
    Ok(())
}

/// Closes the first-visit operation hints with `PadStart`. Confirm and cancel do not close it
/// (10-28, FF3); three presses that leave `state` at `FieldHelp` mean it is not that overlay, so
/// the caller stops rather than pressing on.
pub async fn dismiss_field_help(
    io: &dyn GameIO,
    cancel: &CancellationToken,
) -> Result<FieldHelpResult, StoryError> {
    let mut pressed = 0u32;
    loop {
        let pos = read_pos(io, cancel).await?;
        let state = pos.state.as_deref().unwrap_or("");
        if state != "FieldHelp" {
            return Ok(if pressed == 0 {
                FieldHelpResult::Absent
            } else {
                FieldHelpResult::Closed
            });
        }
        if pressed >= 3 {
            return Ok(FieldHelpResult::Stuck);
        }
        press(io, &["PadStart"], cancel).await?;
        pressed += 1;
        io.sleep(400, cancel).await?;
    }
}

fn is_unsupported_text_input(message: &str) -> bool {
    message.contains("unknown_op")
        || message.contains("未知")
        || message.contains("不认识")
        || message.contains("不支持")
}

/// An older bridge answers `unknown_op` for `textinput`. That means "no readable focused field",
/// not that every read error can be ignored.
pub async fn read_optional_text_input(
    io: &dyn GameIO,
    cancel: &CancellationToken,
) -> Result<Option<TextInput>, StoryError> {
    match read_text_input(io, cancel).await {
        Ok(input) => Ok(Some(input)),
        Err(error) if is_unsupported_text_input(&error.to_string()) => Ok(None),
        Err(error) => Err(error),
    }
}

pub(super) fn focused_field_name(field: &TextInputField) -> &str {
    let text = field.text.as_deref().unwrap_or("").trim();
    if !text.is_empty() {
        return text;
    }
    let name = field.name.as_deref().unwrap_or("").trim();
    if !name.is_empty() {
        return name;
    }
    "角色"
}

/// Keeps the focused field's existing text, then accepts the confirmation whose default is yes.
pub async fn confirm_default_name(
    io: &dyn GameIO,
    default_name: &str,
    cancel: &CancellationToken,
) -> Result<String, StoryError> {
    let trimmed = default_name.trim();
    let name = if trimmed.is_empty() {
        "角色"
    } else {
        trimmed
    };
    press(io, &["TextEnter"], cancel).await?;
    io.sleep(300, cancel).await?;
    press(io, &["Enter"], cancel).await?;
    Ok(format!("给 {name} 起名(默认名)"))
}

/// Confirms a focused naming box, or returns `None` when no editable field has focus.
pub async fn name_focused_field(
    io: &dyn GameIO,
    cancel: &CancellationToken,
) -> Result<Option<String>, StoryError> {
    let Some(input) = read_optional_text_input(io, cancel).await? else {
        return Ok(None);
    };
    if !input.open {
        return Ok(None);
    }
    let Some(field) = input.fields.iter().find(|item| item.focused) else {
        return Ok(None);
    };
    let name = focused_field_name(field);
    Ok(Some(confirm_default_name(io, name, cancel).await?))
}

#[cfg(test)]
mod tests {
    use tokio_util::sync::CancellationToken;

    use super::{
        FieldHelpResult, confirm_default_name, dismiss_field_help, name_focused_field,
        read_optional_text_input,
    };
    use crate::testing::story::FakeStoryIO;

    #[tokio::test]
    async fn dismiss_field_help_reports_absent_closed_and_stuck() {
        let cancel = CancellationToken::new();

        let absent = FakeStoryIO::new();
        assert_eq!(
            dismiss_field_help(&absent, &cancel).await.expect("absent"),
            FieldHelpResult::Absent
        );
        assert!(absent.keys().is_empty());

        let closed = FakeStoryIO::new();
        closed.edit(|s| {
            s.state = Some("FieldHelp".to_owned());
        });
        assert_eq!(
            dismiss_field_help(&closed, &cancel).await.expect("closed"),
            FieldHelpResult::Closed
        );
        assert_eq!(closed.keys(), vec![vec!["PadStart".to_owned()]]);

        let stuck = FakeStoryIO::new();
        stuck.edit(|s| {
            s.state = Some("FieldHelp".to_owned());
            s.field_help_closes = false;
        });
        assert_eq!(
            dismiss_field_help(&stuck, &cancel).await.expect("stuck"),
            FieldHelpResult::Stuck
        );
        assert_eq!(stuck.keys().len(), 3);
    }

    #[tokio::test]
    async fn name_focused_field_and_optional_text_input_handle_old_bridges_and_defaults() {
        let cancel = CancellationToken::new();

        let old = FakeStoryIO::new();
        old.edit(|s| {
            s.unsupported_text_input = true;
        });
        assert_eq!(
            read_optional_text_input(&old, &cancel)
                .await
                .expect("old bridge"),
            None
        );
        assert_eq!(
            name_focused_field(&old, &cancel)
                .await
                .expect("old bridge naming"),
            None
        );

        let naming = FakeStoryIO::new();
        naming.edit(|s| {
            s.state = Some("Event".to_owned());
            s.text_open = true;
            s.text_text = Some("  ".to_owned());
            s.text_name = Some("  ".to_owned());
        });
        assert_eq!(
            name_focused_field(&naming, &cancel)
                .await
                .expect("default fallback name"),
            Some("给 角色 起名(默认名)".to_owned())
        );

        let direct = FakeStoryIO::new();
        assert_eq!(
            confirm_default_name(&direct, "  角色丙  ", &cancel)
                .await
                .expect("confirm default"),
            "给 角色丙 起名(默认名)"
        );
    }
}
