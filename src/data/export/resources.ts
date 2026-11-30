/** Master CSV resources for maps, scripts, contents and treasure flags (M2a). */

import { csvInteger, noneAsNull, parseCsvTable } from "./csv.ts";
import type { ContentEntry, ItemKind, MapResource } from "./types.ts";

/** asset_name is lower-case; the package directory starts with an upper-case letter. */
export function packageNameOf(mapName: string, assetName: string): string {
  if (assetName !== "") return assetName.charAt(0).toUpperCase() + assetName.slice(1);
  return mapName.replace(/_\d+$/u, "");
}

export function parseMapCsv(csvText: string): MapResource[] {
  return parseCsvTable(csvText).flatMap((row) => {
    const id = csvInteger(row.id);
    const name = (row.map_name ?? "").trim();
    if (id === null || id <= 0 || name === "") return [];
    const assetName = (row.asset_name ?? "").trim();
    const save = (row.save_availability ?? "").trim();
    return [
      {
        id,
        name,
        assetName,
        packageName: packageNameOf(name, assetName),
        titleKey: noneAsNull(row.map_title),
        areaId: csvInteger(row.area_id),
        saveAvailable: save === "" ? null : save === "1",
        monsterSetId: csvInteger(row.monster_set_id),
        encountAreaGridId: csvInteger(row.encount_area_grid_id),
        requiredStepsMin: csvInteger(row.required_steps_min),
        requiredStepsMax: csvInteger(row.required_steps_max),
        subtractSteps: csvInteger(row.subtract_steps),
      },
    ];
  });
}

export function parseScriptNames(csvText: string): Map<number, string> {
  const names = new Map<number, string>();
  for (const row of parseCsvTable(csvText)) {
    const id = csvInteger(row.id);
    const name = (row.script_name ?? "").trim();
    if (id !== null && name !== "") names.set(id, name);
  }
  return names;
}

const CONTENT_KINDS: Readonly<Record<number, ItemKind>> = {
  1: "item",
  2: "weapon",
  3: "armor",
  4: "magic",
  5: "gil",
  7: "command",
};

export function parseContentCsv(csvText: string): ContentEntry[] {
  return parseCsvTable(csvText).flatMap((row) => {
    const id = csvInteger(row.id);
    if (id === null || id <= 0) return [];
    const typeId = csvInteger(row.type_id);
    return [
      {
        id,
        nameKey: noneAsNull(row.mes_id_name),
        typeId,
        typeValue: csvInteger(row.type_value),
        kind: typeId === null ? "other" : (CONTENT_KINDS[typeId] ?? "other"),
      },
    ];
  });
}

/** treasure_type 1 is a chest and 2 a hidden item; map objects point at it by flag_id. */
export function parseTreasureBoxCsv(csvText: string): Map<number, number> {
  const types = new Map<number, number>();
  for (const row of parseCsvTable(csvText)) {
    const flag = csvInteger(row.flag);
    const treasureType = csvInteger(row.treasure_type);
    if (flag !== null && treasureType !== null) types.set(flag, treasureType);
  }
  return types;
}
