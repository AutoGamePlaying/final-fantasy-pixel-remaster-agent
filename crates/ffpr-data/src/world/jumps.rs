//! Directed same-map jump edges and stand cells used by the pure route and region searches
//! (`docs/rust-plan.md` §2).
//!
//! Corresponds to `src/data/world/jumps.ts`.

use std::collections::HashSet;

use crate::export::jumps::jump_delta;
use crate::export::types::{JumpFacing, JumpKind, MapJump};

use super::nav::{Cell, ObservedMove};

/// Returns the stand cell in front of a jump trigger.
///
/// A step jump is entered in front of its trigger; a touch jump is used from that cell.
pub fn jump_stand(jump: &MapJump) -> Cell {
    let [dx, dy] = jump_delta(jump.facing);
    [jump.cell[0] - dx, jump.cell[1] - dy]
}

/// Converts exported jumps into directed stand-to-landing moves, deduplicated by endpoints.
pub fn jump_moves(jumps: &[MapJump]) -> Vec<ObservedMove> {
    let mut seen = HashSet::new();
    let mut moves = Vec::new();
    let mut add = |from: Cell, land: Cell| {
        if !seen.insert((from, land)) {
            return;
        }
        moves.push(ObservedMove {
            from,
            to: land,
            how: "调查后跳".to_owned(),
            kind: Some("jump".to_owned()),
            to_layer: None,
            layer: None,
            count: None,
            at: None,
        });
    };
    for jump in jumps {
        add(jump_stand(jump), jump.land);
        // A step with no walkable stand can still be triggered by another jump landing on it.
        if jump.kind == JumpKind::Step {
            add(jump.cell, jump.land);
        }
    }
    moves
}

fn direction_between(from: Cell, to: Cell) -> Option<JumpFacing> {
    if from[0] == to[0] && from[1] != to[1] {
        return Some(if to[1] < from[1] {
            JumpFacing::Up
        } else {
            JumpFacing::Down
        });
    }
    if from[1] == to[1] && from[0] != to[0] {
        return Some(if to[0] < from[0] {
            JumpFacing::Left
        } else {
            JumpFacing::Right
        });
    }
    None
}

/// Converts observed touch links into jumps; an unusable trigger uses its standable neighbour.
pub fn jumps_from_observed(
    moves: &[ObservedMove],
    mut is_walkable: impl FnMut(Cell) -> bool,
) -> Vec<MapJump> {
    let mut jumps = Vec::new();
    let mut seen = HashSet::new();
    for observed in moves {
        if !observed.how.contains("调查后跳") || observed.kind.as_deref() == Some("jump") {
            continue;
        }
        let from = observed.from;
        let to = observed.to;
        let mut stand = is_walkable(from).then_some(from);
        if stand.is_none() {
            for [dx, dy] in [[1, 0], [-1, 0], [0, 1], [0, -1]] {
                let neighbour = [from[0] + dx, from[1] + dy];
                if is_walkable(neighbour) {
                    stand = Some(neighbour);
                    break;
                }
            }
        }
        let Some(stand) = stand else {
            continue;
        };
        let facing = if stand == from {
            direction_between(from, to)
        } else {
            direction_between(stand, from)
        };
        let Some(facing) = facing else {
            continue;
        };
        let cell = if stand == from {
            let [dx, dy] = jump_delta(facing);
            let trigger = [from[0] + dx, from[1] + dy];
            if trigger == to {
                continue;
            }
            trigger
        } else {
            from
        };
        if !seen.insert((cell, facing, to)) {
            continue;
        }
        jumps.push(MapJump {
            cell,
            kind: JumpKind::Touch,
            facing,
            land: to,
            script: "atlas-link".to_owned(),
        });
    }
    jumps
}

/// Returns `true` when an observed move represents a jump edge rather than plain walking.
pub fn is_jump_move(observed: &ObservedMove) -> bool {
    observed.kind.as_deref() == Some("jump")
        || observed.how.contains("跳石")
        || observed.how.contains("调查后跳")
}

#[cfg(test)]
mod tests {
    use crate::export::types::{JumpFacing, JumpKind, MapJump};

    use super::super::nav::ObservedMove;
    use super::{is_jump_move, jump_moves, jump_stand, jumps_from_observed};

    #[test]
    fn jump_stand_and_step_jump_moves_cover_all_facings_and_deduplicate() {
        let up = MapJump {
            cell: [2, 1],
            kind: JumpKind::Touch,
            facing: JumpFacing::Up,
            land: [2, 0],
            script: "sc_up".to_owned(),
        };
        let right = MapJump {
            cell: [2, 1],
            kind: JumpKind::Step,
            facing: JumpFacing::Right,
            land: [4, 1],
            script: "sc_right".to_owned(),
        };
        let down = MapJump {
            cell: [2, 1],
            kind: JumpKind::Touch,
            facing: JumpFacing::Down,
            land: [2, 3],
            script: "sc_down".to_owned(),
        };
        let left = MapJump {
            cell: [2, 1],
            kind: JumpKind::Touch,
            facing: JumpFacing::Left,
            land: [0, 1],
            script: "sc_left".to_owned(),
        };
        assert_eq!(jump_stand(&up), [2, 2]);
        assert_eq!(jump_stand(&right), [1, 1]);
        assert_eq!(jump_stand(&down), [2, 0]);
        assert_eq!(jump_stand(&left), [3, 1]);

        let moves = jump_moves(&[right.clone(), right]);
        assert_eq!(moves.len(), 2);
        assert_eq!(moves[0].from, [1, 1]);
        assert_eq!(moves[0].to, [4, 1]);
        assert_eq!(moves[1].from, [2, 1]);
        assert_eq!(moves[1].to, [4, 1]);
        assert!(is_jump_move(&moves[0]));
    }

    #[test]
    fn jumps_from_observed_handles_walkable_origin_one_step_skip_and_filters() {
        let moves = vec![
            ObservedMove {
                from: [1, 2],
                to: [4, 2],
                how: "调查后跳".to_owned(),
                ..ObservedMove::default()
            },
            // Adjacent 1-cell jump from a walkable origin has trigger == to and is skipped.
            ObservedMove {
                from: [1, 2],
                to: [2, 2],
                how: "调查后跳".to_owned(),
                ..ObservedMove::default()
            },
            // Already kind == "jump" is ignored by jumps_from_observed.
            ObservedMove {
                from: [1, 2],
                to: [4, 2],
                how: "调查后跳".to_owned(),
                kind: Some("jump".to_owned()),
                ..ObservedMove::default()
            },
        ];
        let jumps = jumps_from_observed(&moves, |cell| cell == [1, 2]);
        assert_eq!(
            jumps,
            vec![MapJump {
                cell: [2, 2],
                kind: JumpKind::Touch,
                facing: JumpFacing::Right,
                land: [4, 2],
                script: "atlas-link".to_owned(),
            }]
        );
        assert!(is_jump_move(&ObservedMove {
            how: "踩跳石".to_owned(),
            ..ObservedMove::default()
        }));
        assert!(!is_jump_move(&ObservedMove {
            how: "走不过去".to_owned(),
            ..ObservedMove::default()
        }));
    }
}
