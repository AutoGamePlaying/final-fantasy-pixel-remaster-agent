/**
 * `query("encounters")`: what can attack at the player's cell and every formation the loaded
 * map (or world-map region) can roll. Rates are per mille from `MonsterSetNRate`; bridge
 * 0.13.7 adds `enabled`, `vehicle` and the whole-map union, 0.13.8 the grid numbers.
 */

import {
  booleanOrFalse,
  booleanOrNull,
  cellOrNull,
  listOrEmpty,
  nameOrNull,
  numberOrNull,
  recordOrNull,
  replyMember,
  stringOrNull,
  type Cell,
} from "./common.ts";

export interface EncounterMonster {
  /** The monster's display name; null when its master row is missing. */
  readonly name: string | null;
  /** Bestiary number (`PictureBookGroup.Group`); null when the book has no entry. */
  readonly book: number | null;
}

export interface EncounterParty {
  /** MonsterParty id. */
  readonly id: number | null;
  /** Roll weight in per mille (0-1000); a formation with rate 0 never appears. */
  readonly rate: number;
  /** `MonsterParty.NotEscape`: the party cannot flee this fight. */
  readonly notEscape: boolean;
  readonly monsters: EncounterMonster[];
}

export interface EncounterRegion {
  /** Encounter grid number (`EncountGridData`). */
  readonly grid: number | null;
  /** Area bounds in cells; both null when the world map reports 0/0/0/0. */
  readonly start: Cell | null;
  readonly end: Cell | null;
  /** True for the region under the player. */
  readonly current: boolean;
  readonly parties: EncounterParty[];
}

export interface EncounterVehicle {
  readonly id: number | null;
  /** `TransportationInfo.EncountFlag`: this vehicle can roll encounters. */
  readonly encounter: boolean | null;
}

export interface EncounterMap {
  /** `map`: scanned the whole map; `area`: only the current world-map region. */
  readonly scope: "map" | "area" | null;
  /** Encounter grid numbers the map/region carries. */
  readonly grids: number[];
  /** Parties the whole map can roll, deduplicated by party id. */
  readonly parties: EncounterParty[];
  /** MonsterSet ids behind the union (`map.debug.setIds`). */
  readonly setIds: number[];
  /** Why the whole-map union failed; null when it read correctly. */
  readonly error: string | null;
}

export interface EncounterTable {
  /** The MonsterSet under the player. */
  readonly monsterSet: number | null;
  readonly parties: EncounterParty[];
  /** The world-map area at the player, when the map has areas. */
  readonly region: EncounterRegion | null;
  /** Every area the loaded map model carries. */
  readonly regions: EncounterRegion[];
  /** False when a story script turned encounters off; null when unreadable. */
  readonly enabled: boolean | null;
  /** The vehicle the player is on, or null on foot / when unreadable. */
  readonly vehicle: EncounterVehicle | null;
  /** The whole map's union; null for an older bridge. */
  readonly map: EncounterMap | null;
}

export function parseEncounters(reply: unknown): EncounterTable {
  const body = recordOrNull(replyMember(reply, "encounters", "查遇敌"), "encounters", "查遇敌");
  if (body === null) {
    return {
      monsterSet: null,
      parties: [],
      region: null,
      regions: [],
      enabled: null,
      vehicle: null,
      map: null,
    };
  }
  const vehicle = recordOrNull(body.vehicle, "encounters.vehicle", "查遇敌");
  return {
    monsterSet: numberOrNull(body.monsterSet, "encounters.monsterSet", "查遇敌"),
    parties: parseParties(body.parties, "encounters.parties", false),
    region: parseRegion(body.region, "encounters.region"),
    regions: listOrEmpty(body.regions, "encounters.regions", "查遇敌")
      .map((item, index) => parseRegion(item, `encounters.regions[${index}]`))
      .filter((region): region is EncounterRegion => region !== null),
    enabled: booleanOrNull(body.enabled, "encounters.enabled", "查遇敌"),
    vehicle:
      vehicle === null
        ? null
        : {
            id: numberOrNull(vehicle.id, "encounters.vehicle.id", "查遇敌"),
            encounter: booleanOrNull(vehicle.encounter, "encounters.vehicle.encounter", "查遇敌"),
          },
    map: parseMap(body.map),
  };
}

function parseParties(value: unknown, path: string, dropEmpty: boolean): EncounterParty[] {
  const parties = listOrEmpty(value, path, "查遇敌").map((item, index) =>
    parseParty(item, `${path}[${index}]`),
  );
  return dropEmpty ? parties.filter((party) => party.monsters.length > 0) : parties;
}

function parseParty(value: unknown, path: string): EncounterParty {
  const body = recordOrNull(value, path, "查遇敌");
  if (body === null) throw new Error(`查遇敌失败:${path} 不是对象`);
  return {
    id: numberOrNull(body.id, `${path}.id`, "查遇敌"),
    rate: numberOrNull(body.rate, `${path}.rate`, "查遇敌") ?? 0,
    notEscape: booleanOrFalse(body.notEscape, `${path}.notEscape`, "查遇敌"),
    monsters: listOrEmpty(body.monsters, `${path}.monsters`, "查遇敌").map((item, index) => {
      const monster = recordOrNull(item, `${path}.monsters[${index}]`, "查遇敌");
      if (monster === null) {
        throw new Error(`查遇敌失败:${path}.monsters[${index}] 不是对象`);
      }
      return {
        name: nameOrNull(monster.name, `${path}.monsters[${index}].name`, "查遇敌"),
        book: numberOrNull(monster.book, `${path}.monsters[${index}].book`, "查遇敌"),
      };
    }),
  };
}

function parseRegion(value: unknown, path: string): EncounterRegion | null {
  const body = recordOrNull(value, path, "查遇敌");
  if (body === null) return null;
  const parties = parseParties(body.parties, `${path}.parties`, true);
  return {
    grid: numberOrNull(body.grid, `${path}.grid`, "查遇敌"),
    start: cellOrNull(body.start, `${path}.start`, "查遇敌"),
    end: cellOrNull(body.end, `${path}.end`, "查遇敌"),
    current: booleanOrFalse(body.current, `${path}.current`, "查遇敌"),
    parties,
  };
}

function parseMap(value: unknown): EncounterMap | null {
  const body = recordOrNull(value, "encounters.map", "查遇敌");
  if (body === null) return null;
  const scope = stringOrNull(body.scope, "encounters.map.scope", "查遇敌");
  const debug = recordOrNull(body.debug, "encounters.map.debug", "查遇敌");
  return {
    scope: scope === "map" || scope === "area" ? scope : null,
    grids: numbers(body.grids, "encounters.map.grids"),
    parties: parseParties(body.parties, "encounters.map.parties", true),
    setIds: numbers(debug?.setIds, "encounters.map.debug.setIds"),
    error: stringOrNull(body.error, "encounters.map.error", "查遇敌"),
  };
}

function numbers(value: unknown, path: string): number[] {
  return listOrEmpty(value, path, "查遇敌").map((item, index) => {
    if (typeof item !== "number" || !Number.isFinite(item)) {
      throw new Error(`查遇敌失败:${path}[${index}] 不是数字`);
    }
    return item;
  });
}
