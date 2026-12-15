//! Target selection and elemental cast tracking for one battle turn (task 14). A rule names an
//! enemy or an ally; the target cursor is moved with the menu primitive (`steer`, which reads
//! the cursor after every key instead of sending a blind run). Casts are remembered so the next
//! menu reading can tell an absorb (HP rose) from a normal hit.
//!
//! Corresponds to TypeScript `src/skills/battle/fight/target.ts` (`docs/migration-plan.md` §3 and
//! §6 M5).

use ffpr_io::replies::{BattleMenu, BattleUnit};
use serde_json::{Value, json};

use crate::battle::record::{ElementLearner, ElementsError};
use crate::battle::rules::{
    Action, BattleSnapshot, ENEMY, ElementKnowledge, EnemyResistances, element_of,
};
use crate::menu::{MenuContext, MenuError, steer};

use super::poll::{press_key, wait_for};
use super::state::{read_menu, target_open};
use super::types::ElementalCast;

/// Serializes one `BattleUnit` to the JSON object shape expected by [`ElementKnowledge`] and
/// [`ElementLearner`].
fn unit_value(unit: &BattleUnit) -> Value {
    json!({
        "name": unit.name,
        "id": unit.id,
        "book": unit.book,
        "hp": unit.hp,
        "maxHp": unit.max_hp,
        "mp": unit.mp,
        "status": unit.status,
        "boss": unit.boss,
    })
}

/// The living rows of one side.
pub fn alive_enemy_rows(rows: &[BattleUnit]) -> Vec<&BattleUnit> {
    rows.iter().filter(|row| row.hp.unwrap_or(0) > 0).collect()
}

/// What the rules know about the chosen living enemy; the default cursor is the first one.
pub fn resistance_of(
    elements: Option<&dyn ElementKnowledge>,
    enemies: &[BattleUnit],
    enemy: Option<usize>,
) -> Option<EnemyResistances> {
    let elements = elements?;
    let living = alive_enemy_rows(enemies);
    let target = match enemy {
        None => living.first().copied(),
        Some(index) => living.get(index).copied(),
    }?;
    elements.lookup(&unit_value(target))
}

/// The enemies a just-opened target cursor is on, with the slot each occupies. The cursor counts
/// living enemies only; the bridge keeps dead ones in place, so `slot` is the index in the whole
/// list and follows this one enemy even when others die before it.
pub fn casts_from(menu: &BattleMenu, enemies: &[BattleUnit], spell: &str) -> Vec<ElementalCast> {
    let Some(element) = element_of(spell) else {
        return Vec::new();
    };
    let state = menu
        .target
        .as_ref()
        .and_then(|target| target.state.as_deref());
    if state != Some("Enemys") && state != Some("EnemyAll") {
        return Vec::new();
    }
    // Only an unreadable menu side falls back to the rows already selected for this turn.
    let all = menu.enemies.as_deref().unwrap_or(enemies);
    let alive: Vec<(usize, &BattleUnit)> = all
        .iter()
        .enumerate()
        .filter(|(_, row)| row.hp.unwrap_or(0) > 0)
        .collect();
    let aimed: Vec<usize> = if state == Some("EnemyAll") {
        (0..alive.len()).collect()
    } else {
        let cursor = menu
            .target
            .as_ref()
            .and_then(|target| target.cursor)
            .unwrap_or(0);
        usize::try_from(cursor).into_iter().collect()
    };
    let mut out = Vec::new();
    for index in aimed {
        let Some(&(slot, enemy)) = alive.get(index) else {
            continue;
        };
        out.push(ElementalCast {
            element,
            name: enemy
                .name
                .as_deref()
                .map(str::trim)
                .unwrap_or("")
                .to_owned(),
            book: enemy.book,
            slot,
            before_hp: enemy.hp.unwrap_or(0),
        });
    }
    out
}

/// Compare remembered casts with this menu: an enemy whose HP rose absorbed that element.
pub async fn check_casts(
    pending: &[ElementalCast],
    menu: &BattleMenu,
    elements: &dyn ElementLearner,
    learned: &mut Vec<String>,
) -> Result<(), ElementsError> {
    let enemies = menu.enemies.as_deref().unwrap_or(&[]);
    for cast in pending {
        let Some(target) = cast_target(enemies, cast) else {
            continue;
        };
        let after = target.hp.unwrap_or(0);
        if after <= cast.before_hp {
            continue;
        }
        let target_value = unit_value(target);
        // A rise against what the guide says (weak to it) is a mix-up, not an absorb.
        if elements
            .lookup(&target_value)
            .is_some_and(|info| info.weak.contains(&cast.element))
        {
            continue;
        }
        if let Some(note) = elements
            .learn_absorb(&target_value, cast.element.as_str())
            .await?
        {
            learned.push(note);
        }
    }
    Ok(())
}

/// The enemy the cast hit, if it is still there: the same slot holding the same monster. No
/// fallback to another of its kind (10-27: a Motor Trap died to Thunder, the next Motor Trap
/// with full HP was taken for it, and "陷阱机器人 吸收雷" was learned; the guide says weak).
fn cast_target<'a>(enemies: &'a [BattleUnit], cast: &ElementalCast) -> Option<&'a BattleUnit> {
    let by_slot = enemies.get(cast.slot)?;
    let alive = by_slot.hp.unwrap_or(0) > 0;
    (alive && same_enemy(by_slot, cast)).then_some(by_slot)
}

fn same_enemy(enemy: &BattleUnit, cast: &ElementalCast) -> bool {
    if let (Some(cast_book), Some(book)) = (cast.book, enemy.book) {
        return book == cast_book;
    }
    enemy.name.as_deref().map(str::trim).unwrap_or("") == cast.name
}

/// Drop what the target absorbs or is immune to, and put its elemental weaknesses first.
pub fn prefer_weak(names: &[String], target: Option<&EnemyResistances>) -> Vec<String> {
    let Some(target) = target else {
        return names.to_vec();
    };
    let usable: Vec<String> = names
        .iter()
        .filter(|name| match element_of(name) {
            None => true,
            Some(element) => !target.absorb.contains(&element) && !target.immune.contains(&element),
        })
        .cloned()
        .collect();
    let weak: Vec<String> = usable
        .iter()
        .filter(|name| element_of(name).is_some_and(|element| target.weak.contains(&element)))
        .cloned()
        .collect();
    let mut out = weak.clone();
    for name in usable {
        if !weak.contains(&name) {
            out.push(name);
        }
    }
    out
}

/// Put the target cursor on the ally the rule names. Enemies keep the game's default target.
pub async fn aim(
    context: &MenuContext<'_>,
    action: &Action,
    snapshot: &BattleSnapshot,
) -> Result<bool, MenuError> {
    if let Some(enemy_index) = action.enemy {
        let menu = wait_for(context, target_open, Some(1.0)).await?;
        let state = menu
            .target
            .as_ref()
            .and_then(|target| target.state.as_deref());
        if state == Some("EnemyAll") {
            return Ok(true);
        }
        if state != Some("Enemys") {
            return Ok(false);
        }
        return steer(
            || async {
                let reading = read_menu(context).await?;
                Ok(reading.target.and_then(|target| target.cursor))
            },
            |key| async move { press_key(context, key, Some(120)).await },
            enemy_index as i64,
            None,
        )
        .await;
    }
    let Some(whom) = action.whom.as_deref() else {
        return Ok(true);
    };
    if action.target == ENEMY {
        return Ok(true);
    }
    let state_of = |menu: &BattleMenu| -> Option<String> {
        menu.target.as_ref().and_then(|target| target.state.clone())
    };
    let mut menu = wait_for(
        context,
        |reading| {
            let state = reading
                .target
                .as_ref()
                .and_then(|target| target.state.as_deref());
            state.is_some() && state != Some("None")
        },
        Some(1.0),
    )
    .await?;
    let state = state_of(&menu);
    if state.is_none() || state.as_deref() == Some("None") {
        return Ok(false);
    }
    for side in ["Right", "Left"] {
        // from the enemies over to the party
        let current = state_of(&menu);
        if current.as_deref() != Some("Enemys") && current.as_deref() != Some("EnemyAll") {
            break;
        }
        press_key(context, side, Some(120)).await?;
        menu = read_menu(context).await?;
    }
    let Some(row) = snapshot
        .allies
        .iter()
        .position(|player| player.name == whom)
    else {
        return Ok(false);
    };
    steer(
        || async {
            let reading = read_menu(context).await?;
            Ok(reading.target.and_then(|target| target.cursor))
        },
        |key| async move { press_key(context, key, Some(120)).await },
        row as i64,
        None,
    )
    .await
}
