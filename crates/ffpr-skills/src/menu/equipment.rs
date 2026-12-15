//! `最强装备` (Optimize) for every member: field menu → Equipment → member → Strongest. What
//! changed is read from the equipment slots before and after, because a job change takes every
//! piece off and the old flow puts the strongest equipment back on afterwards.
//!
//! Corresponds to TypeScript `src/skills/menu/equipment.ts` (`docs/migration-plan.md` §6 M5).

use ffpr_io::client::KeysOptions;
use ffpr_io::replies::EquipmentWindow;
use ffpr_io::types::GameIO;
use tokio_util::sync::CancellationToken;

use super::context::{MenuContext, MenuError, menu_context, press};
use super::cursor::steer;
use super::format::show;
use super::menu::{leave_menu, party_state, wait_menu};

/// The equipment command id for `最强装备` (Optimize).
pub const STRONGEST: i64 = 1;

/// Opens the field menu, runs `最强装备` for each party member, reports the slot changes, and
/// leaves the menu regardless of outcome.
pub async fn optimize_equipment(
    io: &dyn GameIO,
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
    let result = optimize_from_menu(io, cancel).await;
    leave_menu(io, cancel).await?;
    result
}

async fn optimize_from_menu(
    io: &dyn GameIO,
    cancel: &CancellationToken,
) -> Result<String, MenuError> {
    let context = menu_context(io, cancel);
    let press_key = |key: &'static str| async move {
        press(
            &context,
            &[key],
            KeysOptions {
                gap: Some(120),
                via: None,
            },
        )
        .await
    };

    let party = party_state(&context).await?;
    press(
        &context,
        &["Tab"],
        KeysOptions {
            gap: Some(100),
            via: None,
        },
    )
    .await?;
    let menu = wait_menu(
        &context,
        |value| value.open && !value.commands.is_empty(),
        None,
    )
    .await?;
    let equipment_command = menu
        .commands
        .iter()
        .position(|command| command.id.as_deref() == Some("Equipment"));
    let Some(equipment_command) = equipment_command else {
        return Err(MenuError::failed(format!(
            "菜单没有打开或没有「装备」:{}",
            show(&menu)
        )));
    };
    if !steer(
        || read_cursor(&context, false),
        press_key,
        equipment_command as i64,
        None,
    )
    .await?
    {
        return Err(MenuError::failed("光标没能移到「装备」"));
    }
    press_key("Enter").await?;
    wait_menu(
        &context,
        |value| value.state.as_deref() == Some("Equipment") || value.equipment.is_some(),
        None,
    )
    .await?;
    let mut changes: Vec<String> = Vec::new();
    for (i, member) in party.iter().enumerate() {
        if !steer(|| read_cursor(&context, true), press_key, i as i64, None).await? {
            return Err(MenuError::failed(format!(
                "没能选中 {}",
                show(&member.name)
            )));
        }
        press_key("Enter").await?;
        let opened = wait_menu(
            &context,
            |value| value.equipment.as_ref().and_then(|eq| eq.state.as_deref()) == Some("Command"),
            None,
        )
        .await?;
        let before: Vec<Option<String>> = opened
            .equipment
            .map(|eq| eq.slots.into_iter().map(|slot| slot.item).collect())
            .unwrap_or_default();
        if !steer(
            || read_equipment_command_cursor(&context),
            press_key,
            STRONGEST,
            None,
        )
        .await?
        {
            return Err(MenuError::failed(format!(
                "{}:光标没能移到「最强装备」",
                show(&member.name)
            )));
        }
        press_key("Enter").await?;
        context.sleep(600).await?;
        let after: Vec<Option<String>> = read_equipment(&context)
            .await?
            .map(|eq| eq.slots.into_iter().map(|slot| slot.item).collect())
            .unwrap_or_default();
        let mut changed: Vec<String> = Vec::new();
        for (a, b) in before.iter().zip(after.iter()) {
            if a != b {
                changed.push(format!(
                    "{}→{}",
                    a.as_deref().unwrap_or("空"),
                    b.as_deref().unwrap_or("空")
                ));
            }
        }
        let summary = if changed.is_empty() {
            "没有更好的".to_owned()
        } else {
            changed.join("、")
        };
        changes.push(format!("{}:{summary}", show(&member.name)));
        press_key("Backspace").await?; // back to choosing a member
        wait_menu(
            &context,
            |value| value.equipment.as_ref().and_then(|eq| eq.state.as_deref()) != Some("Command"),
            None,
        )
        .await?;
    }
    Ok(format!("最强装备:{}", changes.join(";")))
}

async fn read_equipment(context: &MenuContext<'_>) -> Result<Option<EquipmentWindow>, MenuError> {
    Ok(context.menu().await?.equipment)
}

async fn read_equipment_command_cursor(
    context: &MenuContext<'_>,
) -> Result<Option<i64>, MenuError> {
    Ok(read_equipment(context)
        .await?
        .and_then(|eq| eq.command_cursor))
}

async fn read_cursor(context: &MenuContext<'_>, party: bool) -> Result<Option<i64>, MenuError> {
    let menu = context.menu().await?;
    Ok(if party {
        menu.party_cursor
    } else {
        menu.cursor
    })
}
