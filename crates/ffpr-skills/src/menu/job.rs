//! Changing one member's job from the field menu: Job → member → the job's grid cell → `是`
//! (Yes). A job change takes off every piece of equipment, so the strongest equipment is put back
//! on afterwards. Leaves the menu whatever happened.
//!
//! Corresponds to TypeScript `src/skills/menu/job.ts` (`docs/migration-plan.md` §6 M5).

use std::future::Future;

use ffpr_io::client::KeysOptions;
use ffpr_io::replies::{JobCell, JobWindow};
use ffpr_io::types::GameIO;
use tokio_util::sync::CancellationToken;

use super::context::{MenuContext, MenuError, menu_context, press};
use super::cursor::{pick, steer};
use super::equipment::optimize_equipment;
use super::format::show;
use super::menu::{leave_menu, party_state, wait_menu};

/// The game writes `青魔法师` (Blue Mage) while plans/guides may write `青魔导士`.
fn job_alias(name: &str) -> String {
    name.replace("魔导士", "魔法师")
        .replace("魔道士", "魔法师")
        .replace("魔导师", "魔法师")
}

/// Changes `member`'s job to `job` through the field menu, leaves the menu, and re-optimizes
/// equipment for the party.
pub async fn change_job(
    io: &dyn GameIO,
    member: &str,
    job: &str,
    cancel: &CancellationToken,
) -> Result<String, MenuError> {
    let context = menu_context(io, cancel);
    let pos = context.pos().await?;
    if pos.state.as_deref() != Some("Player") {
        return Err(MenuError::failed(format!(
            "现在不能打开菜单(状态 {})",
            show(&pos.state)
        )));
    }
    let party = party_state(&context).await?;
    let names: Vec<String> = party
        .iter()
        .map(|entry| entry.name.clone().unwrap_or_default())
        .collect();
    let Some(who) = pick(&names, member) else {
        let have = names
            .iter()
            .filter(|name| !name.is_empty())
            .cloned()
            .collect::<Vec<_>>()
            .join("、");
        return Err(MenuError::failed(format!(
            "队伍里没有「{member}」,有:{have}"
        )));
    };
    let Some(person) = party.get(who) else {
        return Err(MenuError::failed(format!("读不到第 {who} 名队员")));
    };
    let name = show(&person.name);
    if person.job_name.as_deref() == Some(job) {
        return Err(MenuError::failed(format!("{name} 已经是「{job}」了")));
    }
    let changed_result = change_job_from_menu(&context, who, &name, job).await;
    leave_menu(io, cancel).await?;
    let changed = changed_result?;
    match optimize_equipment(io, cancel).await {
        Ok(_) => Ok(format!("{name} 换成了{changed},已重新装备最强")),
        Err(error) => Ok(format!("{name} 换成了{changed},但重新装备最强失败:{error}")),
    }
}

async fn change_job_from_menu(
    context: &MenuContext<'_>,
    who: usize,
    name: &str,
    job: &str,
) -> Result<String, MenuError> {
    let press_key = |key: &'static str| async move {
        press(
            context,
            &[key],
            KeysOptions {
                gap: Some(120),
                via: None,
            },
        )
        .await
    };

    press(
        context,
        &["Tab"],
        KeysOptions {
            gap: Some(100),
            via: None,
        },
    )
    .await?;
    let mut menu = wait_menu(
        context,
        |value| value.open && !value.commands.is_empty(),
        None,
    )
    .await?;
    let job_command = menu
        .commands
        .iter()
        .position(|command| command.id.as_deref() == Some("Job"));
    let Some(job_command) = job_command else {
        return Err(MenuError::failed(format!(
            "菜单没有打开或没有「职业」:{}",
            show(&menu)
        )));
    };
    if !steer(
        || read_cursor(context, false),
        press_key,
        job_command as i64,
        None,
    )
    .await?
    {
        return Err(MenuError::failed("光标没能移到「职业」"));
    }
    press_key("Enter").await?;
    // The game may ask whose job first, or open the window for the member already chosen.
    menu = wait_menu(
        context,
        |value| value.job.is_some() || value.state.as_deref() == Some("Job"),
        None,
    )
    .await?;
    if menu.job.is_none() {
        if !steer(|| read_cursor(context, true), press_key, who as i64, None).await? {
            return Err(MenuError::failed(format!(
                "没能选中 {name}:{}",
                show(&menu)
            )));
        }
        press_key("Enter").await?;
    }
    // The cells are filled after the window appears; wait for names before picking one.
    menu = wait_menu(
        context,
        |value| value.job.as_ref().is_some_and(|w| !w.jobs.is_empty()),
        None,
    )
    .await?;
    let Some(window) = menu.job.clone() else {
        return Err(MenuError::failed(format!(
            "职业窗口没有打开:{}",
            show(&menu)
        )));
    };
    if let Some(opened) = window.character.as_deref()
        && opened != name
    {
        return Err(MenuError::failed(format!("打开的是 {opened} 的职业窗口")));
    }

    let cells = &window.jobs;
    let job_names: Vec<String> = cells
        .iter()
        .map(|cell| cell.name.clone().unwrap_or_default())
        .collect();
    let found = pick(&job_names, job).or_else(|| {
        let aliased: Vec<String> = job_names.iter().map(|value| job_alias(value)).collect();
        pick(&aliased, &job_alias(job))
    });
    let Some(found) = found else {
        let have = job_names
            .iter()
            .filter(|value| !value.is_empty())
            .cloned()
            .collect::<Vec<_>>()
            .join("、");
        return Err(MenuError::failed(format!(
            "没有「{job}」这个职业,有:{have}"
        )));
    };
    let Some(cell) = cells.get(found) else {
        return Err(MenuError::failed(format!("读不到「{job}」这一格")));
    };
    let target = show(&cell.name);
    if !cell.enabled {
        return Err(MenuError::failed(format!("{target} 还没解锁")));
    }
    if !move_job_grid(context, &window, cell, press_key).await? {
        return Err(MenuError::failed(format!("光标没能移到「{target}」")));
    }
    press_key("Enter").await?;
    menu = wait_menu(
        context,
        |value| {
            value
                .job
                .as_ref()
                .and_then(|w| w.popup.as_ref())
                .is_some_and(|popup| popup.open)
        },
        None,
    )
    .await?;
    let Some(confirmed_window) = menu.job.clone() else {
        return Err(MenuError::failed(format!(
            "没有出现确认弹窗:{}",
            show(&menu)
        )));
    };
    let Some(popup) = confirmed_window.popup.as_ref().filter(|popup| popup.open) else {
        return Err(MenuError::failed(format!(
            "没有出现确认弹窗:{}",
            show(&confirmed_window)
        )));
    };

    // `是` (Yes) is the first command; match by text in case the order changes.
    let command_names: Vec<String> = popup
        .commands
        .iter()
        .map(|command| command.name.clone().unwrap_or_default())
        .collect();
    let yes = pick(&command_names, "是").unwrap_or(0);
    if !steer(|| read_popup_cursor(context), press_key, yes as i64, None).await? {
        return Err(MenuError::failed("弹窗光标没能移到「是」"));
    }
    press_key("Enter").await?;
    // The changing animation runs for a moment; the sample is what the menu reads afterwards.
    let deadline = context.now() + 3000.0;
    loop {
        let after = party_state(context).await?;
        let person = after.get(who);
        let now = person.and_then(|entry| entry.job_name.clone());
        let wanted_id = cell.id;
        let now_id = person.and_then(|entry| entry.job);
        // The id is the sure check; names are a fallback for an older bridge.
        let changed = match (wanted_id, now_id) {
            (Some(w), Some(n)) => n == w,
            _ => now.as_deref() == Some(target.as_str()),
        };
        if changed {
            return Ok(target);
        }
        if context.now() > deadline {
            return Err(MenuError::failed(format!(
                "确认后职业没有变成「{target}」(现在是 {})",
                show(&now)
            )));
        }
        context.sleep(200).await?;
    }
}

/// Walk the job grid row by row, then column by column, until the cursor is on `cell`.
async fn move_job_grid<P, PFut>(
    context: &MenuContext<'_>,
    window: &JobWindow,
    cell: &JobCell,
    mut press_key: P,
) -> Result<bool, MenuError>
where
    P: FnMut(&'static str) -> PFut,
    PFut: Future<Output = Result<(), MenuError>>,
{
    let (Some(mut row), Some(mut col), Some(goal_row), Some(goal_col)) = (
        window.grid_cursor.row,
        window.grid_cursor.col,
        cell.row,
        cell.col,
    ) else {
        return Ok(false);
    };
    for _ in 0..60 {
        if row == goal_row && col == goal_col {
            return Ok(true);
        }
        let key = if row < goal_row {
            "Down"
        } else if row > goal_row {
            "Up"
        } else if col < goal_col {
            "Right"
        } else {
            "Left"
        };
        press_key(key).await?;
        let next = read_job_window(context).await?.grid_cursor;
        let (Some(next_row), Some(next_col)) = (next.row, next.col) else {
            return Ok(false);
        };
        row = next_row;
        col = next_col;
    }
    Ok(false)
}

async fn read_job_window(context: &MenuContext<'_>) -> Result<JobWindow, MenuError> {
    context
        .menu()
        .await?
        .job
        .ok_or_else(|| MenuError::failed("职业窗口没有打开"))
}

async fn read_cursor(context: &MenuContext<'_>, party: bool) -> Result<Option<i64>, MenuError> {
    let menu = context.menu().await?;
    Ok(if party {
        menu.party_cursor
    } else {
        menu.cursor
    })
}

async fn read_popup_cursor(context: &MenuContext<'_>) -> Result<Option<i64>, MenuError> {
    Ok(context
        .menu()
        .await?
        .job
        .and_then(|window| window.popup)
        .and_then(|popup| popup.cursor))
}
