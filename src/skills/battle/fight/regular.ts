/**
 * A regular battle and the patching up after it (task 14). The map's table fights it when the
 * chapter plan wrote one, else the default table (healers heal).
 *
 * 11-03: a wipe in FF5 is not always a game over. In the `北山` (North Mountain) cave (map 229)
 * four members wiped to three `风筝猫` (Gaelicat) and the scene stayed Battle; one or two confirms
 * put them back at (20,12), HP at 30-50% and still poisoned. The west valley goblins sent them to
 * (15,68) at full HP, and `玛基莎` (Magissa)'s boss battle to map 232 (38,13), full HP and cured.
 * Saves and gil did not change and the title never came back, so a wipe must not load: look at
 * where the game actually went (wipeReport) before deciding.
 *
 * Corresponds to docs/migration-plan.md §3 and §6 M5; migrated from the old repository's
 * engine/skills/battle.ts.
 */

import type { BattleUnit, GameIO, PartyMember, Sample } from "../../../io/index.ts";
import { pyRound, truthy } from "../../../shared/index.ts";
import { menuContext } from "../../menu/context.ts";
import { show } from "../../menu/format.ts";
import { battleUnits, gapText } from "../record/index.ts";
import type { BattleResult } from "../record/index.ts";
import * as gambit from "../rules/index.ts";
import { judge, patchUp, wipeReport } from "./after.ts";
import { FLEE_CLOSE_MENU, FLEE_TIMEOUT_MS, fleeWith } from "./flee.ts";
import { fight } from "./fight.ts";
import { enemyNames } from "./state.ts";
import type { BattleHooks, RegularOptions, Say } from "./types.ts";

/** A regular battle and the recovery after it; returns one human-readable line. */
export async function regular(
  io: GameIO,
  hooks: BattleHooks = {},
  say: Say = () => undefined,
  slot = 20,
  options: RegularOptions = {},
): Promise<string> {
  const context = menuContext(io);
  const started = io.now();
  const startedAt = new Date().toISOString();
  const sample = await context.client.sample();
  const mapId = sample.user?.mapId ?? null;
  const battle = sample.battle;
  const enemies = battle?.enemies ?? [];
  const names = enemyNames(enemies);
  // Unknown boss/notEscape means "cannot flee" (task 38); only an explicit false allows it.
  const boss = battle?.boss !== false || enemies.some((enemy) => enemy.boss);
  const notEscape = battle?.notEscape !== false;
  const table = hooks.tableFor ? hooks.tableFor(mapId) : null;
  const which = truthy(table) ? "这张地图的策略" : "默认规则";
  const index = hooks.tableIndexFor?.(mapId) ?? null;
  const session = hooks.recorder?.start({
    mapId,
    mapName: placeName(sample),
    boss: false,
    enemies: battleUnits(enemies),
    party: battleUnits(partyRows(sample.party)),
    table: truthy(table)
      ? { kind: "map", mapId, table: index === null ? null : index + 1 }
      : { kind: "default", mapId },
    startedAt,
    startedMs: started,
  });
  // 11-05: on the way through a map the party runs first; a boss or a notEscape formation is
  // fought with the rule table as usual.
  let fleeNote = "";
  if (options.flee === true) {
    if (boss) {
      fleeNote = "这场逃不了(首领战)";
    } else if (notEscape) {
      fleeNote = "这场逃不了(遇敌组 notEscape)";
    } else {
      const attempt = await fleeWith(context, FLEE_TIMEOUT_MS, {
        closeMenu: FLEE_CLOSE_MENU,
      });
      if (attempt.fled) {
        const detail = `逃跑成功(用了 ${secondsText(attempt.seconds)} 秒)`;
        await session?.finish(io.now(), "ok", detail);
        const note = hooks.report ? await hooks.report(mapId, "ok", detail) : "";
        return detail + (names === "" ? "" : `(敌人:${names})`) + (note ? `;${note}` : "");
      }
      fleeNote = `逃跑没成功(${attempt.reason})`;
    }
  }
  const result = await fight(
    io,
    truthy(table) ? table : gambit.defaultTable(sample.party),
    300,
    () => undefined,
    hooks.elements ?? null,
    {
      record: session,
      ...(hooks.instinct === undefined ? {} : { instinct: hooks.instinct }),
    },
  );
  const foughtAt = io.now();
  if (result.fled === true) {
    const detail = `逃跑成功(用了 ${secondsText(result.fledSeconds ?? 0)} 秒)`;
    await session?.finish(foughtAt, "ok", detail);
    const note = hooks.report ? await hooks.report(mapId, "ok", detail) : "";
    return detail + (names === "" ? "" : `(敌人:${names})`) + (note ? `;${note}` : "");
  }
  if (result.error === "wiped") {
    await session?.finish(foughtAt, "wipe", "全员倒下");
    const note = hooks.report ? await hooks.report(mapId, "lost", "全员倒下") : "";
    const where = await wipeReport(io, names, slot);
    return where + (note ? `;${note}` : "");
  }
  const [verdict, judgeDetail] = await judge(io);
  const gaps = gapText(result.gaps);
  const detail = gaps === "" ? judgeDetail : `${judgeDetail};${gaps}`;
  const outcome: BattleResult =
    result.error === "timeout"
      ? "timeout"
      : verdict === "lost"
        ? "wipe"
        : verdict === "hard"
          ? "hard"
          : "ok";
  await session?.finish(foughtAt, outcome, result.error === "timeout" ? "战斗超时" : detail);
  const note = hooks.report ? await hooks.report(mapId, verdict, detail) : "";
  if (verdict === "lost") {
    const where = await wipeReport(io, names, slot);
    return where + (note ? `;${note}` : "");
  }
  const healed = await patchUp(io, say, 4, hooks.onIncident, hooks.heal);
  const healedLines = healed.actions.map((action) => action.detail);
  let message = `按${which}打完 ${show(pyRound((io.now() - started) / 1000, 0))} 秒(敌人:${names};${detail})`;
  if (!result.ok) message = `战斗没打完:${show(result.error)}`;
  if (fleeNote !== "") message = `${fleeNote},${message}`;
  return (
    message +
    (result.learned.length > 0 ? `;${result.learned.join(";")}` : "") +
    (healedLines.length > 0 ? "," + healedLines.join(";") : "") +
    (gaps === "" ? "" : `;${gaps}`) +
    (note ? `;${note}` : "")
  );
}

function secondsText(seconds: number): string {
  return String(pyRound(seconds, 1));
}

/** The same "area, then location" naming the old status helper used. */
function placeName(sample: Sample | null): string {
  return [sample?.user?.areaText, sample?.user?.locationText]
    .map((value) => value ?? "")
    .filter((value) => value !== "")
    .join(" ");
}

/** The sample party as the record's battle units; the party side has no bestiary or boss. */
function partyRows(party: readonly PartyMember[]): BattleUnit[] {
  return party.map((member) => ({
    name: member.name,
    id: member.id,
    book: null,
    hp: member.hp,
    maxHp: member.maxHp,
    mp: member.mp,
    status: [...member.status],
    boss: false,
  }));
}
