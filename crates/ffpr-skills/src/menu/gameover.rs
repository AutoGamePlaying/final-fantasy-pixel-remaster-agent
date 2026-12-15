//! The game-over prompts FF5 opens after a wipe or the escape countdown running out. The user's
//! 11-10 rule: never load the automatic save; go back to the title and load slot 20. Every key is
//! checked against the typed reading first (prompt + cursor, then the title's commands, then the
//! save list's highlighted slot), so a wrong cursor stops the flow instead of pressing blindly.
//! An older bridge without the `gameover` field does nothing at all.
//!
//! The title menu is read through the io layer's typed `title` reply, so every command and cursor
//! reading is checked before the next key.
//!
//! Corresponds to TypeScript `src/skills/menu/gameover.ts` (`docs/migration-plan.md` §6 M5).

use ffpr_io::client::KeysOptions;
use ffpr_io::replies::{Gameover, GameoverPrompt, Title};
use ffpr_io::types::GameIO;
use tokio_util::sync::CancellationToken;

use super::context::{MenuContext, MenuError, menu_context, press};
use super::format::show;
use super::save::{move_to_slot, save_ui};
use super::slots::{SAVE_SLOT, highlighted_slot};

const STORY_TIMEOUT_MS: f64 = 120_000.0;
const KEY_GAP_MS: u64 = 250;

/// Read `sample.gameover`; `None` on an older bridge (no field) or a failed read.
pub async fn read_gameover(
    io: &dyn GameIO,
    cancel: &CancellationToken,
) -> Result<Option<Gameover>, MenuError> {
    let context = menu_context(io, cancel);
    Ok(context.sample().await?.gameover)
}

/// The line a failure reports: what the popup actually says now.
fn describe(state: Option<&Gameover>) -> String {
    let Some(state) = state else {
        return "读不到 gameover".to_owned();
    };
    if !state.open {
        return "弹窗已经关了".to_owned();
    }
    let prompt = match state.prompt {
        Some(GameoverPrompt::Continue) => "要从最新的保存数据开始吗".to_owned(),
        Some(GameoverPrompt::ToTitle) => "返回标题画面".to_owned(),
        None => match state.state.as_deref() {
            None => "prompt 读不到".to_owned(),
            Some(kind) => format!("这个弹窗类型还没核对({kind})"),
        },
    };
    let cursor = match state.cursor {
        None => "读不到".to_owned(),
        Some(value) => value.to_string(),
    };
    format!("{prompt}，光标 {cursor}")
}

async fn press_game<S: AsRef<str>>(
    context: &MenuContext<'_>,
    keys: &[S],
    gap: u64,
) -> Result<(), MenuError> {
    press(
        context,
        keys,
        KeysOptions {
            gap: Some(gap),
            via: Some("game".to_owned()),
        },
    )
    .await
}

/// Move the game-over cursor to `target`, reading the popup before every key and after it. A
/// changed prompt or a cursor that does not land where asked is a stop, never a blind Enter.
async fn move_cursor(
    context: &MenuContext<'_>,
    before: &Gameover,
    target: i64,
) -> Result<Gameover, MenuError> {
    let mut state = before.clone();
    for _ in 0..6 {
        if state.cursor == Some(target) {
            return Ok(state);
        }
        let Some(cursor) = state.cursor else {
            return Err(MenuError::failed(format!(
                "读不到光标:{};没有按键",
                describe(Some(&state))
            )));
        };
        // 11-10 real device: the two popups lay `是`/`否` (Yes/No) side by side; Right 0→1, Left 1→0.
        let key = if target > cursor { "Right" } else { "Left" };
        press_game(context, &[key], KEY_GAP_MS).await?;
        context.sleep(300).await?;
        let after = match context.sample().await?.gameover {
            Some(next) if next.open => next,
            other => {
                return Err(MenuError::failed(format!(
                    "按键后弹窗变了:{}",
                    describe(other.as_ref())
                )));
            }
        };
        if after.prompt != state.prompt {
            return Err(MenuError::failed(format!(
                "按键后换成了另一个框:{}",
                describe(Some(&after))
            )));
        }
        state = after;
    }
    Err(MenuError::failed(format!(
        "光标没能到第 {target} 项:{}",
        describe(Some(&state))
    )))
}

/// After a confirmed popup, wait until that same prompt is gone instead of pressing again.
async fn wait_after_confirm(
    context: &MenuContext<'_>,
    before: GameoverPrompt,
) -> Result<Gameover, MenuError> {
    let deadline = context.now() + 5_000.0;
    loop {
        let Some(next) = context.sample().await?.gameover else {
            return Err(MenuError::failed("读不到 gameover"));
        };
        if !next.open || next.prompt != Some(before) {
            return Ok(next);
        }
        if context.now() >= deadline {
            return Err(MenuError::failed(format!(
                "按键后还是同一个框:{}",
                describe(Some(&next))
            )));
        }
        context.sleep(300).await?;
    }
}

/// Wait for the title menu, pressing Enter only while both title and game-over are closed.
async fn wait_title(context: &MenuContext<'_>, deadline: f64) -> Result<Title, MenuError> {
    loop {
        let Some(gameover) = context.sample().await?.gameover else {
            return Err(MenuError::failed("读不到 gameover，不按任何键"));
        };
        if gameover.open {
            return Err(MenuError::failed(format!(
                "标题前又出现了弹窗:{}",
                describe(Some(&gameover))
            )));
        }
        let title = context.title().await?;
        if title.open {
            return Ok(title);
        }
        if context.now() >= deadline {
            return Err(MenuError::failed("等不到标题画面"));
        }
        press_game(context, &["Enter"], 500).await?;
        context.sleep(1_000).await?;
    }
}

fn title_signature(current: &Title) -> String {
    current
        .commands
        .iter()
        .map(|command| {
            format!(
                "{}:{}",
                command.id.as_deref().unwrap_or(""),
                command.name.as_deref().unwrap_or("")
            )
        })
        .collect::<Vec<_>>()
        .join("|")
}

/// Move the title cursor onto LoadGame, checking every command list and cursor reading.
async fn move_to_load_game(context: &MenuContext<'_>, title: &Title) -> Result<Title, MenuError> {
    let target = title.commands.iter().position(|command| {
        let id = command.id.as_deref().unwrap_or("").to_lowercase();
        let name = command.name.as_deref().unwrap_or("");
        id == "loadgame" || name.contains("读取") || name.to_lowercase().contains("load")
    });
    let Some(target) = target else {
        return Err(MenuError::failed(format!(
            "标题里没有 LoadGame:{}",
            show(&title.commands)
        )));
    };
    if title.commands[target].default_color == Some(false) {
        return Err(MenuError::failed("标题的 LoadGame 是灰的，不能读档"));
    }
    let wanted = title_signature(title);
    let target_i64 = target as i64;
    let mut state = title.clone();
    for _ in 0..12 {
        if state.cursor == Some(target_i64) {
            return Ok(state);
        }
        let Some(cursor) = state.cursor else {
            return Err(MenuError::failed(format!(
                "读不到标题光标:{}",
                show(&state)
            )));
        };
        let key = if target_i64 > cursor { "Down" } else { "Up" };
        press_game(context, &[key], KEY_GAP_MS).await?;
        context.sleep(250).await?;
        let after = context.title().await?;
        if !after.open {
            return Err(MenuError::failed(format!(
                "按键后标题关了:{}",
                show(&after)
            )));
        }
        if title_signature(&after) != wanted {
            return Err(MenuError::failed(format!(
                "标题的命令变了:{}",
                show(&after.commands)
            )));
        }
        state = after;
        if state.cursor == Some(target_i64) {
            return Ok(state);
        }
    }
    Err(MenuError::failed(format!(
        "光标没能移到 LoadGame:{}",
        show(&state)
    )))
}

/// The whole recovery: continue popup → `否` (No), return-to-title popup → `是` (Yes), title →
/// LoadGame, save list → slot 20, confirm `是` (Yes), wait for Player. Returns `None` when there
/// is nothing to do (not open, or an older bridge with no `gameover` field).
pub async fn recover_from_gameover(
    io: &dyn GameIO,
    slot: Option<i64>,
    cancel: &CancellationToken,
) -> Result<Option<String>, MenuError> {
    let slot = slot.unwrap_or(SAVE_SLOT);
    if slot != SAVE_SLOT {
        return Err(MenuError::failed(format!(
            "只允许读取 {SAVE_SLOT} 号位,收到的是 {};没有按键",
            show(&slot)
        )));
    }
    let context = menu_context(io, cancel);
    let Some(mut state) = read_gameover(io, cancel).await? else {
        return Ok(None);
    };
    if !state.open {
        return Ok(None);
    }

    for guard in 0..4 {
        let prompt = match state.prompt {
            Some(GameoverPrompt::Continue) => {
                move_cursor(&context, &state, 1).await?;
                press_game(&context, &["Enter"], KEY_GAP_MS).await?;
                GameoverPrompt::Continue
            }
            Some(GameoverPrompt::ToTitle) => {
                move_cursor(&context, &state, 0).await?;
                press_game(&context, &["Enter"], KEY_GAP_MS).await?;
                GameoverPrompt::ToTitle
            }
            None => {
                if let Some(kind) = state.state.as_deref() {
                    // C# recognizes the state but not which question this popup asks
                    // (CommandSelect has never been seen on hardware). Guessing `是` (Yes) could
                    // load the autosave, so stop and say the type.
                    return Err(MenuError::failed(format!(
                        "游戏结束处理停下:这个弹窗类型还没核对({kind});没有按键"
                    )));
                }
                return Err(MenuError::failed(format!(
                    "游戏结束处理停下:{};没有按键",
                    describe(Some(&state))
                )));
            }
        };
        let confirmed = wait_after_confirm(&context, prompt).await?;
        if !confirmed.open {
            break;
        }
        state = confirmed;
        if guard == 3 {
            return Err(MenuError::failed(format!(
                "游戏结束处理停下:弹窗还在:{}",
                describe(Some(&state))
            )));
        }
    }

    let deadline = context.now() + STORY_TIMEOUT_MS;
    let titled = wait_title(&context, deadline).await?;
    move_to_load_game(&context, &titled).await?;
    press_game(&context, &["Enter"], KEY_GAP_MS).await?;

    let opened = save_ui(
        &context,
        |candidate| candidate.open && !candidate.slots.is_empty(),
        Some(10.0),
    )
    .await?;
    if !opened.open {
        return Err(MenuError::failed("游戏结束处理停下:读档列表没有打开"));
    }
    if !opened.slots.contains(&slot) {
        let slots = opened
            .slots
            .iter()
            .map(i64::to_string)
            .collect::<Vec<_>>()
            .join("、");
        return Err(MenuError::failed(format!(
            "游戏结束处理停下:读档列表里没有 {slot} 号位({slots})"
        )));
    }
    if move_to_slot(&context, &opened, slot).await?.is_none() {
        return Err(MenuError::failed(format!(
            "游戏结束处理停下:光标没能移到 {slot} 号位"
        )));
    }
    let checked = context.saveui().await?;
    if !checked.open || highlighted_slot(&checked) != Some(slot) {
        return Err(MenuError::failed(format!(
            "游戏结束处理停下:光标不在 {slot} 号位({})",
            show(&highlighted_slot(&checked))
        )));
    }
    press_game(&context, &["Enter"], KEY_GAP_MS).await?;
    context.sleep(500).await?;
    // The "load this data?" prompt starts on No; Left then Enter is the reference flow.
    press_game(&context, &["Left"], KEY_GAP_MS).await?;
    context.sleep(300).await?;
    press_game(&context, &["Enter"], 600).await?;

    let loading_deadline = context.now() + STORY_TIMEOUT_MS;
    let mut last = "读不到位置".to_owned();
    while context.now() < loading_deadline {
        match context.pos().await {
            Ok(pos) => {
                last = format!("状态 {}", pos.state.as_deref().unwrap_or("读不到"));
                if pos.state.as_deref() == Some("Player") {
                    let where_text = match pos.cell {
                        None => "未知格子".to_owned(),
                        Some([x, y]) => format!("({x},{y})"),
                    };
                    let saves_text = pos
                        .saves
                        .map_or_else(|| "?".to_owned(), |value| value.to_string());
                    let map_text = pos
                        .map
                        .map_or_else(|| "?".to_owned(), |value| value.to_string());
                    return Ok(Some(format!(
                        "游戏结束了(倒计时到点/全灭),已回标题读 {slot} 号位第 {saves_text} 次存档，\
                         现在在地图 {map_text} {where_text}"
                    )));
                }
            }
            Err(error) => {
                last = error.to_string();
            }
        }
        context.sleep(500).await?;
    }
    Err(MenuError::failed(format!(
        "游戏结束处理停下:读档后没有回到地图({last})"
    )))
}
