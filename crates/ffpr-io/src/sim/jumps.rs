//! Script-driven jump stones of the offline fake game (`docs/migration-plan.md` §2 principle 1,
//! §6 M4; `docs/rust-plan.md` §2 R2).
//!
//! Corresponds to TypeScript `src/io/sim/jumps.ts`. The exported `MapJump` rows are the only
//! geometry: a `step` stone fires when the party walks onto its trigger cell facing the exported
//! way, a `touch` stone fires on confirm while facing it. The script moves the party to `land`,
//! so the fake game applies the landing and the clock instead of treating the stone as a walkable
//! cell.
//!
//! The export has no per-jump condition field and `GameMap` drops `jumpSkipped`. The only
//! condition available offline is the flag graph's availability for a node with the same map,
//! cell and script name. A missing node means unconditional; a false one blocks the jump; an
//! unknown one blocks it too and is recorded in the debug notes because guessing would hide a
//! script branch the fake game cannot evaluate.

use ffpr_data::{
    CellTuple, EventNode, FlagGraph, JumpFacing, JumpKind, MapJump, Truth, jump_stand, map_layer_at,
};
use indexmap::IndexMap;
use thiserror::Error;

use super::effects::{evaluate_event_path, flag_state_of, variable_state_of};
use super::repository::GameRepository;
use super::state::{GameState, SimStateError};
use super::types::Facing;

const STEPS: [(i64, i64); 4] = [(0, -1), (1, 0), (0, 1), (-1, 0)];

/// Errors returned by [`apply_jump`].
///
/// Chinese error messages match `src/io/sim/jumps.ts` and the state methods it calls.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{0}")]
pub struct SimJumpError(pub String);

impl SimJumpError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl From<SimStateError> for SimJumpError {
    fn from(error: SimStateError) -> Self {
        Self(error.0)
    }
}

fn same_cell(left: CellTuple, right: CellTuple) -> bool {
    left[0] == right[0] && left[1] == right[1]
}

fn cell_text(cell: CellTuple) -> String {
    format!("({},{})", cell[0], cell[1])
}

fn facing_of_jump(facing: JumpFacing) -> Facing {
    match facing {
        JumpFacing::Up => Facing::Up,
        JumpFacing::Right => Facing::Right,
        JumpFacing::Down => Facing::Down,
        JumpFacing::Left => Facing::Left,
    }
}

fn step_of_facing(facing: Facing) -> (i64, i64) {
    match facing {
        Facing::Up => STEPS[0],
        Facing::Right => STEPS[1],
        Facing::Down => STEPS[2],
        Facing::Left => STEPS[3],
    }
}

/// The `step` stone the party walks onto, or `None` when this move is an ordinary step.
pub fn step_jump(
    state: &GameState,
    repository: &GameRepository,
    graph: Option<&FlagGraph>,
    map_id: i64,
    cell: CellTuple,
    facing: Facing,
) -> Option<MapJump> {
    let map = repository.map(map_id)?;
    let on_cell: Vec<MapJump> = map
        .jumps
        .iter()
        .filter(|jump| jump.kind == JumpKind::Step && same_cell(jump.cell, cell))
        .cloned()
        .collect();
    let exact: Vec<MapJump> = on_cell
        .iter()
        .filter(|jump| facing_of_jump(jump.facing) == facing)
        .cloned()
        .collect();
    let fallback: Vec<MapJump> = if exact.is_empty() {
        let layer = state.snapshot().position.layer;
        on_cell
            .iter()
            .filter(|jump| {
                !repository
                    .can_walk(map_id, jump_stand(jump), layer, None)
                    .walkable
            })
            .cloned()
            .collect()
    } else {
        Vec::new()
    };
    let mut candidates = exact;
    candidates.extend(fallback);
    choose_jump(
        state,
        graph,
        map_id,
        &candidates,
        &format!("踩上 {}", cell_text(cell)),
    )
}

/// The `touch` stone in front of the party when confirm is pressed, or `None`.
pub fn confirm_jump(
    state: &GameState,
    repository: &GameRepository,
    graph: Option<&FlagGraph>,
) -> Option<MapJump> {
    let snapshot = state.snapshot();
    let map_id = snapshot.position.map_id;
    let map = repository.map(map_id)?;
    let (dx, dy) = step_of_facing(snapshot.position.facing);
    let target: CellTuple = [
        snapshot.position.cell[0] + dx,
        snapshot.position.cell[1] + dy,
    ];
    let candidates: Vec<MapJump> = map
        .jumps
        .iter()
        .filter(|jump| {
            jump.kind == JumpKind::Touch
                && same_cell(jump.cell, target)
                && facing_of_jump(jump.facing) == snapshot.position.facing
        })
        .cloned()
        .collect();
    choose_jump(
        state,
        graph,
        map_id,
        &candidates,
        &format!(
            "面朝{}对 {} 按确认",
            snapshot.position.facing,
            cell_text(target)
        ),
    )
}

/// Whether this event script is the `touch` stone on the target cell and facing.
pub fn is_touch_jump_script(
    repository: &GameRepository,
    map_id: i64,
    cell: CellTuple,
    facing: Facing,
    script: &str,
) -> bool {
    let Some(map) = repository.map(map_id) else {
        return false;
    };
    map.jumps.iter().any(|jump| {
        jump.kind == JumpKind::Touch
            && same_cell(jump.cell, cell)
            && facing_of_jump(jump.facing) == facing
            && jump.script == script
    })
}

/// Callback for timers that expire while the scripted jump advances the fake clock.
pub type JumpClockCallback<'a> = &'a mut dyn FnMut(&[String]) -> Result<(), String>;

/// Move the party to the jump's landing, keep the landing's floor when the collision data names
/// one, face the exported direction and advance the fake clock by the scripted move's time.
pub fn apply_jump(
    state: &GameState,
    repository: &GameRepository,
    jump: &MapJump,
    milliseconds: i64,
    on_clock_expired: Option<JumpClockCallback<'_>>,
) -> Result<(), SimJumpError> {
    let snapshot = state.snapshot();
    let layer = match repository.map(snapshot.position.map_id) {
        None => snapshot.position.layer,
        Some(map) => map_layer_at(&map.file, jump.land)
            .map(i64::from)
            .or(snapshot.position.layer),
    };
    state.move_to_layer(jump.land, layer)?;
    state.set_facing(facing_of_jump(jump.facing));
    let expired = state.advance_clock(milliseconds)?;
    if let Some(callback) = on_clock_expired {
        callback(&expired).map_err(SimJumpError::new)?;
    }
    Ok(())
}

fn choose_jump(
    state: &GameState,
    graph: Option<&FlagGraph>,
    map_id: i64,
    candidates: &[MapJump],
    trigger: &str,
) -> Option<MapJump> {
    // The same script may be exported once per direction; group identical endpoints.
    let mut by_landing: IndexMap<String, Vec<MapJump>> = IndexMap::new();
    for jump in candidates {
        let key = format!("{},{}", jump.land[0], jump.land[1]);
        by_landing.entry(key).or_default().push(jump.clone());
    }
    if by_landing.is_empty() {
        return None;
    }

    let mut allowed: Vec<Vec<MapJump>> = Vec::new();
    let mut unknown: Vec<MapJump> = Vec::new();
    for group in by_landing.into_values() {
        let mut has_true = false;
        let mut has_unknown = false;
        for jump in &group {
            match jump_availability(state, graph, map_id, jump) {
                Truth::True => has_true = true,
                Truth::Unknown => has_unknown = true,
                Truth::False => {}
            }
        }
        if has_true {
            allowed.push(group);
        } else if has_unknown {
            unknown.extend(group);
        }
    }
    if allowed.len() == 1 {
        return allowed
            .into_iter()
            .next()
            .and_then(|group| group.into_iter().next());
    }
    if allowed.len() > 1 {
        let scripts = allowed
            .iter()
            .flatten()
            .map(|jump| jump.script.as_str())
            .collect::<Vec<_>>()
            .join("、");
        state.note(format!(
            "假游戏跳石不确定：{trigger} 有 {} 个不同落点，不跳（脚本 {scripts}）",
            allowed.len()
        ));
        return None;
    }
    if !unknown.is_empty() {
        let scripts = unknown
            .iter()
            .map(|jump| jump.script.as_str())
            .collect::<Vec<_>>()
            .join("、");
        state.note(format!(
            "假游戏跳石条件不明确，不跳：{trigger}（脚本 {scripts}）"
        ));
    }
    None
}

fn jump_availability(
    state: &GameState,
    graph: Option<&FlagGraph>,
    map_id: i64,
    jump: &MapJump,
) -> Truth {
    let Some(graph) = graph else {
        return Truth::True;
    };
    let nodes: Vec<&EventNode> = graph
        .nodes
        .iter()
        .filter(|node| {
            node.map_id == map_id
                && node.script_name == jump.script
                && node.cell.is_some_and(|cell| same_cell(cell, jump.cell))
        })
        .collect();
    if nodes.is_empty() {
        return Truth::True;
    }
    let flags = flag_state_of(state);
    let variables = variable_state_of(state);
    let leader = state
        .snapshot()
        .party
        .first()
        .and_then(|member| member.character_id);
    let mut unknown = false;
    for node in nodes {
        let available =
            evaluate_event_path(&node.availability, &flags, None, &variables, None, leader);
        if available == Truth::True {
            return Truth::True;
        }
        if available == Truth::Unknown {
            unknown = true;
        }
    }
    if unknown {
        Truth::Unknown
    } else {
        Truth::False
    }
}

#[cfg(test)]
mod tests {
    use ffpr_data::{
        BoundObjectKind, Condition, EventNode, FlagGraph, PathCondition, StateKind, ValueOperand,
    };

    use super::{apply_jump, confirm_jump, is_touch_jump_script, step_jump};
    use crate::sim::state::GameState;
    use crate::sim::testing::jumps_fixture_repository;
    use crate::sim::types::{Facing, GameStateInit, PartyMemberState, PositionState};

    const MAP_ID: i64 = 10;

    fn jumps_state(cell: [i64; 2], facing: Facing) -> GameState {
        let mut init = GameStateInit::new(PositionState {
            map_id: MAP_ID,
            cell,
            layer: Some(1),
            facing,
        });
        init.party = Some(vec![PartyMemberState {
            character_id: None,
            name: "测试勇者".to_owned(),
            job_id: None,
            job: "自由人".to_owned(),
            level: 1,
            hp: 30,
            max_hp: 30,
            mp: 5,
            max_mp: 5,
            statuses: Vec::new(),
            skills: Vec::new(),
            equipment: None,
            experience: None,
            stats: None,
        }]);
        GameState::new(init).expect("jumps test state")
    }

    fn condition_graph(availability: PathCondition) -> FlagGraph {
        let node = EventNode {
            id: "10:event:9003:5,2:0".to_owned(),
            map_id: MAP_ID,
            map_name: "Map_JumpFixture".to_owned(),
            object_kind: BoundObjectKind::Event,
            object_name: "条件跳石".to_owned(),
            cell: Some([5, 2]),
            entity_id: Some(901),
            script_id: 9003,
            script_name: "sc_jump_condition".to_owned(),
            script_location: "test/sc_jump_condition.json".to_owned(),
            layer: None,
            availability,
            effects: Vec::new(),
            writes: Vec::new(),
            reads: Vec::new(),
        };
        FlagGraph {
            nodes: vec![node],
            edges: Vec::new(),
            bindings: Vec::new(),
            issues: Vec::new(),
            layer_stats: Vec::new(),
        }
    }

    fn flag_on() -> PathCondition {
        PathCondition::atom(Condition::Comparison {
            left: ValueOperand::State {
                state_kind: StateKind::Flag,
                name: "ScenarioFlag1".to_owned(),
                index: 7,
            },
            operator: "＝".to_owned(),
            right: ValueOperand::Immediate { value: 1 },
        })
    }

    // --- Ported from test/io/sim/jumps.test.ts (direct jumps API, without SimGameIO) ---

    #[test]
    fn stepping_onto_a_step_stone_lands_on_its_exported_cell_and_advances_the_clock() {
        let repository = jumps_fixture_repository();
        let state = jumps_state([3, 3], Facing::Up);
        let jump = step_jump(&state, &repository, None, MAP_ID, [3, 2], Facing::Up)
            .expect("step stone should fire");
        assert_eq!(jump.land, [6, 6]);
        assert_eq!(jump.script, "sc_jump_step");

        apply_jump(&state, &repository, &jump, 400, None).expect("apply step jump");
        let snapshot = state.snapshot();
        assert_eq!(snapshot.position.cell, [6, 6]);
        assert_eq!(snapshot.position.facing, Facing::Up);
        assert_eq!(snapshot.position.layer, Some(1));
        assert_eq!(snapshot.clock_ms, 400);
    }

    #[test]
    fn stepping_on_an_ordinary_cell_finds_no_step_jump() {
        let repository = jumps_fixture_repository();
        let state = jumps_state([3, 3], Facing::Up);
        assert!(step_jump(&state, &repository, None, MAP_ID, [3, 3], Facing::Up).is_none());
    }

    #[test]
    fn confirm_in_front_of_a_touch_stone_jumps_and_the_stone_cell_stays_a_wall() {
        let repository = jumps_fixture_repository();
        let state = jumps_state([2, 3], Facing::Up);
        assert!(
            !repository
                .can_walk(MAP_ID, [2, 2], Some(1), Some(&state))
                .walkable
        );
        assert!(is_touch_jump_script(
            &repository,
            MAP_ID,
            [2, 2],
            Facing::Up,
            "sc_jump_touch"
        ));
        assert!(!is_touch_jump_script(
            &repository,
            MAP_ID,
            [2, 2],
            Facing::Down,
            "sc_jump_touch"
        ));

        let jump = confirm_jump(&state, &repository, None).expect("touch stone should fire");
        assert_eq!(jump.land, [6, 1]);
        assert_eq!(jump.script, "sc_jump_touch");
        apply_jump(&state, &repository, &jump, 0, None).expect("apply touch jump");
        let snapshot = state.snapshot();
        assert_eq!(snapshot.position.cell, [6, 1]);
        assert_eq!(snapshot.position.facing, Facing::Up);
    }

    #[test]
    fn a_jump_whose_flag_condition_is_not_met_does_not_fire() {
        let repository = jumps_fixture_repository();
        let state = jumps_state([5, 3], Facing::Up);
        let graph = condition_graph(flag_on());

        assert!(confirm_jump(&state, &repository, Some(&graph)).is_none());
        state.set_flag("ScenarioFlag1", 7, 1);
        let jump = confirm_jump(&state, &repository, Some(&graph))
            .expect("flag condition should allow the jump");
        assert_eq!(jump.land, [6, 4]);
    }

    #[test]
    fn a_jump_with_an_unknown_condition_is_not_taken_and_is_explained_in_debug() {
        let repository = jumps_fixture_repository();
        let state = jumps_state([5, 3], Facing::Up);
        let graph = condition_graph(PathCondition::unknown("测试条件读不懂"));

        assert!(confirm_jump(&state, &repository, Some(&graph)).is_none());
        assert!(
            state
                .snapshot()
                .debug
                .iter()
                .any(|note| note.contains("跳石条件不明确")),
            "debug should explain the unknown condition"
        );
    }

    #[test]
    fn apply_jump_reports_timers_that_expire_during_the_scripted_move() {
        let repository = jumps_fixture_repository();
        let state = jumps_state([3, 3], Facing::Up);
        state
            .start_timer("sc_timer_timeout", 1000, false)
            .expect("start timer");
        let jump = step_jump(&state, &repository, None, MAP_ID, [3, 2], Facing::Up)
            .expect("step stone should fire");
        let mut expired = Vec::new();
        let mut callback = |scripts: &[String]| {
            expired.extend(scripts.iter().cloned());
            Ok(())
        };
        apply_jump(&state, &repository, &jump, 1200, Some(&mut callback))
            .expect("apply jump with timer");
        assert_eq!(expired, vec!["sc_timer_timeout".to_owned()]);
        assert!(state.snapshot().timers.is_empty());
    }
}
