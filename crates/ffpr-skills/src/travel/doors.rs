//! Door collisions and their switches in cross-map travel (task 89, live FF5 map 193). The live
//! entity list marks a door collision as a solid object; the collision grid does not. When a walk
//! to an exit stops next to such an object, the export's script-derived door link names the one
//! switch event. This module walks to that event, confirms it, verifies the door collision is
//! gone, clears the failed step, and lets the caller retry the same exit. When the data does not
//! name exactly one switch, it reports the blocked exit and the unknown link instead of guessing.
//!
//! Corresponds to TypeScript `src/skills/travel/doors.ts`.

use std::collections::HashSet;

use ffpr_data::{Cell, MapDoorSwitch, TriggerMode, trigger_mode_of};
use ffpr_io::{GameEntity, GameIO, create_game_client};
use serde::Serialize;
use tokio_util::sync::CancellationToken;

use super::types::{TravelError, TravelOptions};
use crate::interact::{
    InteractOptions, InteractionKind, InteractionTarget, NavigateOverrides, interact_at, rebind_say,
};
use crate::move_::{MoveSession, SayHook, WalkTuning, clear_blocked_steps};

/// Outcome of trying to open a door beside a blocked cell.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum DoorOpenResult {
    None,
    #[serde(rename_all = "camelCase")]
    Opened {
        detail: String,
    },
    #[serde(rename_all = "camelCase")]
    Failed {
        detail: String,
    },
}

fn same_cell(left: Option<Cell>, right: Option<Cell>) -> bool {
    matches!((left, right), (Some(a), Some(b)) if a == b)
}

fn near(left: Cell, right: Cell) -> bool {
    (left[0] - right[0]).abs() + (left[1] - right[1]).abs() <= 1
}

fn switch_key(link: &MapDoorSwitch) -> String {
    match &link.switch {
        None => "unknown".to_owned(),
        Some(reference) => format!("{}#{}", reference.file, reference.entity_id),
    }
}

fn switch_text(link: &MapDoorSwitch) -> String {
    match &link.switch {
        None => format!("脚本 {}（{}）的开关未知", link.script_name, link.script_id),
        Some(reference) => format!(
            "事件 {}#{}「{}」",
            reference.file, reference.entity_id, reference.name
        ),
    }
}

fn active_door(entities: &[GameEntity], link: &MapDoorSwitch, at: Cell) -> bool {
    if !near(link.door.cell, at) {
        return false;
    }
    let live = entities.iter().find(|entity| {
        entity.id == link.door.entity_id && same_cell(entity.cell, Some(link.door.cell))
    });
    live.is_some_and(|live| live.active != Some(false))
}

/// One switch for the whole door; every hiding script must agree and name one event.
fn unique_switch(links: &[&MapDoorSwitch]) -> Option<MapDoorSwitch> {
    if links.is_empty() {
        return None;
    }
    let keys: HashSet<String> = links.iter().map(|link| switch_key(link)).collect();
    if keys.len() != 1 || keys.contains("unknown") {
        return None;
    }
    links.first().map(|link| (*link).clone())
}

/// Read all active map entities; null when the bridge cannot answer, never an empty guess.
async fn read_entities(io: &dyn GameIO, cancel: &CancellationToken) -> Option<Vec<GameEntity>> {
    match create_game_client(io, cancel)
        .entities("All", Some(600))
        .await
    {
        Ok(reply) => Some(reply.entities),
        Err(_) => None,
    }
}

fn door_key(link: &MapDoorSwitch) -> String {
    format!(
        "{}:{},{}",
        link.door
            .entity_id
            .map_or_else(|| "null".to_owned(), |id| id.to_string()),
        link.door.cell[0],
        link.door.cell[1]
    )
}

/// Try to open a door collision next to `at` on `mapId`. The caller passes the cell the walk
/// stopped at; a door is only considered when its data cell is that cell or a neighbour, so an
/// unrelated door on the same map is never opened just because the route failed somewhere.
#[allow(clippy::too_many_arguments)]
pub async fn open_door_beside<'a, 'o>(
    io: &'a dyn GameIO,
    cancel: &'a CancellationToken,
    options: &'a TravelOptions<'o>,
    session: &'a mut MoveSession,
    say: &'a SayHook<'o>,
    map_id: i64,
    at: Cell,
    tried: &mut HashSet<String>,
) -> Result<DoorOpenResult, TravelError>
where
    'o: 'a,
{
    let Some(map) = options
        .data
        .maps
        .iter()
        .find(|candidate| candidate.id == map_id)
    else {
        return Ok(DoorOpenResult::None);
    };
    if map.world.is_some() {
        return Ok(DoorOpenResult::None);
    }
    let links: &[MapDoorSwitch] = map.doors.as_deref().unwrap_or(&[]);
    if links.is_empty() {
        return Ok(DoorOpenResult::None);
    }
    if !links.iter().any(|link| near(link.door.cell, at)) {
        return Ok(DoorOpenResult::None);
    }
    let Some(entities) = read_entities(io, cancel).await else {
        return Ok(DoorOpenResult::Failed {
            detail: format!("地图 {map_id} 的路被挡住，但读不到实体，不能判断是不是门"),
        });
    };
    let blocked: Vec<&MapDoorSwitch> = links
        .iter()
        .filter(|link| active_door(&entities, link, at))
        .collect();
    if blocked.is_empty() {
        return Ok(DoorOpenResult::None);
    }
    let mut groups: Vec<(String, Vec<&MapDoorSwitch>)> = Vec::new();
    for link in blocked {
        let key = door_key(link);
        if let Some((_, rows)) = groups.iter_mut().find(|(existing, _)| *existing == key) {
            rows.push(link);
        } else {
            groups.push((key, vec![link]));
        }
    }
    for (_, group) in &groups {
        let Some(first) = group.first().copied() else {
            continue;
        };
        let key = format!("door:{}", door_key(first));
        if tried.contains(&key) {
            continue;
        }
        tried.insert(key);
        let Some(link) = unique_switch(group) else {
            let texts = group
                .iter()
                .map(|row| switch_text(row))
                .collect::<Vec<_>>()
                .join("；");
            return Ok(DoorOpenResult::Failed {
                detail: format!(
                    "地图 {map_id} ({}, {}) 的通路被门「{}」挡住，数据里的开关不唯一或未知（{texts}），不能自动开",
                    first.door.cell[0], first.door.cell[1], first.door.name
                ),
            });
        };
        let Some(reference) = link.switch.clone() else {
            return Ok(DoorOpenResult::Failed {
                detail: format!(
                    "地图 {map_id} ({}, {}) 的门开关未知",
                    first.door.cell[0], first.door.cell[1]
                ),
            });
        };
        let event = options.data.events.iter().find(|row| {
            row.map_id == map_id
                && row.file == reference.file
                && row.entity_id == Some(reference.entity_id)
                && same_cell(row.cell, Some(reference.cell))
        });
        let Some(event) = event else {
            return Ok(DoorOpenResult::Failed {
                detail: format!(
                    "地图 {map_id} ({}, {}) 的通路被门「{}」挡住，开关是 {}，但导出里找不到这个事件",
                    first.door.cell[0],
                    first.door.cell[1],
                    first.door.name,
                    switch_text(&link)
                ),
            });
        };
        say.call(&format!(
            "  地图 {map_id} ({}, {}) 被门「{}」挡住，先调查开关 {}",
            first.door.cell[0],
            first.door.cell[1],
            first.door.name,
            switch_text(&link)
        ));
        let mode = trigger_mode_of(&event.event);
        let target = InteractionTarget {
            kind: if mode == TriggerMode::Step {
                InteractionKind::Trigger
            } else {
                InteractionKind::Mechanism
            },
            map_id,
            cell: event.cell.unwrap_or(first.door.cell),
            entity_id: Some(event.entity_id),
            name: Some(Some(event.name.clone())),
            ..InteractionTarget::new(InteractionKind::Mechanism, map_id, first.door.cell)
        };
        let say_for_interact = rebind_say(say);
        let say_for_move = rebind_say(say);
        let overrides = NavigateOverrides {
            mode: None,
            start: None,
            world_radius: None,
            max_world_windows: None,
            expected_map_id: None,
            budget: None,
            walk: WalkTuning::default(),
            label: None,
            save_slot: options.save_slot,
            flee: options.flee,
            battle: options.battle.clone(),
            fight: None,
            story: None,
            step_event_cells: options.step_event_cells.as_deref(),
            say: Some(say_for_move),
            on_walk_failed: None,
        };
        let mut interact_options = InteractOptions::new(options.data);
        interact_options.session = Some(session);
        interact_options.say = Some(say_for_interact);
        interact_options.move_ = Some(overrides);
        let result = interact_at(io, cancel, target, interact_options).await?;
        if !matches!(
            result,
            crate::interact::InteractResult::Done(_)
                | crate::interact::InteractResult::AlreadyDone(_)
        ) {
            return Ok(DoorOpenResult::Failed {
                detail: format!(
                    "地图 {map_id} ({}, {}) 被门「{}」挡住，调查开关 {} 没成功：{}",
                    first.door.cell[0],
                    first.door.cell[1],
                    first.door.name,
                    switch_text(&link),
                    result.detail()
                ),
            });
        }
        let Some(after) = read_entities(io, cancel).await else {
            return Ok(DoorOpenResult::Failed {
                detail: format!(
                    "调查开关 {} 后读不到实体，不能确认门开了",
                    switch_text(&link)
                ),
            });
        };
        let still = after
            .iter()
            .find(|entity| entity.id == first.door.entity_id && entity.active != Some(false));
        if still.is_some() {
            return Ok(DoorOpenResult::Failed {
                detail: format!(
                    "地图 {map_id} ({}, {}) 的开关{} 已调查，但门碰撞「{}」还在",
                    first.door.cell[0],
                    first.door.cell[1],
                    switch_text(&link),
                    first.door.name
                ),
            });
        }
        clear_blocked_steps(session, Some(map_id));
        return Ok(DoorOpenResult::Opened {
            detail: format!(
                "地图 {map_id} ({}, {}) 的门「{}」已由 {} 打开",
                first.door.cell[0],
                first.door.cell[1],
                first.door.name,
                switch_text(&link)
            ),
        });
    }
    Ok(DoorOpenResult::None)
}
