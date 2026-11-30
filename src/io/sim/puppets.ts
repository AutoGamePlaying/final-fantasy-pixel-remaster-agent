/**
 * Puppet execution for the offline fake game (docs/migration-plan.md §2 principles 1–2, §6 M4,
 * §9). `SetPuppet`/`ExecPuppet` bind map entities or the party to script subroutines; the
 * subroutines move them with `Move`/`MoveTo`/`SetPos`/`Lerp`. This module replays exactly the
 * moves data/script parsed and stops on every unknown form instead of guessing a landing.
 *
 * Entity -1001 is the composite party actor; entities -1..-5 are the individual actors used by
 * split-party cutscenes, and -1 is the leader. Moving -1 moves the party (and a riding vehicle);
 * moving -2..-5 does not. This replaced the old guess that a puppet standing on the party's cell
 * was the mount: map 577's cutscene moves the leader to (15,68) while -1001 is hidden, and the
 * real machine shows the party there afterwards (task 57, 11-23).
 */

import {
  mapLayerAt,
  type GameMap,
  type PuppetDirection,
  type PuppetEntity,
  type PuppetMove,
  type PuppetProgram,
} from "../../data/index.ts";
import type { GameRepository } from "./repository.ts";
import type { GameState } from "./state.ts";
import type { CellTuple, Facing } from "./types.ts";

export interface PuppetActorPosition {
  readonly mapId: number;
  readonly cell: CellTuple;
  readonly layer: number | null;
  readonly facing: Facing;
}

interface PuppetBinding {
  readonly slot: number;
  readonly entity: PuppetEntity;
  readonly program: PuppetProgram;
  executed: boolean;
}

interface ActorState extends PuppetActorPosition {
  readonly entityId: number;
}

type KnownPuppetEntity = Exclude<PuppetEntity, { kind: "unknown" }>;

const DIRECTION_STEPS: Readonly<Record<PuppetDirection, CellTuple>> = {
  Up: [0, -1],
  Right: [1, 0],
  Down: [0, 1],
  Left: [-1, 0],
};

const FACING_OF_DIRECTION: Readonly<Record<PuppetDirection, Facing>> = {
  Up: "Up",
  Right: "Right",
  Down: "Down",
  Left: "Left",
};

/** The leader actor of a split party; entity -1001 is the composite actor. */
const PARTY_LEADER_ENTITY = -1;

export class PuppetRuntime {
  private readonly state: GameState;
  private readonly repository: GameRepository;
  private readonly bindings = new Map<number, PuppetBinding>();
  private readonly actors = new Map<number, ActorState>();
  /** Set between HidePlayer/Hide(-1001) and ShowPlayer/Show(-1001): -1 is the visible leader. */
  private splitParty = false;

  constructor(state: GameState, repository: GameRepository) {
    this.state = state;
    this.repository = repository;
  }

  bind(slot: number, entity: PuppetEntity, program: PuppetProgram): void {
    this.bindings.set(slot, { slot, entity, program, executed: false });
  }

  /** Run every binding registered since the last ExecPuppet, in track order. */
  execute(): void {
    const pending = [...this.bindings.values()]
      .filter((binding) => !binding.executed)
      .sort((left, right) => left.slot - right.slot);
    for (const binding of pending) {
      binding.executed = true;
      if (binding.program.issue !== null) {
        const detail =
          `假游戏不支持木偶子程序 ${binding.program.entryPoint}` +
          `（${describeEntity(binding.entity)}）：${binding.program.issue}`;
        if (this.movesParty(binding.entity)) throw new Error(detail);
        this.state.note(`${detail}，NPC 动作跳过`);
        continue;
      }
      for (const move of binding.program.moves) {
        this.applyMove(binding.entity, move, binding.program.entryPoint);
      }
    }
  }

  finish(): void {
    this.bindings.clear();
    this.splitParty = false;
  }

  /** Current position of a puppet actor, or null when no map object/move has placed it yet. */
  actorPosition(entityId: number): PuppetActorPosition | null {
    if (entityId === PARTY_LEADER_ENTITY) return this.positionOfEntity(entityId);
    return this.actorFor(entityId);
  }

  private applyMove(entity: PuppetEntity, move: PuppetMove, entryPoint: number): void {
    if (move.kind === "unknown") {
      const detail =
        `假游戏不支持木偶移动 ${move.mnemonic}（子程序 ${entryPoint} 第 ${move.instructionIndex} 条）：` +
        move.reason;
      if (this.movesParty(entity)) throw new Error(detail);
      this.state.note(`${detail}，NPC 动作跳过`);
      return;
    }
    if (entity.kind === "unknown") {
      throw new Error(`假游戏不支持木偶移动：${entity.reason}`);
    }
    switch (move.kind) {
      case "move":
        this.applyRelativeMove(entity, move);
        return;
      case "move-to":
        this.applyMoveTo(entity, move);
        return;
      case "set-pos":
        this.applySetPos(entity, move);
        return;
      case "lerp":
        this.applyLerp(entity, move);
        return;
      case "route":
        this.applyRoute(entity, move);
        return;
      case "look-at":
        this.applyFacing(entity, move.direction);
        return;
      case "orient":
        this.applyOrient(entity, move.target);
        return;
      case "visibility":
        this.applyVisibility(entity, move.visible);
        return;
    }
  }

  /** HidePlayer/ShowPlayer (top-level or inside a puppet program) toggles the split party. */
  setPlayerVisible(visible: boolean): void {
    this.splitParty = !visible;
    if (!visible) return;
    const leader = this.actors.get(PARTY_LEADER_ENTITY);
    if (leader !== undefined) this.movePartyTo(leader.cell, leader.layer);
  }

  private applyVisibility(entity: KnownPuppetEntity, visible: boolean): void {
    if (entity.kind === "player") {
      this.setPlayerVisible(visible);
      return;
    }
    if (entity.entityId < 0) return;
    const actor = this.actorFor(entity.entityId);
    if (actor === null) return;
    this.state.setEntityPosition(actor.mapId, entity.entityId, actor.cell);
    this.state.setEntityActive(actor.mapId, entity.entityId, visible);
  }

  private movesParty(entity: PuppetEntity): boolean {
    if (entity.kind === "unknown") return false;
    return entity.kind === "player" || (entity.entityId === PARTY_LEADER_ENTITY && this.splitParty);
  }

  private applyRelativeMove(
    entity: KnownPuppetEntity,
    move: Extract<PuppetMove, { kind: "move" }>,
  ): void {
    const step = DIRECTION_STEPS[move.direction];
    for (let index = 0; index < move.cells; index += 1) {
      if (this.movesParty(entity)) {
        const position = this.state.snapshot().position;
        this.movePartyTo([position.cell[0] + step[0], position.cell[1] + step[1]], position.layer);
        continue;
      }
      if (entity.kind === "player") continue;
      const actor = this.actorFor(entity.entityId);
      if (actor === null) continue;
      this.moveActor(
        entity.entityId,
        [actor.cell[0] + step[0], actor.cell[1] + step[1]],
        actor.layer,
        FACING_OF_DIRECTION[move.direction],
      );
    }
  }

  private applyMoveTo(
    entity: KnownPuppetEntity,
    move: Extract<PuppetMove, { kind: "move-to" }>,
  ): void {
    const target = this.resolveMoveToValue(entity, move);
    if (target === null) return;
    if (this.movesParty(entity)) {
      const position = this.state.snapshot().position;
      this.movePartyAlongAxis(move.axis, target, move.layer, position.layer);
      return;
    }
    if (entity.kind === "player") return;
    const actor = this.actorFor(entity.entityId);
    if (actor === null) return;
    const destination: CellTuple =
      move.axis === "x" ? [target, actor.cell[1]] : [actor.cell[0], target];
    this.moveActor(
      entity.entityId,
      destination,
      this.resolveLayer(move.layer, actor.layer),
      actor.facing,
    );
  }

  private applySetPos(
    entity: KnownPuppetEntity,
    move: Extract<PuppetMove, { kind: "set-pos" }>,
  ): void {
    const position = move.position;
    if (position.kind === "unknown") {
      throw new Error(`假游戏不支持 SetPos：${position.reason}`);
    }
    let cell: CellTuple;
    if (position.kind === "cell") {
      cell = position.cell;
    } else {
      const target = this.positionOfEntity(position.entityId);
      if (target === null) {
        if (this.movesParty(entity)) {
          throw new Error(`假游戏 SetPos 找不到目标实体 ${position.entityId}`);
        }
        return;
      }
      cell = [target.cell[0] + position.offset[0], target.cell[1] + position.offset[1]];
    }
    if (this.movesParty(entity)) {
      const current = this.state.snapshot().position;
      this.movePartyTo(cell, this.resolveLayer(move.layer, current.layer));
      return;
    }
    if (entity.kind === "player") return;
    const actor = this.actorFor(entity.entityId);
    if (actor === null) return;
    const layer = this.resolveLayer(move.layer, actor.layer);
    this.moveActor(entity.entityId, cell, layer, actor.facing);
  }

  private applyLerp(entity: KnownPuppetEntity, move: Extract<PuppetMove, { kind: "lerp" }>): void {
    if (this.movesParty(entity)) {
      const current = this.state.snapshot().position;
      this.movePartyTo(move.cell, this.resolveLayer(move.layer, current.layer));
      return;
    }
    if (entity.kind === "player") return;
    const actor = this.actorFor(entity.entityId);
    if (actor === null) return;
    this.moveActor(
      entity.entityId,
      move.cell,
      this.resolveLayer(move.layer, actor.layer),
      actor.facing,
    );
  }

  private applyRoute(
    entity: KnownPuppetEntity,
    move: Extract<PuppetMove, { kind: "route" }>,
  ): void {
    if (this.movesParty(entity)) {
      const current = this.state.snapshot().position;
      this.movePartyToCell(move.cell, this.resolveLayer(move.layer, current.layer));
      return;
    }
    if (entity.kind === "player") return;
    const actor = this.actorFor(entity.entityId);
    if (actor === null) return;
    this.moveActor(
      entity.entityId,
      move.cell,
      this.resolveLayer(move.layer, actor.layer),
      actor.facing,
    );
  }

  private applyFacing(entity: KnownPuppetEntity, direction: PuppetDirection): void {
    const facing = FACING_OF_DIRECTION[direction];
    if (this.movesParty(entity)) {
      this.state.setFacing(facing);
      return;
    }
    if (entity.kind === "player") return;
    const actor = this.actorFor(entity.entityId);
    if (actor === null) return;
    this.actors.set(entity.entityId, { ...actor, facing });
  }

  private applyOrient(entity: KnownPuppetEntity, target: PuppetEntity): void {
    if (target.kind === "unknown") {
      if (this.movesParty(entity)) throw new Error(`假游戏 Orient 的目标未知：${target.reason}`);
      return;
    }
    const destination = this.positionOfEntityEntity(target);
    if (destination === null) {
      // Facing is cosmetic, so an untracked target must not stop a cutscene.
      this.state.note(`假游戏 Orient 找不到目标 ${describeEntity(target)}，忽略朝向`);
      return;
    }
    if (this.movesParty(entity)) {
      this.state.setFacing(facingToward(this.state.snapshot().position.cell, destination.cell));
      return;
    }
    if (entity.kind === "player") return;
    const actor = this.actorFor(entity.entityId);
    if (actor === null) return;
    this.actors.set(entity.entityId, {
      ...actor,
      facing: facingToward(actor.cell, destination.cell),
    });
  }

  private resolveMoveToValue(
    entity: KnownPuppetEntity,
    move: Extract<PuppetMove, { kind: "move-to" }>,
  ): number | null {
    const target = move.target;
    if (target.kind === "unknown") {
      throw new Error(`假游戏不支持 MoveTo：${target.reason}`);
    }
    if (target.kind === "direct") return target.value;
    const destination = this.positionOfEntity(target.entityId);
    if (destination === null) {
      if (this.movesParty(entity)) {
        throw new Error(`假游戏 MoveTo 找不到目标实体 ${target.entityId}`);
      }
      return null;
    }
    return move.axis === "x" ? destination.cell[0] : destination.cell[1];
  }

  private positionOfEntity(entityId: number): PuppetActorPosition | null {
    if (entityId === -1001 || (entityId === PARTY_LEADER_ENTITY && this.splitParty)) {
      const position = this.state.snapshot().position;
      return {
        mapId: position.mapId,
        cell: position.cell,
        layer: position.layer,
        facing: position.facing,
      };
    }
    return this.actorFor(entityId);
  }

  private positionOfEntityEntity(entity: PuppetEntity): PuppetActorPosition | null {
    if (entity.kind === "player") return this.positionOfEntity(-1001);
    if (entity.kind === "entity") {
      if (entity.entityId === PARTY_LEADER_ENTITY) return this.positionOfEntity(-1);
      return this.actorFor(entity.entityId);
    }
    return null;
  }

  private actorFor(entityId: number): ActorState | null {
    const mapId = this.state.snapshot().position.mapId;
    const known = this.actors.get(entityId);
    if (known?.mapId === mapId) return known;
    const runtime = this.state.entityState(mapId, entityId);
    if (runtime !== null) {
      const map = this.repository.map(mapId);
      const restored: ActorState = {
        entityId,
        mapId,
        cell: runtime.cell,
        layer: map === null ? null : mapLayerAt(map, runtime.cell),
        facing: "Down",
      };
      this.actors.set(entityId, restored);
      return restored;
    }
    // A cutscene that changes maps must not carry an actor's old-map cell into the new map:
    // entity 0 was at (156,137) on the world map and a map-191 continuation moved it one step,
    // which read as cell (156,138) outside map 191.
    if (known !== undefined) this.actors.delete(entityId);
    const map = this.repository.map(mapId);
    if (map === null) return null;
    const initial = initialActorFromMap(map, entityId);
    if (initial === null) return null;
    this.actors.set(entityId, initial);
    return initial;
  }

  /** Scripted actors may be moved off the visible map (a dragon flying away); keep the cell. */
  private moveActor(entityId: number, cell: CellTuple, layer: number | null, facing: Facing): void {
    const mapId = this.state.snapshot().position.mapId;
    this.actors.set(entityId, { entityId, mapId, cell, layer, facing });
    this.state.setEntityPosition(mapId, entityId, cell);
  }

  /**
   * Scripted party movement is a teleport to the endpoint, not a walking path: the engine does
   * not run step triggers on these cells (task 57, 11-23).
   */
  private movePartyToCell(cell: CellTuple, layer: number | null): void {
    this.movePartyTo(cell, layer);
  }

  private movePartyAlongAxis(
    axis: "x" | "y",
    value: number,
    scriptLayer: number,
    fallbackLayer: number | null,
  ): void {
    const current = this.state.snapshot().position;
    const target: CellTuple = axis === "x" ? [value, current.cell[1]] : [current.cell[0], value];
    this.movePartyTo(target, this.resolveLayer(scriptLayer, fallbackLayer));
  }

  /**
   * 11-23, map 233 summit: the dragon carries the party off the visible map (17,-1) before the
   * closing ChangeMap. The real game lets cutscene puppets stand outside the map edge, so the
   * fake game keeps the scripted cell instead of rejecting it; the next ChangeMap replaces it.
   */
  private movePartyTo(cell: CellTuple, layer: number | null): void {
    const before = this.state.snapshot();
    this.state.moveTo(cell, layer);
    const vehicle = this.state.snapshot().vehicle;
    if (vehicle?.riding === true) {
      this.state.setVehicle({ ...vehicle, mapId: before.position.mapId, cell });
    }
    if (this.splitParty) {
      this.actors.set(PARTY_LEADER_ENTITY, {
        entityId: PARTY_LEADER_ENTITY,
        mapId: before.position.mapId,
        cell,
        layer,
        facing: before.position.facing,
      });
    }
  }

  private resolveLayer(scriptLayer: number, fallback: number | null): number | null {
    // MapLayers 0 (`Default`) keeps the current floor; 1..3 name a concrete floor. A script
    // layer the map does not export (192's fall animation uses 3 and 2 over GroundCollision)
    // resolves to the map's only collision floor instead of becoming an unreadable height.
    const layer = scriptLayer === 0 ? fallback : scriptLayer;
    if (layer === null) return null;
    return this.repository.collisionHeightFor(this.state.snapshot().position.mapId, layer);
  }
}

function initialActorFromMap(map: GameMap, entityId: number): ActorState | null {
  for (const event of map.events) {
    if (event.entityId !== entityId || event.cell === null) continue;
    return {
      entityId,
      mapId: map.id,
      cell: event.cell,
      layer: mapLayerAt(map, event.cell),
      facing: "Down",
    };
  }
  for (const solid of map.solids ?? []) {
    if (solid.entityId !== entityId) continue;
    return {
      entityId,
      mapId: map.id,
      cell: solid.cell,
      layer: mapLayerAt(map, solid.cell),
      facing: "Down",
    };
  }
  for (const npc of map.npcs) {
    if (npc.entityId !== entityId) continue;
    return {
      entityId,
      mapId: map.id,
      cell: npc.spawnCell ?? npc.cell,
      layer: mapLayerAt(map, npc.spawnCell ?? npc.cell),
      facing: "Down",
    };
  }
  return null;
}

function facingToward(from: CellTuple, to: CellTuple): Facing {
  if (Math.abs(to[0] - from[0]) >= Math.abs(to[1] - from[1])) {
    return to[0] >= from[0] ? "Right" : "Left";
  }
  return to[1] >= from[1] ? "Down" : "Up";
}

function describeEntity(entity: PuppetEntity): string {
  switch (entity.kind) {
    case "player":
      return "队伍";
    case "entity":
      return entity.entityId === -1 ? "队首(-1)" : `实体 ${entity.entityId}`;
    case "unknown":
      return `未知实体（${entity.reason}）`;
  }
}
