import { type CellTuple, type GameData, type GameMap } from "../../../src/data/index.ts";
import { GameRepository } from "../../../src/io/sim/repository.ts";
import { GameState } from "../../../src/io/sim/state.ts";
import { createSimGameIO, type SimGameIOOptions } from "../../../src/io/sim/game-io.ts";
import type { Facing, PartyMemberState, VehicleState } from "../../../src/io/sim/types.ts";
import { fixtureGameData } from "./helpers.ts";

export function testParty(): PartyMemberState[] {
  return [
    {
      characterId: 1,
      name: "测试勇者",
      jobId: 1,
      job: "自由人",
      level: 1,
      hp: 30,
      maxHp: 30,
      mp: 5,
      maxMp: 5,
      statuses: [],
      skills: [],
    },
  ];
}

export interface FieldStateOptions {
  readonly layer?: number | null;
  readonly facing?: Facing;
  readonly vehicle?: VehicleState | null;
  readonly clockMs?: number;
}

export function stateAt(
  mapId: number,
  cell: CellTuple,
  options: FieldStateOptions = {},
): GameState {
  return new GameState({
    position: {
      mapId,
      cell,
      layer: options.layer === undefined ? 1 : options.layer,
      facing: options.facing ?? "Right",
    },
    vehicle: options.vehicle ?? null,
    party: testParty(),
    money: 100,
    clockMs: options.clockMs ?? 0,
  });
}

export function simIO(
  state: GameState,
  repository: GameRepository,
  options: SimGameIOOptions = {},
): ReturnType<typeof createSimGameIO> {
  return createSimGameIO(state, repository, options);
}

export async function repositoryAndData(): Promise<{
  readonly repository: GameRepository;
  readonly data: GameData;
}> {
  const data = await fixtureGameData();
  return { repository: new GameRepository(data), data };
}

/** Remove one exit so the reverse test can prove the route no longer crosses maps. */
export function withoutExit(data: GameData, mapId: number, cell: CellTuple): GameData {
  const maps = data.maps.map((map) =>
    map.id === mapId
      ? { ...map, exits: map.exits.filter((exit) => !sameCell(exit.cell, cell)) }
      : map,
  );
  const key = `${mapId}:${cell[0]},${cell[1]}`;
  const exits = data.exits.filter((exit) => exit.mapId !== mapId || !sameCell(exit.cell, cell));
  const exitsIndex = new Map([...data.indexes.exits].filter(([entryKey]) => entryKey !== key));
  const objects = new Map([...data.indexes.objects].filter(([entryKey]) => entryKey !== key));
  return withMaps(data, maps, { ...data.indexes, exits: exitsIndex, objects }, { exits });
}

function withMaps(
  data: GameData,
  maps: GameData["maps"],
  indexes: GameData["indexes"] = data.indexes,
  changes: Partial<Pick<GameData, "exits">> = {},
): GameData {
  const byId = new Map(maps.map((map) => [map.id, map]));
  const indexMaps = new Map(
    [...indexes.maps].map(([mapId, rows]) => [mapId, rows.map((row) => byId.get(mapId) ?? row)]),
  );
  return {
    ...data,
    ...changes,
    maps,
    indexes: { ...indexes, maps: indexMaps },
  };
}

/** Put a wall on one cell so the reverse test can prove the walk stops before it. */
export function withWall(data: GameData, mapId: number, cell: CellTuple): GameData {
  const maps = data.maps.map((map) =>
    map.id === mapId ? { ...map, collision: collideAt(map, cell) } : map,
  );
  return withMaps(data, maps);
}

function collideAt(map: GameMap, cell: CellTuple): GameMap["collision"] {
  return map.collision.map((layer) => {
    if (layer.name !== "GroundCollision") return layer;
    const rows = layer.rows.map((row, y) => {
      if (y !== cell[1]) return row;
      const before = row.slice(0, cell[0]);
      const after = row.slice(cell[0] + 1);
      return `${before}1${after}`;
    });
    return { ...layer, rows };
  });
}

/**
 * Make one cell a ToLayer: walled on the ground floor, open on a new bottom floor, like the
 * export's layer cells. Walking onto it must switch the party to the bottom floor.
 */
export function withLayerChange(
  data: GameData,
  mapId: number,
  cell: CellTuple,
  targetLayer: number,
): GameData {
  const maps = data.maps.map((map) => {
    if (map.id !== mapId) return map;
    const ground = map.collision.find((layer) => layer.name === "GroundCollision");
    if (ground === undefined) throw new Error(`测试地图 ${mapId} 没有地面碰撞层`);
    const blocked = ground.rows.map((row, y) => {
      if (y !== cell[1]) return row;
      return `${row.slice(0, cell[0])}1${row.slice(cell[0] + 1)}`;
    });
    const bottom = ground.rows.map((row) => "0".repeat(row.length));
    return {
      ...map,
      collision: [
        { name: "BottomCollision", width: ground.width, height: ground.height, rows: bottom },
        { ...ground, rows: blocked },
      ],
      toLayers: [...map.toLayers, { cell, layer: targetLayer }],
    };
  });
  return withMaps(data, maps);
}

/** Make an exit's target have no PointIn data, so the landing is unknown, not guessed. */
export function withoutLanding(data: GameData, targetMapId: number): GameData {
  const maps = data.maps.map((map) =>
    map.id === targetMapId ? { ...map, points: [], exits: [] } : map,
  );
  return withMaps(data, maps);
}

function sameCell(left: CellTuple, right: CellTuple): boolean {
  return left[0] === right[0] && left[1] === right[1];
}
