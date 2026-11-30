/**
 * The Steam walkthrough's per-area monster tables (task 93 follow-up). `Guide` parses shops
 * and treasures but not these tables. It corresponds to docs/migration-plan.md §3 and task
 * M7; ported from dsh/src/engine/knowledge/steam-monsters.ts. The cached section text carries:
 *
 *     BESTIARY: TEST CAVERN
 *     ID MONSTER HP MP GIL EXP
 *     001 Moss Pup 24 4 6 3
 *     BM: Test Spark
 *
 * The bestiary page (`Guide.bestiary`, number → English name) is the base when no game-data
 * export exists; these tables add where each number appears, its table stats and its
 * blue-magic note. Read only, and tolerant of the walkthrough's filler characters and spacing.
 * Merging these rows into game data is the knowledge layer's job and is not migrated here.
 */

import type { Guide } from "./kb.ts";

/** A guide table's origin; kept apart from the game-data merge's richer source type. */
export interface GuideSource {
  readonly kind: "guide";
  readonly ref: string;
}

export interface SteamAreaMonster {
  readonly area: string;
  readonly book: number;
  readonly name: string;
  readonly hp: number | null;
  readonly mp: number | null;
  readonly gil: number | null;
  readonly exp: number | null;
  readonly blueMagic: readonly string[];
  readonly source: GuideSource;
}

export interface SteamAreaTable {
  readonly area: string;
  readonly section: string;
  readonly source: GuideSource;
  readonly monsters: readonly SteamAreaMonster[];
}

const FILLER = /\u3164|\u00a0|\u200a|\u200b|\u200c|\ufeff/g;
const ID = /^\d{3}$/;
const COUNT = /^\d+$/;

function clean(value: string): string {
  return value.replace(FILLER, " ").replace(/\s+/g, " ").trim();
}

function blueNames(value: string): string[] {
  return [
    ...new Set(
      value
        .split(/,|;|\/|\band\b/gi)
        .map((name) => name.trim())
        .filter((name) => name !== ""),
    ),
  ];
}

function countOf(value: string): number | null {
  return COUNT.test(value) ? Number.parseInt(value, 10) : null;
}

/**
 * Every `BESTIARY:` table in the walkthrough, in section order. A table starts after the
 * `EXP` header cell; rows are id / name / HP / MP / GIL / EXP with an optional `BM:` line.
 * Anything that does not fit ends the table, so prose after it is ignored.
 */
export function steamAreaTables(guide: Guide | null): SteamAreaTable[] {
  if (guide === null) return [];
  const out: SteamAreaTable[] = [];
  for (const section of guide.walkthrough) {
    const lines = section.text.split("\n");
    for (let index = 0; index < lines.length; index += 1) {
      const marker = lines[index];
      if (!marker?.includes("BESTIARY:")) continue;
      const area = clean(marker.slice(marker.indexOf("BESTIARY:") + "BESTIARY:".length))
        .replace(/\s+AREA$/i, "")
        .trim();
      if (area === "") continue;
      let row = index + 1;
      while (row < lines.length && clean(lines[row] ?? "") !== "EXP") row += 1;
      row += 1;
      const monsters: SteamAreaMonster[] = [];
      const source: GuideSource = {
        kind: "guide",
        ref: `steam:${section.title}`,
      };
      while (row + 5 < lines.length) {
        const bookText = clean(lines[row] ?? "");
        const name = clean(lines[row + 1] ?? "");
        const hp = countOf(clean(lines[row + 2] ?? ""));
        const mp = countOf(clean(lines[row + 3] ?? ""));
        const gil = countOf(clean(lines[row + 4] ?? ""));
        const exp = countOf(clean(lines[row + 5] ?? ""));
        if (!ID.test(bookText) || name === "" || hp === null || mp === null) break;
        if (gil === null || exp === null) break;
        row += 6;
        let blue: string[] = [];
        const next = clean(lines[row] ?? "");
        if (/^BM\s*:/i.test(next)) {
          blue = blueNames(next.replace(/^BM\s*:/i, ""));
          row += 1;
        }
        monsters.push({
          area,
          book: Number.parseInt(bookText, 10),
          name,
          hp,
          mp,
          gil,
          exp,
          blueMagic: blue,
          source,
        });
      }
      if (monsters.length > 0) out.push({ area, section: section.title, source, monsters });
      index = row - 1;
    }
  }
  return out;
}
