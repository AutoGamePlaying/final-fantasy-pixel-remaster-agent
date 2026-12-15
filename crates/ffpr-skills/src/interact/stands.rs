//! Stand-cell calculation (including `RelayInteraction` counters used by shopkeepers, innkeepers
//! and counter NPCs) and facing-verified confirm inputs shared by `skills/interact` and
//! `skills/move` (`docs/game-split.md` §2.3 `planKeyPilot`/`planConfirmAgain`, task 107).
//! Kept free of `skills/move` imports so both modules share one implementation without cycles.
//!
//! Corresponds to TypeScript `src/skills/interact/stands.ts`.

use std::collections::HashSet;

use ffpr_data::{Cell, action_direction_allows, action_side_of_facing, cell_key};
use ffpr_io::{GameEntity, GameIO, KeysOptions, KeysReply, create_game_client};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use super::types::{
    ConfirmAgainKind, ConfirmAgainResult, FaceAndConfirmFailureReason, FaceAndConfirmOptions,
    FaceAndConfirmResult, Facing, InteractApproach, InteractError,
};

const FACING: [(i64, i64, Facing); 4] = [
    (0, -1, Facing::Up),
    (0, 1, Facing::Down),
    (-1, 0, Facing::Left),
    (1, 0, Facing::Right),
];

pub const FACING_TIMEOUT_MS: u64 = 1_500;
pub const FACING_POLL_MS: u64 = 100;
pub const TURN_KEY_MS: u64 = 60;
pub const CONFIRM_SETTLE_MS: u64 = 300;
pub const CONFIRM_AFTER_MS: u64 = 150;
pub const CONFIRM_KEY_GAP_MS: u64 = 200;
pub const SECOND_CONFIRM_SETTLE_MS: u64 = 300;

/// One candidate cell from which to face and interact with a target object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StandCandidate {
    pub spot: Cell,
    /// `None` means the target cell itself: press Enter without turning.
    pub facing: Option<Facing>,
    pub rank: i64,
    pub note: String,
}

fn manhattan(left: Cell, right: Cell) -> i64 {
    (left[0] - right[0]).abs() + (left[1] - right[1]).abs()
}

fn strip_property_suffix(text: &str) -> &str {
    text.strip_suffix("Property").unwrap_or(text)
}

fn blocking_kind(kind: Option<&str>) -> bool {
    let text = strip_property_suffix(kind.unwrap_or("")).to_lowercase();
    // 11-24 task 90: an NPC was listed on the only side that `accept_action_direction` allows
    // (map 198 (20,10)) although walking there was possible; the live party stood there and
    // triggered the helm. Navigation/collision decides NPC occupants, so they are not pre-filtered.
    text.contains("tresurebox")
        || text.contains("treasurebox")
        || text.contains("relayinteraction")
        || text.contains("collider")
}

fn counter_kind(entity: &GameEntity) -> bool {
    let combined = format!(
        "{} {}",
        entity.kind.as_deref().unwrap_or(""),
        entity.class.as_deref().unwrap_or("")
    );
    let text = strip_property_suffix(&combined).to_lowercase();
    let name = entity.name.as_deref().unwrap_or("");
    text.contains("relayinteraction")
        || text.contains("collider")
        || name.contains("カウンター")
        || name.to_lowercase().contains("counter")
}

fn occupied_cells(entities: &[GameEntity]) -> HashSet<String> {
    let mut out = HashSet::new();
    for entity in entities {
        if entity.active != Some(true) {
            continue;
        }
        let Some(cell) = entity.cell else {
            continue;
        };
        if !blocking_kind(entity.kind.as_deref().or(entity.class.as_deref())) {
            continue;
        }
        out.insert(cell_key(cell[0], cell[1]));
    }
    out
}

fn relay_cells(entities: &[GameEntity], target: Cell) -> HashSet<String> {
    let mut out = HashSet::new();
    for entity in entities {
        if entity.active != Some(true) {
            continue;
        }
        let Some(cell) = entity.cell else {
            continue;
        };
        if manhattan(cell, target) != 1 {
            continue;
        }
        if !counter_kind(entity) {
            continue;
        }
        out.insert(cell_key(cell[0], cell[1]));
    }
    out
}

fn facing_order(facing: Option<Facing>) -> i32 {
    match facing {
        None => -1,
        Some(Facing::Up) => 0,
        Some(Facing::Down) => 1,
        Some(Facing::Left) => 2,
        Some(Facing::Right) => 3,
    }
}

/// Stand cells around an object. 10-27 (M:3468): a shopkeeper/innkeeper behind a counter is
/// talked to from the relay's other side, two cells away, before any walk around the counter.
/// Adjacent sides come next so an unreachable side can fall back to another (E:548: do not step
/// on the clerk's cell). Solid objects are investigated from beside them (E:2299/C:992): a target
/// cell that cannot be stood on is not a missing object. A two-cell facing spot is the last
/// resort for a larger object.
pub fn stand_candidates(
    target_cell: Cell,
    here: Cell,
    entities: &[GameEntity],
    approach: InteractApproach,
    action_direction: Option<Option<i64>>,
    exits: &HashSet<String>,
) -> Vec<StandCandidate> {
    if approach == InteractApproach::OnTarget {
        return vec![StandCandidate {
            spot: target_cell,
            facing: None,
            rank: 0,
            note: "站在目标格上".to_owned(),
        }];
    }
    let relays = relay_cells(entities, target_cell);
    let occupied = occupied_cells(entities);
    let target_key = cell_key(target_cell[0], target_cell[1]);
    let mut candidates: Vec<StandCandidate> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let allows = |facing: Facing| -> bool {
        action_direction_allows(action_direction, action_side_of_facing(facing.into()))
    };
    let mut add = |spot: Cell, facing: Option<Facing>, rank: i64, note: &str| {
        let key = cell_key(spot[0], spot[1]);
        if key == target_key
            || seen.contains(&key)
            || occupied.contains(&key)
            || exits.contains(&key)
        {
            return;
        }
        if spot[0] < 0 || spot[1] < 0 {
            return;
        }
        if let Some(dir) = facing
            && !allows(dir)
        {
            return;
        }
        seen.insert(key);
        candidates.push(StandCandidate {
            spot,
            facing,
            rank,
            note: note.to_owned(),
        });
    };

    for (dx, dy, facing) in FACING {
        let relay: Cell = [target_cell[0] - dx, target_cell[1] - dy];
        if !relays.contains(&cell_key(relay[0], relay[1])) {
            continue;
        }
        add(
            [target_cell[0] - dx * 2, target_cell[1] - dy * 2],
            Some(facing),
            0,
            "隔柜台",
        );
    }
    for (dx, dy, facing) in FACING {
        add(
            [target_cell[0] - dx, target_cell[1] - dy],
            Some(facing),
            1,
            "旁边",
        );
    }
    for (dx, dy, facing) in FACING {
        let between: Cell = [target_cell[0] - dx, target_cell[1] - dy];
        if relays.contains(&cell_key(between[0], between[1])) {
            continue;
        }
        add(
            [target_cell[0] - dx * 2, target_cell[1] - dy * 2],
            Some(facing),
            2,
            "隔一格",
        );
    }

    candidates.sort_by(|left, right| {
        left.rank
            .cmp(&right.rank)
            .then_with(|| manhattan(left.spot, here).cmp(&manhattan(right.spot, here)))
            .then_with(|| facing_order(left.facing).cmp(&facing_order(right.facing)))
    });
    candidates
}

/// Sends a single `Enter` press through the typed client with [`CONFIRM_KEY_GAP_MS`].
pub async fn press_confirm(
    io: &dyn GameIO,
    cancel: &CancellationToken,
) -> Result<KeysReply, InteractError> {
    Ok(create_game_client(io, cancel)
        .keys(
            &["Enter".to_owned()],
            Some(KeysOptions {
                gap: Some(CONFIRM_KEY_GAP_MS),
                via: None,
            }),
        )
        .await?)
}

/// Presses the direction, waits until `pos.dir` really is that direction, then presses Enter
/// (11-12 task 145 follow-up 9: a direction + Enter sent together can confirm before the turn).
pub async fn face_and_confirm(
    io: &dyn GameIO,
    facing: Facing,
    options: FaceAndConfirmOptions,
    cancel: &CancellationToken,
) -> Result<FaceAndConfirmResult, InteractError> {
    let client = create_game_client(io, cancel);
    let started_at = io.now();
    let pressed = client
        .keys(
            &[format!("{facing}:{TURN_KEY_MS}")],
            Some(KeysOptions {
                gap: Some(250),
                via: None,
            }),
        )
        .await?;
    if !pressed.ok {
        return Ok(FaceAndConfirmResult::Failed {
            facing,
            reason: FaceAndConfirmFailureReason::KeysFailed,
            detail: format!(
                "朝{facing}转身没按成:{}",
                pressed.error.as_deref().unwrap_or("桥插件没有说明原因")
            ),
        });
    }
    let timeout_ms = options.timeout_ms.unwrap_or(FACING_TIMEOUT_MS);
    let poll_ms = options.poll_ms.unwrap_or(FACING_POLL_MS).max(1);
    let deadline = io.now() + timeout_ms as f64;
    loop {
        let direction = match client.pos().await {
            Ok(position) => position.dir,
            Err(error) => {
                return Ok(FaceAndConfirmResult::Failed {
                    facing,
                    reason: FaceAndConfirmFailureReason::PositionUnreadable,
                    detail: format!("等朝向时读位置失败:{error}"),
                });
            }
        };
        if direction.as_deref() == Some(facing.as_str()) {
            break;
        }
        if io.now() >= deadline {
            return Ok(FaceAndConfirmResult::Failed {
                facing,
                reason: FaceAndConfirmFailureReason::FacingTimeout,
                detail: format!(
                    "朝{facing}等了 {timeout_ms} 毫秒,朝向还是{},没有按确认",
                    direction.as_deref().unwrap_or("读不到")
                ),
            });
        }
        io.sleep(poll_ms, cancel).await?;
    }
    io.sleep(options.settle_ms.unwrap_or(CONFIRM_SETTLE_MS), cancel)
        .await?;
    let confirmed = press_confirm(io, cancel).await?;
    if !confirmed.ok {
        return Ok(FaceAndConfirmResult::Failed {
            facing,
            reason: FaceAndConfirmFailureReason::KeysFailed,
            detail: format!(
                "朝向到位后按确认没成功:{}",
                confirmed.error.as_deref().unwrap_or("桥插件没有说明原因")
            ),
        });
    }
    io.sleep(options.after_confirm_ms.unwrap_or(CONFIRM_AFTER_MS), cancel)
        .await?;
    let raw_waited = (io.now() - started_at).max(0.0);
    let waited_ms = if raw_waited == 0.0 { 0.0 } else { raw_waited };
    Ok(FaceAndConfirmResult::Confirmed {
        facing,
        waited_ms,
        detail: format!("朝{facing}等了 {waited_ms} 毫秒才按确认"),
    })
}

/// A second confirm in place, only when the first snapshot proved nothing. It does not page the
/// story; the caller takes the after-snapshot and reads the resulting scene.
pub async fn confirm_again(
    io: &dyn GameIO,
    cancel: &CancellationToken,
) -> Result<ConfirmAgainResult, InteractError> {
    io.sleep(SECOND_CONFIRM_SETTLE_MS, cancel).await?;
    let pressed = press_confirm(io, cancel).await?;
    if !pressed.ok {
        return Ok(ConfirmAgainResult {
            kind: ConfirmAgainKind::Failed,
            detail: format!(
                "第 2 次按确认没成功:{}",
                pressed.error.as_deref().unwrap_or("桥插件没有说明原因")
            ),
        });
    }
    io.sleep(SECOND_CONFIRM_SETTLE_MS, cancel).await?;
    Ok(ConfirmAgainResult {
        kind: ConfirmAgainKind::Pressed,
        detail: "第 2 次按了确认".to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use ffpr_io::GameEntity;
    use tokio_util::sync::CancellationToken;

    use super::{
        CONFIRM_AFTER_MS, CONFIRM_SETTLE_MS, SECOND_CONFIRM_SETTLE_MS, confirm_again,
        face_and_confirm, stand_candidates,
    };
    use crate::interact::types::{
        ConfirmAgainKind, FaceAndConfirmFailureReason, FaceAndConfirmOptions, FaceAndConfirmResult,
        Facing, InteractApproach,
    };
    use crate::testing::interact_io::FakeInteractIO;

    fn make_entity(kind: &str, name: &str, cell: [i64; 2]) -> GameEntity {
        GameEntity {
            kind: Some(kind.to_owned()),
            class: None,
            name: Some(name.to_owned()),
            cell: Some(cell),
            active: Some(true),
            tile: None,
            pos: None,
            id: None,
            layer: None,
            my_layer: None,
            link_object_id: None,
            script: None,
            is_already_hit: false,
            is_playing: false,
            switch_seconds: None,
            gimmick_area: None,
            to_map: None,
            npc: None,
            content: None,
            num: None,
            flag: None,
            hidden: None,
            treasure_type: None,
            opened: None,
            content_name: None,
        }
    }

    #[test]
    fn stand_candidates_prioritize_relay_counter_and_respect_action_direction() {
        let entities = vec![
            make_entity("Npc", "测试店员", [2, 1]),
            make_entity("RelayInteraction", "测试柜台", [2, 2]),
        ];
        let exits = HashSet::new();
        let candidates = stand_candidates(
            [2, 1],
            [0, 3],
            &entities,
            InteractApproach::Adjacent,
            None,
            &exits,
        );
        assert_eq!(candidates[0].spot, [2, 3]);
        assert_eq!(candidates[0].facing, Some(Facing::Up));
        assert_eq!(candidates[0].rank, 0);
        assert_eq!(candidates[0].note, "隔柜台");

        // Bit 1 accepts only player standing above -> facing Down.
        let directed = stand_candidates(
            [2, 2],
            [0, 0],
            &[],
            InteractApproach::Adjacent,
            Some(Some(1)),
            &exits,
        );
        assert!(directed.iter().all(|c| c.facing == Some(Facing::Down)));
        assert_eq!(directed[0].spot, [2, 1]);

        // NPC listed on the only allowed side is NOT filtered out (11-24 task 90).
        let npc_on_allowed = vec![make_entity("Npc", "舵手", [2, 1])];
        let with_npc = stand_candidates(
            [2, 2],
            [0, 0],
            &npc_on_allowed,
            InteractApproach::Adjacent,
            Some(Some(1)),
            &exits,
        );
        assert_eq!(with_npc[0].spot, [2, 1]);

        // On-target returns only the target cell with no facing.
        let on_target = stand_candidates(
            [2, 2],
            [0, 0],
            &[],
            InteractApproach::OnTarget,
            Some(Some(1)),
            &exits,
        );
        assert_eq!(on_target.len(), 1);
        assert_eq!(on_target[0].spot, [2, 2]);
        assert_eq!(on_target[0].facing, None);
        assert_eq!(on_target[0].note, "站在目标格上");
    }

    #[tokio::test]
    async fn face_and_confirm_turns_waits_for_dir_and_confirms() {
        let io = FakeInteractIO::new();
        let cancel = CancellationToken::new();
        let result = face_and_confirm(&io, Facing::Up, FaceAndConfirmOptions::default(), &cancel)
            .await
            .expect("face_and_confirm");
        match result {
            FaceAndConfirmResult::Confirmed {
                facing,
                waited_ms,
                detail,
            } => {
                assert_eq!(facing, Facing::Up);
                assert_eq!(waited_ms, (CONFIRM_SETTLE_MS + CONFIRM_AFTER_MS) as f64);
                assert_eq!(detail, "朝Up等了 450 毫秒才按确认");
            }
            other => panic!("expected confirmed, got {other:?}"),
        }
        assert_eq!(
            io.keys(),
            vec![vec!["Up:60".to_owned()], vec!["Enter".to_owned()]]
        );
    }

    #[tokio::test]
    async fn face_and_confirm_times_out_when_direction_never_changes() {
        let io = FakeInteractIO::new();
        io.set_on_keys(|_keys, state| {
            state.dir = Some("Down".to_owned());
        });
        let cancel = CancellationToken::new();
        let result = face_and_confirm(
            &io,
            Facing::Up,
            FaceAndConfirmOptions {
                timeout_ms: Some(300),
                poll_ms: Some(100),
                ..Default::default()
            },
            &cancel,
        )
        .await
        .expect("face_and_confirm timeout");
        match result {
            FaceAndConfirmResult::Failed {
                facing,
                reason,
                detail,
            } => {
                assert_eq!(facing, Facing::Up);
                assert_eq!(reason, FaceAndConfirmFailureReason::FacingTimeout);
                assert_eq!(detail, "朝Up等了 300 毫秒,朝向还是Down,没有按确认");
            }
            other => panic!("expected failed timeout, got {other:?}"),
        }
        assert_eq!(io.enter_presses(), 0);
    }

    #[tokio::test]
    async fn confirm_again_waits_before_and_after_pressing_enter() {
        let io = FakeInteractIO::new();
        let cancel = CancellationToken::new();
        let result = confirm_again(&io, &cancel).await.expect("confirm_again");
        assert_eq!(result.kind, ConfirmAgainKind::Pressed);
        assert_eq!(result.detail, "第 2 次按了确认");
        assert_eq!(io.enter_presses(), 1);
        assert_eq!(io.state().now(), (SECOND_CONFIRM_SETTLE_MS * 2) as f64);
    }
}
