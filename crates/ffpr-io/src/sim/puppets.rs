//! Puppet execution for the offline fake game (`docs/migration-plan.md` §2 principles 1–2, §6 M4,
//! §9; `docs/rust-plan.md` §2 R2).
//!
//! Corresponds to TypeScript `src/io/sim/puppets.ts`. `SetPuppet`/`ExecPuppet` bind map entities
//! or the party to script subroutines; the subroutines move them with `Move`/`MoveTo`/`SetPos`/
//! `Lerp`. This module replays exactly the moves `ffpr_data` parsed and stops on every unknown
//! form instead of guessing a landing.
//!
//! Entity `-1001` is the composite party actor; entities `-1..-5` are the individual actors used
//! by split-party cutscenes, and `-1` is the leader. Moving `-1` moves the party (and a riding
//! vehicle); moving `-2..-5` does not. This replaced the old guess that a puppet standing on the
//! party's cell was the mount: map 577's cutscene moves the leader to `(15,68)` while `-1001` is
//! hidden, and the real machine shows the party there afterwards (task 57, 11-23).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use ffpr_data::{
    CellTuple, GameMap, PLAYER_PUPPET_ENTITY, PuppetAxis, PuppetDirection, PuppetEntity,
    PuppetMove, PuppetMoveToTarget, PuppetPositionTarget, PuppetProgram, map_layer_at,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::repository::GameRepository;
use super::state::{GameState, SimStateError};
use super::types::{Facing, VehicleState};

/// Errors returned while executing puppet subroutines.
///
/// Chinese error messages match `src/io/sim/puppets.ts` verbatim.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{0}")]
pub struct SimPuppetError(pub String);

impl SimPuppetError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl From<SimStateError> for SimPuppetError {
    fn from(error: SimStateError) -> Self {
        Self(error.0)
    }
}

/// Map, cell, floor layer, and facing of a puppet actor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PuppetActorPosition {
    pub map_id: i64,
    pub cell: CellTuple,
    pub layer: Option<i64>,
    pub facing: Facing,
}

struct PuppetBinding {
    slot: i64,
    entity: PuppetEntity,
    program: PuppetProgram,
    executed: bool,
}

#[derive(Debug, Clone, Copy)]
struct ActorState {
    map_id: i64,
    cell: CellTuple,
    layer: Option<i64>,
    facing: Facing,
}

impl ActorState {
    const fn position(self) -> PuppetActorPosition {
        PuppetActorPosition {
            map_id: self.map_id,
            cell: self.cell,
            layer: self.layer,
            facing: self.facing,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KnownPuppetEntity {
    Player,
    Entity(i64),
}

const fn direction_step(direction: PuppetDirection) -> CellTuple {
    match direction {
        PuppetDirection::Up => [0, -1],
        PuppetDirection::Right => [1, 0],
        PuppetDirection::Down => [0, 1],
        PuppetDirection::Left => [-1, 0],
    }
}

const fn facing_of_direction(direction: PuppetDirection) -> Facing {
    match direction {
        PuppetDirection::Up => Facing::Up,
        PuppetDirection::Right => Facing::Right,
        PuppetDirection::Down => Facing::Down,
        PuppetDirection::Left => Facing::Left,
    }
}

/// The leader actor of a split party; entity `-1001` is the composite actor.
const PARTY_LEADER_ENTITY: i64 = -1;

struct PuppetRuntimeInner {
    state: GameState,
    repository: GameRepository,
    bindings: HashMap<i64, PuppetBinding>,
    actors: HashMap<i64, ActorState>,
    /// Set between `HidePlayer`/`Hide(-1001)` and `ShowPlayer`/`Show(-1001)`: `-1` is the visible
    /// leader.
    split_party: bool,
}

impl PuppetRuntimeInner {
    fn bind(&mut self, slot: i64, entity: PuppetEntity, program: PuppetProgram) {
        self.bindings.insert(
            slot,
            PuppetBinding {
                slot,
                entity,
                program,
                executed: false,
            },
        );
    }

    fn execute(&mut self) -> Result<(), SimPuppetError> {
        let mut pending_slots: Vec<i64> = self
            .bindings
            .values()
            .filter(|binding| !binding.executed)
            .map(|binding| binding.slot)
            .collect();
        pending_slots.sort_unstable();

        for slot in pending_slots {
            let Some(binding) = self.bindings.get_mut(&slot) else {
                continue;
            };
            binding.executed = true;
            let entity = binding.entity.clone();
            let program = binding.program.clone();

            if let Some(issue) = &program.issue {
                let detail = format!(
                    "假游戏不支持木偶子程序 {}（{}）：{issue}",
                    program.entry_point,
                    describe_entity(&entity)
                );
                if self.moves_party(&entity) {
                    return Err(SimPuppetError::new(detail));
                }
                self.state.note(format!("{detail}，NPC 动作跳过"));
                continue;
            }
            for puppet_move in &program.moves {
                self.apply_move(&entity, puppet_move, program.entry_point)?;
            }
        }
        Ok(())
    }

    fn finish(&mut self) {
        self.bindings.clear();
        self.split_party = false;
    }

    fn actor_position(&mut self, entity_id: i64) -> Option<PuppetActorPosition> {
        if entity_id == PARTY_LEADER_ENTITY {
            return self.position_of_entity(entity_id);
        }
        self.actor_for(entity_id).map(ActorState::position)
    }

    fn apply_move(
        &mut self,
        entity: &PuppetEntity,
        puppet_move: &PuppetMove,
        entry_point: i64,
    ) -> Result<(), SimPuppetError> {
        if let PuppetMove::Unknown {
            instruction_index,
            mnemonic,
            reason,
        } = puppet_move
        {
            let detail = format!(
                "假游戏不支持木偶移动 {mnemonic}（子程序 {entry_point} 第 {instruction_index} 条）：{reason}"
            );
            if self.moves_party(entity) {
                return Err(SimPuppetError::new(detail));
            }
            self.state.note(format!("{detail}，NPC 动作跳过"));
            return Ok(());
        }
        let known = match entity {
            PuppetEntity::Player => KnownPuppetEntity::Player,
            PuppetEntity::Entity { entity_id } => KnownPuppetEntity::Entity(*entity_id),
            PuppetEntity::Unknown { reason } => {
                return Err(SimPuppetError::new(format!(
                    "假游戏不支持木偶移动：{reason}"
                )));
            }
        };
        match puppet_move {
            PuppetMove::Move {
                direction, cells, ..
            } => self.apply_relative_move(known, *direction, *cells),
            PuppetMove::MoveTo {
                axis,
                target,
                layer,
                ..
            } => self.apply_move_to(known, *axis, target, *layer),
            PuppetMove::SetPos {
                position, layer, ..
            } => self.apply_set_pos(known, position, *layer),
            PuppetMove::Lerp { cell, layer, .. } => self.apply_lerp(known, *cell, *layer),
            PuppetMove::Route { cell, layer, .. } => self.apply_route(known, *cell, *layer),
            PuppetMove::LookAt { direction, .. } => {
                self.apply_facing(known, *direction);
                Ok(())
            }
            PuppetMove::Orient { target, .. } => self.apply_orient(known, target),
            PuppetMove::Visibility { visible, .. } => self.apply_visibility(known, *visible),
            PuppetMove::Unknown { .. } => Ok(()),
        }
    }

    fn set_player_visible(&mut self, visible: bool) -> Result<(), SimPuppetError> {
        self.split_party = !visible;
        if !visible {
            return Ok(());
        }
        if let Some(leader) = self.actors.get(&PARTY_LEADER_ENTITY).copied() {
            self.move_party_to(leader.cell, leader.layer)?;
        }
        Ok(())
    }

    fn apply_visibility(
        &mut self,
        entity: KnownPuppetEntity,
        visible: bool,
    ) -> Result<(), SimPuppetError> {
        match entity {
            KnownPuppetEntity::Player => self.set_player_visible(visible),
            KnownPuppetEntity::Entity(entity_id) => {
                if entity_id < 0 {
                    return Ok(());
                }
                let Some(actor) = self.actor_for(entity_id) else {
                    return Ok(());
                };
                self.state
                    .set_entity_position(actor.map_id, entity_id, actor.cell);
                self.state
                    .set_entity_active(actor.map_id, entity_id, visible)?;
                Ok(())
            }
        }
    }

    fn moves_party(&self, entity: &PuppetEntity) -> bool {
        match entity {
            PuppetEntity::Player => true,
            PuppetEntity::Entity { entity_id } => {
                *entity_id == PARTY_LEADER_ENTITY && self.split_party
            }
            PuppetEntity::Unknown { .. } => false,
        }
    }

    fn moves_party_known(&self, entity: KnownPuppetEntity) -> bool {
        match entity {
            KnownPuppetEntity::Player => true,
            KnownPuppetEntity::Entity(entity_id) => {
                entity_id == PARTY_LEADER_ENTITY && self.split_party
            }
        }
    }

    fn apply_relative_move(
        &mut self,
        entity: KnownPuppetEntity,
        direction: PuppetDirection,
        cells: i64,
    ) -> Result<(), SimPuppetError> {
        let step = direction_step(direction);
        for _ in 0..cells {
            if self.moves_party_known(entity) {
                let position = self.state.snapshot().position;
                self.move_party_to(
                    [position.cell[0] + step[0], position.cell[1] + step[1]],
                    position.layer,
                )?;
                continue;
            }
            let KnownPuppetEntity::Entity(entity_id) = entity else {
                continue;
            };
            let Some(actor) = self.actor_for(entity_id) else {
                continue;
            };
            self.move_actor(
                entity_id,
                [actor.cell[0] + step[0], actor.cell[1] + step[1]],
                actor.layer,
                facing_of_direction(direction),
            );
        }
        Ok(())
    }

    fn apply_move_to(
        &mut self,
        entity: KnownPuppetEntity,
        axis: PuppetAxis,
        target: &PuppetMoveToTarget,
        layer: i64,
    ) -> Result<(), SimPuppetError> {
        let Some(target_value) = self.resolve_move_to_value(entity, axis, target)? else {
            return Ok(());
        };
        if self.moves_party_known(entity) {
            let position = self.state.snapshot().position;
            return self.move_party_along_axis(axis, target_value, layer, position.layer);
        }
        let KnownPuppetEntity::Entity(entity_id) = entity else {
            return Ok(());
        };
        let Some(actor) = self.actor_for(entity_id) else {
            return Ok(());
        };
        let destination = match axis {
            PuppetAxis::X => [target_value, actor.cell[1]],
            PuppetAxis::Y => [actor.cell[0], target_value],
        };
        let resolved_layer = self.resolve_layer(layer, actor.layer);
        self.move_actor(entity_id, destination, resolved_layer, actor.facing);
        Ok(())
    }

    fn apply_set_pos(
        &mut self,
        entity: KnownPuppetEntity,
        position: &PuppetPositionTarget,
        layer: i64,
    ) -> Result<(), SimPuppetError> {
        let cell = match position {
            PuppetPositionTarget::Unknown { reason } => {
                return Err(SimPuppetError::new(format!(
                    "假游戏不支持 SetPos：{reason}"
                )));
            }
            PuppetPositionTarget::Cell { cell } => *cell,
            PuppetPositionTarget::Entity { entity_id, offset } => {
                let Some(target) = self.position_of_entity(*entity_id) else {
                    if self.moves_party_known(entity) {
                        return Err(SimPuppetError::new(format!(
                            "假游戏 SetPos 找不到目标实体 {entity_id}"
                        )));
                    }
                    return Ok(());
                };
                [target.cell[0] + offset[0], target.cell[1] + offset[1]]
            }
        };
        if self.moves_party_known(entity) {
            let current = self.state.snapshot().position;
            let resolved_layer = self.resolve_layer(layer, current.layer);
            return self.move_party_to(cell, resolved_layer);
        }
        let KnownPuppetEntity::Entity(entity_id) = entity else {
            return Ok(());
        };
        let Some(actor) = self.actor_for(entity_id) else {
            return Ok(());
        };
        let resolved_layer = self.resolve_layer(layer, actor.layer);
        self.move_actor(entity_id, cell, resolved_layer, actor.facing);
        Ok(())
    }

    fn apply_lerp(
        &mut self,
        entity: KnownPuppetEntity,
        cell: CellTuple,
        layer: i64,
    ) -> Result<(), SimPuppetError> {
        if self.moves_party_known(entity) {
            let current = self.state.snapshot().position;
            let resolved_layer = self.resolve_layer(layer, current.layer);
            return self.move_party_to(cell, resolved_layer);
        }
        let KnownPuppetEntity::Entity(entity_id) = entity else {
            return Ok(());
        };
        let Some(actor) = self.actor_for(entity_id) else {
            return Ok(());
        };
        let resolved_layer = self.resolve_layer(layer, actor.layer);
        self.move_actor(entity_id, cell, resolved_layer, actor.facing);
        Ok(())
    }

    fn apply_route(
        &mut self,
        entity: KnownPuppetEntity,
        cell: CellTuple,
        layer: i64,
    ) -> Result<(), SimPuppetError> {
        if self.moves_party_known(entity) {
            let current = self.state.snapshot().position;
            let resolved_layer = self.resolve_layer(layer, current.layer);
            return self.move_party_to_cell(cell, resolved_layer);
        }
        let KnownPuppetEntity::Entity(entity_id) = entity else {
            return Ok(());
        };
        let Some(actor) = self.actor_for(entity_id) else {
            return Ok(());
        };
        let resolved_layer = self.resolve_layer(layer, actor.layer);
        self.move_actor(entity_id, cell, resolved_layer, actor.facing);
        Ok(())
    }

    fn apply_facing(&mut self, entity: KnownPuppetEntity, direction: PuppetDirection) {
        let facing = facing_of_direction(direction);
        if self.moves_party_known(entity) {
            self.state.set_facing(facing);
            return;
        }
        let KnownPuppetEntity::Entity(entity_id) = entity else {
            return;
        };
        let Some(mut actor) = self.actor_for(entity_id) else {
            return;
        };
        actor.facing = facing;
        self.actors.insert(entity_id, actor);
    }

    fn apply_orient(
        &mut self,
        entity: KnownPuppetEntity,
        target: &PuppetEntity,
    ) -> Result<(), SimPuppetError> {
        if let PuppetEntity::Unknown { reason } = target {
            if self.moves_party_known(entity) {
                return Err(SimPuppetError::new(format!(
                    "假游戏 Orient 的目标未知：{reason}"
                )));
            }
            return Ok(());
        }
        let Some(destination) = self.position_of_entity_entity(target) else {
            // Facing is cosmetic, so an untracked target must not stop a cutscene.
            self.state.note(format!(
                "假游戏 Orient 找不到目标 {}，忽略朝向",
                describe_entity(target)
            ));
            return Ok(());
        };
        if self.moves_party_known(entity) {
            let from = self.state.snapshot().position.cell;
            self.state.set_facing(facing_toward(from, destination.cell));
            return Ok(());
        }
        let KnownPuppetEntity::Entity(entity_id) = entity else {
            return Ok(());
        };
        let Some(mut actor) = self.actor_for(entity_id) else {
            return Ok(());
        };
        actor.facing = facing_toward(actor.cell, destination.cell);
        self.actors.insert(entity_id, actor);
        Ok(())
    }

    fn resolve_move_to_value(
        &mut self,
        entity: KnownPuppetEntity,
        axis: PuppetAxis,
        target: &PuppetMoveToTarget,
    ) -> Result<Option<i64>, SimPuppetError> {
        match target {
            PuppetMoveToTarget::Unknown { reason } => Err(SimPuppetError::new(format!(
                "假游戏不支持 MoveTo：{reason}"
            ))),
            PuppetMoveToTarget::Direct { value } => Ok(Some(*value)),
            PuppetMoveToTarget::Entity { entity_id } => {
                let Some(destination) = self.position_of_entity(*entity_id) else {
                    if self.moves_party_known(entity) {
                        return Err(SimPuppetError::new(format!(
                            "假游戏 MoveTo 找不到目标实体 {entity_id}"
                        )));
                    }
                    return Ok(None);
                };
                Ok(Some(match axis {
                    PuppetAxis::X => destination.cell[0],
                    PuppetAxis::Y => destination.cell[1],
                }))
            }
        }
    }

    fn position_of_entity(&mut self, entity_id: i64) -> Option<PuppetActorPosition> {
        if entity_id == PLAYER_PUPPET_ENTITY
            || (entity_id == PARTY_LEADER_ENTITY && self.split_party)
        {
            let position = self.state.snapshot().position;
            return Some(PuppetActorPosition {
                map_id: position.map_id,
                cell: position.cell,
                layer: position.layer,
                facing: position.facing,
            });
        }
        self.actor_for(entity_id).map(ActorState::position)
    }

    fn position_of_entity_entity(&mut self, entity: &PuppetEntity) -> Option<PuppetActorPosition> {
        match entity {
            PuppetEntity::Player => self.position_of_entity(PLAYER_PUPPET_ENTITY),
            PuppetEntity::Entity { entity_id } => {
                if *entity_id == PARTY_LEADER_ENTITY {
                    self.position_of_entity(PARTY_LEADER_ENTITY)
                } else {
                    self.actor_for(*entity_id).map(ActorState::position)
                }
            }
            PuppetEntity::Unknown { .. } => None,
        }
    }

    fn actor_for(&mut self, entity_id: i64) -> Option<ActorState> {
        let map_id = self.state.snapshot().position.map_id;
        let known = self.actors.get(&entity_id).copied();
        if let Some(actor) = known
            && actor.map_id == map_id
        {
            return Some(actor);
        }
        if let Some(runtime) = self.state.entity_state(map_id, entity_id) {
            let map = self.repository.map(map_id);
            let restored = ActorState {
                map_id,
                cell: runtime.cell,
                layer: map.and_then(|found| map_layer_at(&found.file, runtime.cell).map(i64::from)),
                facing: Facing::Down,
            };
            self.actors.insert(entity_id, restored);
            return Some(restored);
        }
        // A cutscene that changes maps must not carry an actor's old-map cell into the new map:
        // entity 0 was at (156,137) on the world map and a map-191 continuation moved it one step,
        // which read as cell (156,138) outside map 191.
        if known.is_some() {
            self.actors.remove(&entity_id);
        }
        let map = self.repository.map(map_id)?;
        let initial = initial_actor_from_map(map, entity_id)?;
        self.actors.insert(entity_id, initial);
        Some(initial)
    }

    /// Scripted actors may be moved off the visible map (a dragon flying away); keep the cell.
    fn move_actor(&mut self, entity_id: i64, cell: CellTuple, layer: Option<i64>, facing: Facing) {
        let map_id = self.state.snapshot().position.map_id;
        self.actors.insert(
            entity_id,
            ActorState {
                map_id,
                cell,
                layer,
                facing,
            },
        );
        self.state.set_entity_position(map_id, entity_id, cell);
    }

    /// Scripted party movement is a teleport to the endpoint, not a walking path: the engine does
    /// not run step triggers on these cells (task 57, 11-23).
    fn move_party_to_cell(
        &mut self,
        cell: CellTuple,
        layer: Option<i64>,
    ) -> Result<(), SimPuppetError> {
        self.move_party_to(cell, layer)
    }

    fn move_party_along_axis(
        &mut self,
        axis: PuppetAxis,
        value: i64,
        script_layer: i64,
        fallback_layer: Option<i64>,
    ) -> Result<(), SimPuppetError> {
        let current = self.state.snapshot().position;
        let target = match axis {
            PuppetAxis::X => [value, current.cell[1]],
            PuppetAxis::Y => [current.cell[0], value],
        };
        let resolved_layer = self.resolve_layer(script_layer, fallback_layer);
        self.move_party_to(target, resolved_layer)
    }

    /// 11-23, map 233 summit: the dragon carries the party off the visible map `(17,-1)` before the
    /// closing `ChangeMap`. The real game lets cutscene puppets stand outside the map edge, so the
    /// fake game keeps the scripted cell instead of rejecting it; the next `ChangeMap` replaces it.
    fn move_party_to(&mut self, cell: CellTuple, layer: Option<i64>) -> Result<(), SimPuppetError> {
        let before = self.state.snapshot();
        self.state.move_to_layer(cell, layer)?;
        if let Some(vehicle) = self.state.snapshot().vehicle
            && vehicle.riding
        {
            self.state.set_vehicle(Some(VehicleState {
                map_id: before.position.map_id,
                cell,
                ..vehicle
            }));
        }
        if self.split_party {
            self.actors.insert(
                PARTY_LEADER_ENTITY,
                ActorState {
                    map_id: before.position.map_id,
                    cell,
                    layer,
                    facing: before.position.facing,
                },
            );
        }
        Ok(())
    }

    fn resolve_layer(&self, script_layer: i64, fallback: Option<i64>) -> Option<i64> {
        // MapLayers 0 (`Default`) keeps the current floor; 1..3 name a concrete floor. A script
        // layer the map does not export (192's fall animation uses 3 and 2 over GroundCollision)
        // resolves to the map's only collision floor instead of becoming an unreadable height.
        let layer = if script_layer == 0 {
            fallback
        } else {
            Some(script_layer)
        }?;
        self.repository
            .collision_height_for(self.state.snapshot().position.map_id, layer)
    }
}

/// Thread-safe handle to the puppet runtime shared by `SimStory` and script effect replay.
///
/// Cloning shares the underlying mutable bindings and tracked actor positions (via `Arc<Mutex<_>>`),
/// matching TypeScript's shared `PuppetRuntime` instance.
#[derive(Clone)]
pub struct PuppetRuntime {
    inner: Arc<Mutex<PuppetRuntimeInner>>,
}

impl std::fmt::Debug for PuppetRuntime {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let inner = self.lock();
        formatter
            .debug_struct("PuppetRuntime")
            .field("bindings", &inner.bindings.len())
            .field("actors", &inner.actors.len())
            .field("split_party", &inner.split_party)
            .finish()
    }
}

impl PuppetRuntime {
    /// Creates a new puppet runtime bound to `state` and `repository`.
    pub fn new(state: GameState, repository: GameRepository) -> Self {
        Self {
            inner: Arc::new(Mutex::new(PuppetRuntimeInner {
                state,
                repository,
                bindings: HashMap::new(),
                actors: HashMap::new(),
                split_party: false,
            })),
        }
    }

    fn lock(&self) -> MutexGuard<'_, PuppetRuntimeInner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Registers a `SetPuppet` track binding to be executed on the next [`Self::execute`].
    pub fn bind(&self, slot: i64, entity: PuppetEntity, program: PuppetProgram) {
        self.lock().bind(slot, entity, program);
    }

    /// Run every binding registered since the last `ExecPuppet`, in track order.
    pub fn execute(&self) -> Result<(), SimPuppetError> {
        self.lock().execute()
    }

    /// Clears all puppet bindings and exits split-party mode (`FinishPuppet`).
    pub fn finish(&self) {
        self.lock().finish();
    }

    /// Current position of a puppet actor, or `None` when no map object/move has placed it yet.
    pub fn actor_position(&self, entity_id: i64) -> Option<PuppetActorPosition> {
        self.lock().actor_position(entity_id)
    }

    /// `HidePlayer`/`ShowPlayer` (top-level or inside a puppet program) toggles the split party.
    pub fn set_player_visible(&self, visible: bool) -> Result<(), SimPuppetError> {
        self.lock().set_player_visible(visible)
    }
}

fn initial_actor_from_map(map: &GameMap, entity_id: i64) -> Option<ActorState> {
    for event in &map.events {
        if event.entity_id != Some(entity_id) {
            continue;
        }
        let Some(cell) = event.cell else {
            continue;
        };
        return Some(ActorState {
            map_id: map.id,
            cell,
            layer: map_layer_at(&map.file, cell).map(i64::from),
            facing: Facing::Down,
        });
    }
    for solid in map.solids.as_deref().unwrap_or(&[]) {
        if solid.entity_id != Some(entity_id) {
            continue;
        }
        return Some(ActorState {
            map_id: map.id,
            cell: solid.cell,
            layer: map_layer_at(&map.file, solid.cell).map(i64::from),
            facing: Facing::Down,
        });
    }
    for npc in &map.npcs {
        if npc.entity_id != Some(entity_id) {
            continue;
        }
        let cell = npc.spawn_cell.unwrap_or(npc.cell);
        return Some(ActorState {
            map_id: map.id,
            cell,
            layer: map_layer_at(&map.file, cell).map(i64::from),
            facing: Facing::Down,
        });
    }
    None
}

fn facing_toward(from: CellTuple, to: CellTuple) -> Facing {
    if (to[0] - from[0]).abs() >= (to[1] - from[1]).abs() {
        if to[0] >= from[0] {
            Facing::Right
        } else {
            Facing::Left
        }
    } else if to[1] >= from[1] {
        Facing::Down
    } else {
        Facing::Up
    }
}

fn describe_entity(entity: &PuppetEntity) -> String {
    match entity {
        PuppetEntity::Player => "队伍".to_owned(),
        PuppetEntity::Entity { entity_id } => {
            if *entity_id == PARTY_LEADER_ENTITY {
                "队首(-1)".to_owned()
            } else {
                format!("实体 {entity_id}")
            }
        }
        PuppetEntity::Unknown { reason } => format!("未知实体（{reason}）"),
    }
}

#[cfg(test)]
mod tests {
    use ffpr_data::shared::Env;
    use ffpr_data::{
        PuppetAxis, PuppetDirection, PuppetEntity, PuppetMove, PuppetMoveToTarget,
        PuppetPositionTarget, PuppetProgram, load_game_data,
    };

    use crate::sim::repository::GameRepository;
    use crate::sim::state::GameState;
    use crate::sim::testing::sim_fixture_deps;
    use crate::sim::types::{
        EntityRuntimeState, Facing, GameStateInit, PartyMemberState, PositionState, VehicleKind,
        VehicleState,
    };

    use super::PuppetRuntime;

    fn events_repository() -> GameRepository {
        let dir = sim_fixture_deps().join("events");
        let root = dir.to_string_lossy().into_owned();
        let env = Env::from_pairs([
            ("FFPR_DEPS", root.as_str()),
            ("FFPR_GAME_EXPORT", root.as_str()),
        ]);
        let data = load_game_data("ff1", &env).expect("events fixture game data");
        GameRepository::new(data, Some(env))
    }

    fn puppet_state_at(map_id: i64, cell: [i64; 2]) -> GameState {
        let mut init = GameStateInit::new(PositionState {
            map_id,
            cell,
            layer: Some(1),
            facing: Facing::Down,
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
        GameState::new(init).expect("puppet test state")
    }

    // --- Ported from test/io/sim/puppets.test.ts (cases without SimStory/SimBattle) ---

    #[test]
    fn npc_puppet_move_records_entity_position_without_moving_the_party() {
        let repository = events_repository();
        let state = puppet_state_at(12, [5, 5]);
        let runtime = PuppetRuntime::new(state.clone(), repository.clone());

        runtime.bind(
            0,
            PuppetEntity::Entity { entity_id: 42 },
            PuppetProgram {
                entry_point: 0,
                moves: vec![PuppetMove::Move {
                    instruction_index: 0,
                    direction: PuppetDirection::Right,
                    cells: 1,
                    speed: 0,
                }],
                issue: None,
            },
        );
        runtime.execute().expect("execute npc move");

        assert_eq!(state.snapshot().position.cell, [5, 5]);
        assert_eq!(runtime.actor_position(42).map(|pos| pos.cell), Some([2, 1]));
        assert_eq!(
            state.entity_state(12, 42),
            Some(EntityRuntimeState {
                map_id: 12,
                entity_id: 42,
                cell: [2, 1],
                active: true,
            })
        );
        assert!(
            !repository
                .can_walk(12, [2, 1], Some(1), Some(&state))
                .walkable
        );
    }

    #[test]
    fn unknown_puppet_subroutine_stops_with_error_on_execute() {
        let repository = events_repository();
        let state = puppet_state_at(12, [2, 2]);
        let runtime = PuppetRuntime::new(state, repository);
        runtime.bind(
            0,
            PuppetEntity::Player,
            PuppetProgram {
                entry_point: 5,
                moves: Vec::new(),
                issue: Some("第 9 条 Route 的路径操作数语义未确认".to_owned()),
            },
        );

        let err = runtime.execute().expect_err("unknown subroutine must fail");
        let message = err.to_string();
        assert!(message.contains("不支持木偶子程序 5"), "{message}");
        assert!(message.contains("Route"), "{message}");
    }

    #[test]
    fn leader_puppet_minus_one_moves_party_and_riding_vehicle_when_player_hidden() {
        let repository = events_repository();
        let state = puppet_state_at(12, [5, 5]);
        state.set_vehicle(Some(VehicleState {
            kind: VehicleKind::Chocobo,
            map_id: 12,
            cell: [5, 5],
            riding: true,
            enabled: None,
            transportation_id: None,
        }));
        let runtime = PuppetRuntime::new(state.clone(), repository);
        runtime.bind(
            0,
            PuppetEntity::Player,
            PuppetProgram {
                entry_point: 0,
                moves: vec![PuppetMove::Visibility {
                    instruction_index: 0,
                    visible: false,
                }],
                issue: None,
            },
        );
        runtime.execute().expect("hide player");
        runtime.bind(
            0,
            PuppetEntity::Entity { entity_id: -1 },
            PuppetProgram {
                entry_point: 0,
                moves: vec![PuppetMove::SetPos {
                    instruction_index: 0,
                    position: PuppetPositionTarget::Cell { cell: [4, 4] },
                    layer: 1,
                }],
                issue: None,
            },
        );
        runtime.execute().expect("move leader -1");

        let snapshot = state.snapshot();
        assert_eq!(snapshot.position.cell, [4, 4]);
        assert_eq!(snapshot.vehicle.as_ref().map(|v| v.riding), Some(true));
        assert_eq!(snapshot.vehicle.as_ref().map(|v| v.cell), Some([4, 4]));
    }

    #[test]
    fn leader_puppet_minus_one_does_not_move_party_while_player_is_visible() {
        let repository = events_repository();
        let state = puppet_state_at(12, [5, 5]);
        let runtime = PuppetRuntime::new(state.clone(), repository);

        runtime.bind(
            0,
            PuppetEntity::Entity { entity_id: -1 },
            PuppetProgram {
                entry_point: 0,
                moves: vec![PuppetMove::SetPos {
                    instruction_index: 0,
                    position: PuppetPositionTarget::Cell { cell: [2, 4] },
                    layer: 1,
                }],
                issue: None,
            },
        );
        runtime.execute().expect("move -1 without split");

        assert_eq!(state.snapshot().position.cell, [5, 5]);
    }

    #[test]
    fn scripted_party_move_outside_map_bounds_keeps_cell_until_change_map() {
        let repository = events_repository();
        let state = puppet_state_at(12, [5, 5]);
        let runtime = PuppetRuntime::new(state.clone(), repository);
        runtime.bind(
            0,
            PuppetEntity::Player,
            PuppetProgram {
                entry_point: 0,
                moves: vec![PuppetMove::Move {
                    instruction_index: 0,
                    direction: PuppetDirection::Up,
                    cells: 6,
                    speed: 0,
                }],
                issue: None,
            },
        );

        runtime.execute().expect("out-of-bounds move succeeds");
        assert_eq!(state.snapshot().position.cell, [5, -1]);

        state.change_map(10, [2, 2], Some(1)).expect("change map");
        assert_eq!(state.snapshot().position.map_id, 10);
        assert_eq!(state.snapshot().position.cell, [2, 2]);
    }

    #[test]
    fn npc_puppet_can_be_moved_outside_map_bounds() {
        let repository = events_repository();
        let state = puppet_state_at(12, [5, 5]);
        let runtime = PuppetRuntime::new(state, repository);
        runtime.bind(
            0,
            PuppetEntity::Entity { entity_id: 42 },
            PuppetProgram {
                entry_point: 0,
                moves: vec![PuppetMove::SetPos {
                    instruction_index: 0,
                    position: PuppetPositionTarget::Cell { cell: [9, 9] },
                    layer: 1,
                }],
                issue: None,
            },
        );

        runtime.execute().expect("npc out-of-bounds move succeeds");
        assert_eq!(runtime.actor_position(42).map(|pos| pos.cell), Some([9, 9]));
    }

    #[test]
    fn map_change_evicts_cached_actor_from_previous_map() {
        let repository = events_repository();
        let state = puppet_state_at(12, [5, 5]);
        let runtime = PuppetRuntime::new(state.clone(), repository);
        assert_eq!(runtime.actor_position(42).map(|pos| pos.cell), Some([1, 1]));

        state.change_map(10, [2, 2], Some(1)).expect("change map");
        runtime.bind(
            0,
            PuppetEntity::Entity { entity_id: 42 },
            PuppetProgram {
                entry_point: 0,
                moves: vec![PuppetMove::SetPos {
                    instruction_index: 0,
                    position: PuppetPositionTarget::Cell { cell: [3, 3] },
                    layer: 1,
                }],
                issue: None,
            },
        );
        runtime.execute().expect("execute on new map");

        assert_eq!(state.snapshot().position.cell, [2, 2]);
        assert_eq!(runtime.actor_position(42), None);
    }

    #[test]
    fn cutscene_layer_not_exported_on_single_layer_map_resolves_to_only_collision_floor() {
        let repository = events_repository();
        let state = puppet_state_at(12, [5, 5]);
        let runtime = PuppetRuntime::new(state.clone(), repository);

        runtime.bind(
            0,
            PuppetEntity::Player,
            PuppetProgram {
                entry_point: 0,
                moves: vec![PuppetMove::SetPos {
                    instruction_index: 0,
                    position: PuppetPositionTarget::Cell { cell: [4, 4] },
                    layer: 3,
                }],
                issue: None,
            },
        );
        runtime.execute().expect("execute set-pos layer 3");

        assert_eq!(state.snapshot().position.cell, [4, 4]);
        assert_eq!(state.snapshot().position.layer, Some(1));
    }

    // --- Additional coverage for MoveTo, Lerp, Route, LookAt, Orient, Visibility, and Finish ---

    #[test]
    fn move_to_lerp_route_orient_and_npc_visibility_follow_ts_semantics() {
        let repository = events_repository();
        let state = puppet_state_at(12, [5, 5]);
        let runtime = PuppetRuntime::new(state.clone(), repository);

        runtime.bind(
            2,
            PuppetEntity::Player,
            PuppetProgram {
                entry_point: 10,
                moves: vec![
                    PuppetMove::MoveTo {
                        instruction_index: 0,
                        axis: PuppetAxis::X,
                        target: PuppetMoveToTarget::Entity { entity_id: 42 },
                        layer: 0,
                        speed: 0,
                    },
                    PuppetMove::Orient {
                        instruction_index: 1,
                        target: PuppetEntity::Entity { entity_id: 42 },
                    },
                    PuppetMove::Route {
                        instruction_index: 2,
                        cell: [3, 3],
                        layer: 0,
                        speed: 1,
                    },
                    PuppetMove::Lerp {
                        instruction_index: 3,
                        cell: [2, 3],
                        layer: 1,
                        duration: 0.5,
                    },
                    PuppetMove::LookAt {
                        instruction_index: 4,
                        direction: PuppetDirection::Left,
                    },
                ],
                issue: None,
            },
        );
        runtime.bind(
            1,
            PuppetEntity::Entity { entity_id: 42 },
            PuppetProgram {
                entry_point: 20,
                moves: vec![
                    PuppetMove::Move {
                        instruction_index: 0,
                        direction: PuppetDirection::Right,
                        cells: 2,
                        speed: 0,
                    },
                    PuppetMove::Visibility {
                        instruction_index: 1,
                        visible: false,
                    },
                ],
                issue: None,
            },
        );
        runtime.execute().expect("execute tracks in slot order");

        // Track 1 ran before track 2, moving NPC 42 from (1,1) to (3,1) and hiding it.
        assert_eq!(
            state.entity_state(12, 42),
            Some(EntityRuntimeState {
                map_id: 12,
                entity_id: 42,
                cell: [3, 1],
                active: false,
            })
        );
        assert_eq!(state.snapshot().position.cell, [2, 3]);
        assert_eq!(state.snapshot().position.facing, Facing::Left);

        // NPC unknown move records a debug note instead of throwing.
        runtime.bind(
            3,
            PuppetEntity::Entity { entity_id: 42 },
            PuppetProgram {
                entry_point: 30,
                moves: vec![PuppetMove::Unknown {
                    instruction_index: 7,
                    mnemonic: "AssignMoveRoute".to_owned(),
                    reason: "路径编号语义未确认".to_owned(),
                }],
                issue: None,
            },
        );
        runtime.execute().expect("npc unknown move skipped");
        assert!(
            state
                .snapshot()
                .debug
                .iter()
                .any(|note| note.contains("AssignMoveRoute") && note.contains("NPC 动作跳过"))
        );

        runtime.finish();
    }
}
