/** Bridge replies in the shapes io/replies narrows, for a small fake GameIO. */

import type { Reply } from "../../../../src/io/types.ts";

export function posReply(
  map: number | null,
  cell: readonly [number, number] | null,
  fields: Record<string, unknown> = {},
): Reply {
  return { ok: true, pos: { map, cell, state: "Player", moving: false, ...fields } };
}

export function cellsReply(
  center: readonly [number, number],
  origin: readonly [number, number],
  attr: readonly (readonly (number | null)[])[],
  at: readonly [number, number] | null = center,
): Reply {
  return {
    ok: true,
    cells: { center, at, origin, attr: attr.map((row) => [...row]) },
  };
}

export function collisionReply(
  playerCell: readonly [number, number],
  layers: readonly { readonly name: string; readonly rows: readonly string[] }[],
  searchLayer = 1,
): Reply {
  return {
    ok: true,
    collision: {
      name: null,
      searchLayer,
      playerCell,
      layers: layers.map((layer) => ({ name: layer.name, rows: [...layer.rows] })),
    },
  };
}

export function entitiesReply(entities: readonly Readonly<Record<string, unknown>>[]): Reply {
  return {
    ok: true,
    entities: { total: entities.length, entities: entities.map((e) => ({ ...e })) },
  };
}

export function entity(fields: Record<string, unknown>): Readonly<Record<string, unknown>> {
  return { active: true, ...fields };
}

export const NO_ENTITIES = entitiesReply([]);
export const EMPTY_GROUND = cellsReply(
  [0, 0],
  [-2, -2],
  [
    [0, 0, 0, 0, 0],
    [0, 0, 0, 0, 0],
    [0, 0, 0, 0, 0],
    [0, 0, 0, 0, 0],
    [0, 0, 0, 0, 0],
  ],
);
