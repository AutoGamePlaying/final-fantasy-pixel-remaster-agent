//! Mutable state for exactly one move (`docs/game-split.md` §1 `MoveSession`, §3.1 and §7
//! item 3). Cuts are directed and scoped by map and height. Nothing here reads, writes or imports
//! an atlas.
//!
//! Corresponds to TypeScript `src/skills/move/session.ts`.

use std::collections::{HashMap, HashSet};

use ffpr_data::{Cell, ObservedMove, cell_key, edge_key};

use super::types::{BlockedStep, BlockedTarget, CutConfidence, MoveSession, SessionCut};

/// Creates a fresh empty session for one move.
pub fn create_move_session() -> MoveSession {
    MoveSession::default()
}

/// Records one refused step in the session.
///
/// 11-03: a confirmed directed cut survives every replan in this move, avoiding repeated
/// collisions. 11-09: the same step on another height remains open. 11-10: an event or entrance
/// refusal is timing evidence, never a permanent wall. Unverified cuts are eligible for live
/// revalidation.
pub fn record_blocked_step(session: &mut MoveSession, step: BlockedStep) -> bool {
    if matches!(
        step.target,
        Some(BlockedTarget::Event | BlockedTarget::Entrance)
    ) {
        return false;
    }
    let edge = edge_key(step.from, step.to);
    let existing_index = session.cuts.iter().position(|cut| {
        cut.map_id == step.map_id && cut.layer == step.layer && edge_key(cut.from, cut.to) == edge
    });
    let confidence = step.confidence.unwrap_or(CutConfidence::Confirmed);
    let Some(index) = existing_index else {
        session.cuts.push(SessionCut {
            map_id: step.map_id,
            from: step.from,
            to: step.to,
            layer: step.layer,
            confidence,
        });
        return true;
    };
    if let Some(existing) = session.cuts.get_mut(index)
        && existing.confidence == CutConfidence::Unverified
        && confidence == CutConfidence::Confirmed
    {
        existing.confidence = confidence;
        return true;
    }
    false
}

/// Records an observed move (conveyor, fall, jump, layer change) on `map_id`, deduplicating.
pub fn record_observed_move(session: &mut MoveSession, map_id: i64, observed_move: ObservedMove) {
    let target_edge = edge_key(observed_move.from, observed_move.to);
    let duplicate = session.observations.get(&map_id).is_some_and(|moves| {
        moves.iter().any(|known| {
            edge_key(known.from, known.to) == target_edge
                && known.kind == observed_move.kind
                && known.how == observed_move.how
                && known.layer == observed_move.layer
                && known.to_layer == observed_move.to_layer
        })
    });
    if !duplicate {
        session
            .observations
            .entry(map_id)
            .or_default()
            .push(observed_move);
    }
}

/// Removes recorded cuts for `map_id`, or all cuts when `map_id` is `None`.
pub fn clear_blocked_steps(session: &mut MoveSession, map_id: Option<i64>) {
    session
        .cuts
        .retain(|cut| map_id.is_some_and(|id| cut.map_id != id));
}

/// Removes only unverified cuts contradicted by a fresh grid; confirmed cuts survive replans.
///
/// 11-09, map 252: one temporary NPC turned (9,13)→(9,14) into a permanent wall; a later grid
/// that shows the edge open revalidates that record instead of closing the corridor forever.
pub fn revalidate_blocked_steps(
    session: &mut MoveSession,
    map_id: i64,
    mut still_blocked: impl FnMut(&SessionCut) -> bool,
) -> Vec<SessionCut> {
    let removed: Vec<SessionCut> = session
        .cuts
        .iter()
        .filter(|cut| {
            cut.map_id == map_id
                && cut.confidence == CutConfidence::Unverified
                && !still_blocked(cut)
        })
        .cloned()
        .collect();
    if !removed.is_empty() {
        let keys: HashSet<String> = removed.iter().map(cut_key).collect();
        session.cuts.retain(|cut| !keys.contains(&cut_key(cut)));
    }
    removed
}

/// Unlayered directed cut keys for world-map search on `map_id`.
pub fn world_cuts(session: &MoveSession, map_id: i64) -> HashSet<String> {
    session
        .cuts
        .iter()
        .filter(|cut| cut.map_id == map_id && cut.layer.is_none())
        .map(|cut| edge_key(cut.from, cut.to))
        .collect()
}

/// Height-scoped directed cut keys for indoor layered search on `map_id`.
pub fn layered_cuts(session: &MoveSession, map_id: i64) -> HashMap<i32, HashSet<String>> {
    let mut cuts: HashMap<i32, HashSet<String>> = HashMap::new();
    for cut in &session.cuts {
        // 11-09: an unknown indoor height cannot be allowed to close the same cell on every floor.
        if cut.map_id != map_id {
            continue;
        }
        let Some(layer) = cut.layer else {
            continue;
        };
        cuts.entry(layer)
            .or_default()
            .insert(edge_key(cut.from, cut.to));
    }
    cuts
}

/// Returns `true` when `cut` starts or ends at `cell`.
pub fn cut_touches_cell(cut: &SessionCut, cell: Cell) -> bool {
    let key = cell_key(cell[0], cell[1]);
    cell_key(cut.from[0], cut.from[1]) == key || cell_key(cut.to[0], cut.to[1]) == key
}

fn cut_key(cut: &SessionCut) -> String {
    match cut.layer {
        Some(layer) => format!("{}:{}:{}", cut.map_id, layer, edge_key(cut.from, cut.to)),
        None => format!("{}:world:{}", cut.map_id, edge_key(cut.from, cut.to)),
    }
}

#[cfg(test)]
mod tests {
    use ffpr_data::ObservedMove;

    use super::{
        clear_blocked_steps, create_move_session, cut_touches_cell, layered_cuts,
        record_blocked_step, record_observed_move, revalidate_blocked_steps, world_cuts,
    };
    use crate::move_::types::{BlockedStep, BlockedTarget, CutConfidence};

    #[test]
    fn event_and_entrance_refusals_are_timing_evidence_never_cuts() {
        let mut session = create_move_session();

        assert!(!record_blocked_step(
            &mut session,
            BlockedStep {
                map_id: 7,
                from: [1, 1],
                to: [1, 2],
                layer: Some(1),
                confidence: None,
                target: Some(BlockedTarget::Event),
            },
        ));
        assert!(!record_blocked_step(
            &mut session,
            BlockedStep {
                map_id: 7,
                from: [1, 1],
                to: [1, 2],
                layer: Some(1),
                confidence: None,
                target: Some(BlockedTarget::Entrance),
            },
        ));
        assert_eq!(session.cuts.len(), 0);
    }

    #[test]
    fn a_cut_is_scoped_by_map_height_and_direction() {
        let mut session = create_move_session();
        record_blocked_step(
            &mut session,
            BlockedStep {
                map_id: 54,
                from: [4, 4],
                to: [5, 4],
                layer: Some(1),
                confidence: None,
                target: None,
            },
        );
        record_blocked_step(
            &mut session,
            BlockedStep {
                map_id: 55,
                from: [4, 4],
                to: [5, 4],
                layer: Some(1),
                confidence: None,
                target: None,
            },
        );

        let layer_one = layered_cuts(&session, 54);
        assert_eq!(
            layer_one.get(&1).map(|edges| edges.contains("4,4>5,4")),
            Some(true),
        );
        assert!(!layer_one.contains_key(&0));
        assert_eq!(
            layered_cuts(&session, 55)
                .get(&1)
                .map(|edges| edges.contains("4,4>5,4")),
            Some(true),
        );
        assert_eq!(world_cuts(&session, 54).len(), 0);
        let cut = session.cuts.first().expect("recorded cut");
        assert!(cut_touches_cell(cut, [5, 4]));
    }

    #[test]
    fn a_confirmed_cut_survives_replanning_while_an_unverified_one_can_be_revalidated() {
        let mut session = create_move_session();
        record_blocked_step(
            &mut session,
            BlockedStep {
                map_id: 9,
                from: [0, 0],
                to: [1, 0],
                layer: Some(1),
                confidence: None,
                target: None,
            },
        );
        record_blocked_step(
            &mut session,
            BlockedStep {
                map_id: 9,
                from: [0, 1],
                to: [1, 1],
                layer: Some(1),
                confidence: Some(CutConfidence::Unverified),
                target: None,
            },
        );

        let removed = revalidate_blocked_steps(&mut session, 9, |cut| cut.from[1] == 0);

        assert_eq!(removed.len(), 1);
        assert_eq!(removed.first().map(|cut| cut.from), Some([0, 1]));
        let remaining: Vec<_> = session.cuts.iter().map(|cut| cut.from).collect();
        assert_eq!(remaining, vec![[0, 0]]);
    }

    #[test]
    fn observations_deduplicate_and_clearing_one_map_keeps_another_maps_cuts() {
        let mut session = create_move_session();
        let observed = ObservedMove {
            from: [2, 2],
            to: [3, 2],
            how: "传送带".to_owned(),
            kind: Some("conveyor".to_owned()),
            layer: Some(1),
            ..ObservedMove::default()
        };
        record_observed_move(&mut session, 5, observed.clone());
        record_observed_move(&mut session, 5, observed);
        record_blocked_step(
            &mut session,
            BlockedStep {
                map_id: 5,
                from: [0, 0],
                to: [1, 0],
                layer: Some(1),
                confidence: None,
                target: None,
            },
        );
        record_blocked_step(
            &mut session,
            BlockedStep {
                map_id: 6,
                from: [0, 0],
                to: [1, 0],
                layer: Some(1),
                confidence: None,
                target: None,
            },
        );

        assert_eq!(session.observations.get(&5).map(Vec::len), Some(1));
        clear_blocked_steps(&mut session, Some(5));
        let map_ids: Vec<_> = session.cuts.iter().map(|cut| cut.map_id).collect();
        assert_eq!(map_ids, vec![6]);
        clear_blocked_steps(&mut session, None);
        assert_eq!(session.cuts.len(), 0);
    }
}
