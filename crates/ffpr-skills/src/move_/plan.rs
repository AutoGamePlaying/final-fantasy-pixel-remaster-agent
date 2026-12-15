//! Cell planning over the static world model and this move's live observations
//! (`docs/game-split.md` §3.1 `plan/canReach/plannedRoute`, §5 task B and §7 item 8). The planner
//! never executes a step: walk execution lives in `walk.rs`, gimmicks and cross-map travel in
//! later modules. A goal the map could not be read for is `unknown`, never "unreachable".
//!
//! Corresponds to TypeScript `src/skills/move/plan.ts`.

use std::collections::HashSet;

use ffpr_data::{
    Cell, CellGrid, CellValue, LayerNode, LayeredGrid, MapJump, cell_key, edge_key, jump_moves,
    layered_route_avoiding, path_toward, terrain_rule,
};
use ffpr_io::{GameIO, create_game_client};
use tokio_util::sync::CancellationToken;

use super::path::route_cells;
use super::read::read_map_features;
use super::session::{create_move_session, layered_cuts, world_cuts};
use super::types::{
    IndoorMapFeatures, MoveError, MoveMapFeatures, MoveMode, MoveOptions, MoveResult, MoveSession,
    MoveStep, MoveStepKind, MoveUnknownReason, NoPathReason, PlanStart, PlannedMove, Reachability,
    ReadFeaturesOptions, ReadMapFeaturesResult, UnknownMove, UnreachableMove, WorldMapFeatures,
};

/// Plans the path toward one goal on the current map.
///
/// A complete route has `complete: true`; a world route toward terrain not read yet keeps its
/// usable part with `complete: false` so the caller can walk closer, while [`can_reach`] reports
/// [`Reachability::Unknown`] instead of [`Reachability::Unreachable`].
pub async fn plan_cell(
    io: &dyn GameIO,
    cancel: &CancellationToken,
    goal: Cell,
    options: MoveOptions<'_>,
) -> Result<MoveResult, MoveError> {
    let mut throwaway = create_move_session();
    let session = options.session.unwrap_or(&mut throwaway);
    let features = read_map_features(
        io,
        cancel,
        ReadFeaturesOptions {
            data: options.data,
            mode: options.mode,
            start: options.start,
            world_radius: options.world_radius,
            max_world_windows: options.max_world_windows,
            session: Some(session),
            expected_map_id: options.expected_map_id,
            goal: Some(goal),
        },
    )
    .await?;

    match features {
        ReadMapFeaturesResult::Unknown { map_id, reason } => Ok(MoveResult::Unknown(UnknownMove {
            map_id,
            goal,
            windows_read: 0,
            reason,
        })),
        ReadMapFeaturesResult::Features(MoveMapFeatures::World(map)) => {
            plan_world(*map, goal, options.mode, options.start, session)
        }
        ReadMapFeaturesResult::Features(MoveMapFeatures::Indoor(map)) => {
            plan_indoor(*map, goal, options.start, session)
        }
    }
}

/// Checks whether this map can take the party to `goal`.
///
/// Only a searched route may say [`Reachability::Unreachable`]: a map reply that could not be
/// read, a start off the grid, or a world goal beyond the windows read so far is
/// [`Reachability::Unknown`], so callers walk instead of refusing to (11-09, Fire-Powered Ship
/// 252).
pub async fn can_reach(
    io: &dyn GameIO,
    cancel: &CancellationToken,
    goal: Cell,
    options: MoveOptions<'_>,
) -> Reachability {
    match plan_cell(io, cancel, goal, options).await {
        Ok(MoveResult::Planned(planned)) => {
            if planned.complete {
                Reachability::Reachable
            } else {
                Reachability::Unknown
            }
        }
        Ok(MoveResult::Unreachable(_)) => Reachability::Unreachable,
        Ok(MoveResult::Unknown(_)) | Err(_) => {
            // Reading failed (malformed reply, missing layer, cancelled sleep). That is no
            // evidence that the goal is disconnected; let the caller try.
            Reachability::Unknown
        }
    }
}

/// Returns the game's own collision-aware route to `goal`, or empty when it has none. It knows
/// stairs inside a map, which the collision grid shows as walls (10-20, the Ship Graveyard's map
/// 215).
///
/// 10-27: only `theirs` counts. When the game's search finds nothing, the bridge falls back to
/// `SearchSimple`, a straight line through walls (map 261: `tries.used` was `"simple"` and the
/// party walked into the same walls for dozens of steps).
pub async fn game_route(
    io: &dyn GameIO,
    cancel: &CancellationToken,
    goal: Cell,
) -> Result<Vec<Cell>, MoveError> {
    let route = create_game_client(io, cancel)
        .route(goal, Some(true))
        .await?;
    if !route
        .tries
        .used
        .as_deref()
        .is_some_and(|used| used.starts_with("theirs"))
    {
        return Ok(Vec::new());
    }
    let mut path = route_cells(&route);
    let Some(&last) = path.last() else {
        return Ok(Vec::new());
    };
    if path.len() < 2 {
        return Ok(Vec::new());
    }
    if last == goal {
        return Ok(path);
    }
    // The search stops beside a cell it cannot stand on, such as an exit: one more step.
    let beside = (last[0] - goal[0]).abs() + (last[1] - goal[1]).abs() == 1;
    if beside {
        path.push(goal);
        Ok(path)
    } else {
        Ok(Vec::new())
    }
}

fn plan_world(
    features: WorldMapFeatures,
    goal: Cell,
    mode: Option<MoveMode>,
    start: Option<PlanStart>,
    session: &MoveSession,
) -> Result<MoveResult, MoveError> {
    let mut grid = features.grid;
    if let Some(start) = start {
        grid.center = start.cell;
    }
    let cuts = world_cuts(session, features.map_id);
    let mode = mode.unwrap_or(MoveMode::Walk);
    let rule = terrain_rule(mode == MoveMode::Ship, mode == MoveMode::Flying);
    let path = path_toward(&grid, goal, &rule, &cuts)?;
    let goal_value = value_at(&grid, goal);
    let entrances: HashSet<String> = features
        .entrances
        .iter()
        .map(|cell| cell_key(cell[0], cell[1]))
        .collect();

    let build_planned = |complete: bool| {
        let steps = path
            .iter()
            .copied()
            .map(|cell| MoveStep {
                cell,
                layer: None,
                kind: MoveStepKind::Walk,
            })
            .collect();
        MoveResult::Planned(PlannedMove {
            map_id: Some(features.map_id),
            goal,
            windows_read: features.windows_read,
            world: true,
            events: features.events.clone(),
            entrances: entrances.clone(),
            complete,
            path: steps,
            cells: path.clone(),
            dangers: Vec::new(),
            passages: Vec::new(),
            jumps: Vec::new(),
        })
    };

    if last_cell(&path) == Some(goal) && matches!(goal_value, Some(Some(_))) {
        return Ok(build_planned(true));
    }
    if goal_value.is_none() {
        // The goal lies beyond the terrain read so far; the path is useful, the answer is not.
        return Ok(build_planned(false));
    }
    if matches!(goal_value, Some(None)) {
        return Ok(MoveResult::Unknown(UnknownMove {
            map_id: Some(features.map_id),
            goal,
            windows_read: features.windows_read,
            reason: MoveUnknownReason::IncompleteTerrain {
                goal,
                detail: Some("目标格读不到地形".to_owned()),
            },
        }));
    }
    Ok(MoveResult::Unreachable(UnreachableMove {
        map_id: Some(features.map_id),
        goal,
        windows_read: features.windows_read,
        world: true,
        events: features.events,
        entrances,
        reason: no_path(goal, &path),
    }))
}

fn plan_indoor(
    features: IndoorMapFeatures,
    goal: Cell,
    start: Option<PlanStart>,
    session: &MoveSession,
) -> Result<MoveResult, MoveError> {
    let mut grid = features.grid;
    if let Some(start) = start {
        grid.center = start.cell;
        if let Some(layer) = start.layer
            && grid.heights.contains_key(&layer)
        {
            grid.z = layer;
        }
    }
    if !covers_layer(&grid, grid.center, grid.z) {
        return Ok(MoveResult::Unknown(UnknownMove {
            map_id: Some(features.map_id),
            goal,
            windows_read: features.windows_read,
            reason: MoveUnknownReason::StartOutsideGrid {
                start: grid.center,
                layer: Some(grid.z),
            },
        }));
    }
    if !covers_cell(&grid, goal) {
        return Ok(MoveResult::Unknown(UnknownMove {
            map_id: Some(features.map_id),
            goal,
            windows_read: features.windows_read,
            reason: MoveUnknownReason::IncompleteTerrain {
                goal,
                detail: Some("目标格不在读到的碰撞网格里".to_owned()),
            },
        }));
    }

    let cuts = layered_cuts(session, features.map_id);
    let empty_cuts = HashSet::new();
    let route = layered_route_avoiding(&grid, goal, &empty_cuts, &cuts)?;
    let entrances: HashSet<String> = features
        .entrances
        .iter()
        .map(|cell| cell_key(cell[0], cell[1]))
        .collect();
    if last_node_cell(&route.path) != Some(goal) {
        let cells: Vec<Cell> = route.path.iter().map(|node| [node[0], node[1]]).collect();
        return Ok(MoveResult::Unreachable(UnreachableMove {
            map_id: Some(features.map_id),
            goal,
            windows_read: features.windows_read,
            world: false,
            events: features.events,
            entrances,
            reason: no_path(goal, &cells),
        }));
    }

    let cells: Vec<Cell> = route.path.iter().map(|node| [node[0], node[1]]).collect();
    let steps = route_steps(&grid, &route.path, &features.jumps);
    let jumps = used_jumps(&features.jumps, &cells);
    let dangers = route.danger.iter().map(|node| [node[0], node[1]]).collect();
    let passages = route
        .passage
        .iter()
        .map(|node| [node[0], node[1]])
        .collect();
    Ok(MoveResult::Planned(PlannedMove {
        map_id: Some(features.map_id),
        goal,
        windows_read: features.windows_read,
        world: false,
        events: features.events,
        entrances,
        complete: true,
        path: steps,
        cells,
        dangers,
        passages,
        jumps,
    }))
}

fn no_path(goal: Cell, path: &[Cell]) -> NoPathReason {
    NoPathReason {
        goal,
        closest: last_cell(path).unwrap_or(goal),
    }
}

fn covers_layer(grid: &LayeredGrid, cell: Cell, layer: i32) -> bool {
    let (Ok(x), Ok(y)) = (usize::try_from(cell[0]), usize::try_from(cell[1])) else {
        return false;
    };
    grid.heights
        .get(&layer)
        .and_then(|rows| rows.get(y))
        .is_some_and(|row| x < row.chars().count())
}

fn covers_cell(grid: &LayeredGrid, cell: Cell) -> bool {
    let (Ok(x), Ok(y)) = (usize::try_from(cell[0]), usize::try_from(cell[1])) else {
        return false;
    };
    grid.heights
        .values()
        .any(|rows| rows.get(y).is_some_and(|row| x < row.chars().count()))
}

/// Returns `None` when `cell` is outside `grid.attr` bounds, `Some(None)` when the cell is in
/// bounds with unreadable (`null`) terrain, and `Some(Some(code))` when terrain is known.
fn value_at(grid: &CellGrid, cell: Cell) -> Option<CellValue> {
    let [x0, y0] = grid.origin;
    let y = usize::try_from(cell[1] - y0).ok()?;
    let row = grid.attr.get(y)?;
    let x = usize::try_from(cell[0] - x0).ok()?;
    row.get(x).copied()
}

fn last_cell(path: &[Cell]) -> Option<Cell> {
    path.last().copied()
}

fn last_node_cell(path: &[LayerNode]) -> Option<Cell> {
    path.last().map(|node| [node[0], node[1]])
}

/// Classifies each path node as a plain step, a jump or a forced/gimmick move.
fn route_steps(grid: &LayeredGrid, route: &[LayerNode], jumps: &[MapJump]) -> Vec<MoveStep> {
    let jump_edges: HashSet<String> = jump_moves(jumps)
        .into_iter()
        .map(|observed| edge_key(observed.from, observed.to))
        .collect();
    let mut steps = Vec::with_capacity(route.len());
    for (index, &node) in route.iter().enumerate() {
        let cell: Cell = [node[0], node[1]];
        let kind = if index == 0 {
            MoveStepKind::Walk
        } else {
            step_kind(grid, route[index - 1], node, &jump_edges)
        };
        steps.push(MoveStep {
            cell,
            layer: i32::try_from(node[2]).ok(),
            kind,
        });
    }
    steps
}

fn step_kind(
    grid: &LayeredGrid,
    from: LayerNode,
    to: LayerNode,
    jump_edges: &HashSet<String>,
) -> MoveStepKind {
    let from_cell: Cell = [from[0], from[1]];
    let to_cell: Cell = [to[0], to[1]];
    let matched_move = grid
        .moves
        .as_ref()
        .and_then(|moves| moves.get(&cell_key(from_cell[0], from_cell[1])))
        .and_then(|candidates| {
            candidates.iter().find(|candidate| {
                candidate.to == to_cell
                    && candidate.to_layer.map(i64::from).unwrap_or(from[2]) == to[2]
            })
        });
    if let Some(observed) = matched_move {
        match observed.kind.as_deref() {
            Some("conveyor") => return MoveStepKind::Conveyor,
            Some("fall") => return MoveStepKind::Fall,
            Some("jump") => return MoveStepKind::Jump,
            _ => {}
        }
        if observed.how.contains("传送带") {
            return MoveStepKind::Conveyor;
        }
        if observed.how.contains("掉下去") {
            return MoveStepKind::Fall;
        }
        if observed.how.contains("调查后跳") || observed.how.contains("跳石") {
            return MoveStepKind::Jump;
        }
    }
    if to[2] != from[2] {
        return MoveStepKind::Layer;
    }
    if jump_edges.contains(&edge_key(from_cell, to_cell)) {
        return MoveStepKind::Jump;
    }
    MoveStepKind::Walk
}

fn used_jumps(jumps: &[MapJump], cells: &[Cell]) -> Vec<MapJump> {
    let mut edges = HashSet::new();
    for pair in cells.windows(2) {
        edges.insert(edge_key(pair[0], pair[1]));
    }
    jumps
        .iter()
        .filter(|jump| {
            jump_moves(std::slice::from_ref(*jump))
                .into_iter()
                .any(|observed| edges.contains(&edge_key(observed.from, observed.to)))
        })
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use ffpr_data::Cell;
    use serde_json::{Value, json};
    use tokio_util::sync::CancellationToken;

    use super::{can_reach, game_route, plan_cell};
    use crate::move_::types::{
        MoveMode, MoveOptions, MoveResult, MoveStepKind, MoveUnknownReason, PlanStart, PlannedMove,
        Reachability, UnknownMove, UnreachableMove,
    };
    use crate::testing::move_maps::move_game_data;
    use crate::testing::move_replies::{
        cells_reply, cells_reply_at, collision_reply, empty_ground, entities_reply, no_entities,
        pos_reply,
    };
    use crate::testing::pilot::FakePilot;

    fn indoor_pilot(map_id: i64, player: Cell, rows: &[&str], entities: &[Value]) -> FakePilot {
        FakePilot::new()
            .on("pos", pos_reply(Some(map_id), Some(player), json!({})))
            .on("cells", empty_ground())
            .on(
                "collision",
                collision_reply(player, &[("GroundCollision", rows)], None),
            )
            .on("entities", entities_reply(entities))
    }

    fn planned(result: MoveResult) -> PlannedMove {
        match result {
            MoveResult::Planned(value) => value,
            other => panic!("期望 planned，实际 {other:?}"),
        }
    }

    fn unreachable(result: MoveResult) -> UnreachableMove {
        match result {
            MoveResult::Unreachable(value) => value,
            other => panic!("期望 unreachable，实际 {other:?}"),
        }
    }

    fn unknown(result: MoveResult) -> UnknownMove {
        match result {
            MoveResult::Unknown(value) => value,
            other => panic!("期望 unknown，实际 {other:?}"),
        }
    }

    #[tokio::test]
    async fn plan_cell_walks_around_a_wall_and_ends_on_the_goal() {
        let cancel = CancellationToken::new();
        let game = move_game_data();
        let rows = ["00000", "01110", "00000"];
        let pilot = indoor_pilot(100, [0, 1], &rows, &[]);

        let result = planned(
            plan_cell(&pilot, &cancel, [4, 1], MoveOptions::new(&game))
                .await
                .expect("plan_cell"),
        );

        assert!(result.complete);
        assert_eq!(result.cells.first(), Some(&[0, 1]));
        assert_eq!(result.cells.last(), Some(&[4, 1]));
        assert!(!result.cells.contains(&[1, 1]));
        assert!(
            result
                .path
                .iter()
                .all(|step| step.kind == MoveStepKind::Walk)
        );
    }

    #[tokio::test]
    async fn a_layered_route_changes_height_only_at_an_explicit_to_layer_cell() {
        let cancel = CancellationToken::new();
        let game = move_game_data();
        let bottom = ["0001", "0000"];
        let ground = ["0000", "0000"];
        let pilot = FakePilot::new()
            .on("pos", pos_reply(Some(101), Some([0, 0]), json!({})))
            .on("cells", empty_ground())
            .on(
                "collision",
                collision_reply(
                    [0, 0],
                    &[("BottomCollision", &bottom), ("GroundCollision", &ground)],
                    Some(0),
                ),
            )
            .on("entities", no_entities());

        let result = planned(
            plan_cell(&pilot, &cancel, [3, 0], MoveOptions::new(&game))
                .await
                .expect("plan_cell"),
        );

        let summary: Vec<_> = result
            .path
            .iter()
            .map(|step| (step.cell, step.layer, step.kind))
            .collect();
        assert_eq!(
            summary,
            vec![
                ([0, 0], Some(0), MoveStepKind::Walk),
                ([1, 0], Some(0), MoveStepKind::Walk),
                ([2, 0], Some(1), MoveStepKind::Layer),
                ([3, 0], Some(1), MoveStepKind::Walk),
            ],
        );
    }

    #[tokio::test]
    async fn a_half_wall_closes_its_own_side_but_the_party_can_walk_around_it() {
        let cancel = CancellationToken::new();
        let game = move_game_data();
        let rows = ["050", "000"];
        let pilot = indoor_pilot(102, [0, 0], &rows, &[]);

        let result = planned(
            plan_cell(&pilot, &cancel, [1, 0], MoveOptions::new(&game))
                .await
                .expect("plan_cell"),
        );

        assert_eq!(result.cells.get(1), Some(&[0, 1]));
        assert_eq!(result.cells.last(), Some(&[1, 0]));
    }

    #[tokio::test]
    async fn a_hidden_passage_is_used_only_when_ordinary_floor_cannot_reach_the_goal() {
        let cancel = CancellationToken::new();
        let game = move_game_data();
        let rows = ["101", "101", "101"];
        let pilot = indoor_pilot(103, [0, 1], &rows, &[]);

        let result = planned(
            plan_cell(&pilot, &cancel, [2, 1], MoveOptions::new(&game))
                .await
                .expect("plan_cell"),
        );

        assert!(result.cells.contains(&[1, 1]));
        assert_eq!(result.passages, vec![[1, 1]]);
    }

    #[tokio::test]
    async fn a_jump_stone_crosses_a_gap_the_walk_search_cannot() {
        let cancel = CancellationToken::new();
        let game = move_game_data();
        let rows = ["010"];
        let pilot = indoor_pilot(104, [0, 0], &rows, &[]);

        let result = planned(
            plan_cell(&pilot, &cancel, [2, 0], MoveOptions::new(&game))
                .await
                .expect("plan_cell"),
        );

        assert_eq!(result.cells, vec![[0, 0], [2, 0]]);
        let kinds: Vec<_> = result.path.iter().map(|step| step.kind).collect();
        assert_eq!(kinds, vec![MoveStepKind::Walk, MoveStepKind::Jump]);
        assert_eq!(result.jumps.len(), 1);
    }

    #[tokio::test]
    async fn a_static_damage_cell_is_used_only_when_no_safe_route_exists() {
        let cancel = CancellationToken::new();
        let game = move_game_data();
        let rows = ["111", "101", "111"];
        let pilot = indoor_pilot(109, [0, 1], &rows, &[]);

        let result = planned(
            plan_cell(&pilot, &cancel, [2, 1], MoveOptions::new(&game))
                .await
                .expect("plan_cell"),
        );

        assert_eq!(result.dangers, vec![[1, 1]]);
        assert_eq!(result.cells, vec![[0, 1], [1, 1], [2, 1]]);
    }

    #[tokio::test]
    async fn a_walled_off_indoor_goal_is_unreachable_not_unknown() {
        let cancel = CancellationToken::new();
        let game = move_game_data();
        let rows = ["00000", "01110", "01010", "01110", "00000"];
        let pilot = indoor_pilot(105, [0, 0], &rows, &[]);

        let result = unreachable(
            plan_cell(&pilot, &cancel, [2, 2], MoveOptions::new(&game))
                .await
                .expect("plan_cell"),
        );

        assert_eq!(result.reason.kind(), "no-path");
        assert_ne!(result.reason.closest, [2, 2]);
        assert_eq!(
            can_reach(&pilot, &cancel, [2, 2], MoveOptions::new(&game)).await,
            Reachability::Unreachable,
        );
    }

    #[tokio::test]
    async fn a_goal_outside_the_collision_grid_is_unknown_not_unreachable() {
        let cancel = CancellationToken::new();
        let game = move_game_data();
        let rows = ["000", "000", "000"];
        let pilot = indoor_pilot(106, [0, 0], &rows, &[]);

        let result = unknown(
            plan_cell(&pilot, &cancel, [9, 9], MoveOptions::new(&game))
                .await
                .expect("plan_cell"),
        );

        assert!(matches!(
            result.reason,
            MoveUnknownReason::IncompleteTerrain { .. }
        ));
        assert_eq!(
            can_reach(&pilot, &cancel, [9, 9], MoveOptions::new(&game)).await,
            Reachability::Unknown,
        );
    }

    #[tokio::test]
    async fn unreadable_collision_makes_both_plan_cell_and_can_reach_unknown() {
        let cancel = CancellationToken::new();
        let game = move_game_data();
        let pilot = FakePilot::new()
            .on("pos", pos_reply(Some(107), Some([0, 0]), json!({})))
            .on("cells", empty_ground())
            .on("collision", json!({ "ok": false, "error": "碰撞层没读到" }));

        let result = unknown(
            plan_cell(&pilot, &cancel, [1, 1], MoveOptions::new(&game))
                .await
                .expect("plan_cell"),
        );

        assert!(matches!(
            result.reason,
            MoveUnknownReason::CollisionUnreadable { .. }
        ));
        assert_eq!(
            can_reach(&pilot, &cancel, [1, 1], MoveOptions::new(&game)).await,
            Reachability::Unknown,
        );
    }

    #[tokio::test]
    async fn a_map_missing_from_static_data_is_unknown_not_a_live_data_only_plan() {
        let cancel = CancellationToken::new();
        let game = move_game_data();
        let pilot = FakePilot::new()
            .on("pos", pos_reply(Some(999), Some([0, 0]), json!({})))
            .on("cells", empty_ground())
            .on(
                "collision",
                collision_reply([0, 0], &[("GroundCollision", &["000"])], None),
            );

        let result = unknown(
            plan_cell(&pilot, &cancel, [1, 0], MoveOptions::new(&game))
                .await
                .expect("plan_cell"),
        );

        assert!(matches!(
            result.reason,
            MoveUnknownReason::StaticMapMissing { .. }
        ));
        assert_eq!(
            can_reach(&pilot, &cancel, [1, 0], MoveOptions::new(&game)).await,
            Reachability::Unknown,
        );
    }

    #[tokio::test]
    async fn world_planning_reads_another_window_and_reaches_a_goal_beyond_the_first() {
        let cancel = CancellationToken::new();
        let game = move_game_data();
        const ROW: [Option<i64>; 5] = [Some(0), Some(0), Some(0), Some(0), Some(0)];
        let window: &[&[Option<i64>]] = &[&ROW, &ROW, &ROW, &ROW, &ROW];
        let pilot = FakePilot::new()
            .on("pos", pos_reply(Some(1), Some([0, 0]), json!({})))
            .when(
                "cells",
                |fields| fields.contains_key("at"),
                cells_reply_at([0, 0], [0, -2], window, Some([2, 0])),
            )
            .on(
                "cells",
                cells_reply_at([0, 0], [-2, -2], window, Some([0, 0])),
            )
            .on("entities", no_entities());

        let mut opts = MoveOptions::new(&game);
        opts.mode = Some(MoveMode::Walk);
        opts.world_radius = Some(2);
        opts.max_world_windows = Some(4);
        let result = planned(
            plan_cell(&pilot, &cancel, [4, 0], opts)
                .await
                .expect("plan_cell"),
        );

        assert!(result.complete);
        assert_eq!(result.windows_read, 2);
        assert_eq!(result.cells.last(), Some(&[4, 0]));
    }

    #[tokio::test]
    async fn a_world_goal_beyond_the_window_limit_is_partial_and_can_reach_says_unknown() {
        let cancel = CancellationToken::new();
        let game = move_game_data();
        const ROW: [Option<i64>; 5] = [Some(0), Some(0), Some(0), Some(0), Some(0)];
        let window: &[&[Option<i64>]] = &[&ROW, &ROW, &ROW, &ROW, &ROW];
        let pilot = FakePilot::new()
            .on("pos", pos_reply(Some(1), Some([0, 0]), json!({})))
            .on(
                "cells",
                cells_reply_at([0, 0], [-2, -2], window, Some([0, 0])),
            )
            .on("entities", no_entities());

        let mut opts = MoveOptions::new(&game);
        opts.world_radius = Some(2);
        opts.max_world_windows = Some(1);
        let result = planned(
            plan_cell(&pilot, &cancel, [4, 0], opts)
                .await
                .expect("plan_cell"),
        );

        assert!(!result.complete);
        assert_eq!(result.windows_read, 1);

        let mut opts2 = MoveOptions::new(&game);
        opts2.world_radius = Some(2);
        opts2.max_world_windows = Some(1);
        assert_eq!(
            can_reach(&pilot, &cancel, [4, 0], opts2).await,
            Reachability::Unknown,
        );
    }

    #[tokio::test]
    async fn an_unreadable_world_goal_cell_is_unknown_not_unreachable() {
        let cancel = CancellationToken::new();
        let game = move_game_data();
        let row = [Some(3), Some(3), None, Some(3), Some(3)];
        let pilot = FakePilot::new()
            .on("pos", pos_reply(Some(1), Some([0, 0]), json!({})))
            .on("cells", cells_reply([0, 0], [0, 0], &[&row]))
            .on("entities", no_entities());

        let mut opts = MoveOptions::new(&game);
        opts.world_radius = Some(2);
        opts.max_world_windows = Some(1);
        let result = unknown(
            plan_cell(&pilot, &cancel, [2, 0], opts)
                .await
                .expect("plan_cell"),
        );

        assert!(matches!(
            result.reason,
            MoveUnknownReason::IncompleteTerrain { .. }
        ));

        let mut opts2 = MoveOptions::new(&game);
        opts2.world_radius = Some(2);
        opts2.max_world_windows = Some(1);
        assert_eq!(
            can_reach(&pilot, &cancel, [2, 0], opts2).await,
            Reachability::Unknown,
        );
    }

    #[tokio::test]
    async fn a_hypothetical_landing_can_be_checked_without_moving_the_party() {
        let cancel = CancellationToken::new();
        let game = move_game_data();
        let rows = ["000", "000", "000"];
        let pilot = indoor_pilot(108, [0, 0], &rows, &[]);

        let mut opts = MoveOptions::new(&game);
        opts.start = Some(PlanStart {
            cell: [2, 2],
            layer: Some(1),
        });
        let result = planned(
            plan_cell(&pilot, &cancel, [0, 0], opts)
                .await
                .expect("plan_cell"),
        );

        assert_eq!(result.cells.first(), Some(&[2, 2]));
        assert_eq!(result.cells.last(), Some(&[0, 0]));

        let mut opts2 = MoveOptions::new(&game);
        opts2.start = Some(PlanStart {
            cell: [2, 2],
            layer: Some(1),
        });
        assert_eq!(
            can_reach(&pilot, &cancel, [0, 0], opts2).await,
            Reachability::Reachable,
        );

        let mut opts3 = MoveOptions::new(&game);
        opts3.start = Some(PlanStart {
            cell: [9, 9],
            layer: Some(1),
        });
        assert_eq!(
            can_reach(&pilot, &cancel, [0, 0], opts3).await,
            Reachability::Unknown,
        );
    }

    #[tokio::test]
    async fn game_route_trusts_only_the_games_collision_aware_search_never_its_straight_fallback() {
        let cancel = CancellationToken::new();
        let pilot = FakePilot::new().on(
            "route",
            vec![
                json!({
                    "ok": true,
                    "route": {
                        "from": [0, 0],
                        "cells": [[0, 0], [16, 0], [32, 0]],
                        "tries": { "used": "theirs" },
                    },
                }),
                json!({
                    "ok": true,
                    "route": {
                        "from": [0, 0],
                        "cells": [[0, 0], [16, 0], [32, 0]],
                        "tries": { "used": "simple" },
                    },
                }),
            ],
        );

        assert_eq!(
            game_route(&pilot, &cancel, [2, 0])
                .await
                .expect("game_route theirs"),
            vec![[0, 0], [1, 0], [2, 0]],
        );
        assert_eq!(
            game_route(&pilot, &cancel, [2, 0])
                .await
                .expect("game_route simple"),
            Vec::<Cell>::new(),
        );
    }
}
