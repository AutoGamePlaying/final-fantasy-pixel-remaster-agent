/**
 * After a battle: judging how it went, the wipe report that decides whether the game really
 * went to the title screen, and the field patch-up (task 14; tasks 91/175 in the old plan).
 * The old code kept the party rows as raw replies and narrowed them itself; the typed sample
 * party is used here. Task 19 removed the duplicate heal/select/verify implementation: the
 * healing itself is `healParty` in `skills/recovery/field.ts`, and `patchUp` only waits for the
 * battle scene to end. Corresponds to docs/migration-plan.md §3 and §6 M5; migrated from the
 * old repository's engine/skills/battle.ts.
 */

import type { GameIO, PartyMember, Sample } from "../../../io/index.ts";
import { describeError } from "../../../shared/index.ts";
import { healParty, type HealPartyResult } from "../../recovery/index.ts";
import { menuContext } from "../../menu/context.ts";
import { show } from "../../menu/format.ts";
import { loadGame } from "../../menu/load.ts";
import * as gambit from "../rules/index.ts";
import { isAbortError } from "./state.ts";
import type { PatchUpOptions } from "./types.ts";

/** How the battle went, from the party afterwards: lost, hard (someone down or under 40%), ok. */
export async function judge(io: GameIO): Promise<[string, string]> {
  const context = menuContext(io);
  return judgePlayers((await context.client.sample()).party);
}

/** The same verdict from rows the fight already read, so recording needs no extra query. */
export function judgePlayers(party: readonly PartyMember[]): [string, string] {
  if (party.length === 0) return ["ok", "读不到队伍"];
  const down = party.filter((member) => (member.hp ?? 0) <= 0).map((member) => show(member.name));
  const total = party.reduce((sum, member) => sum + (member.hp ?? 0), 0);
  const top = party.reduce((sum, member) => sum + (member.maxHp ?? 0), 0) || 1;
  if (down.length === party.length) return ["lost", "全员倒下"];
  if (down.length > 0) return ["hard", `${down.join("、")}倒下`];
  const percent = Math.floor((100 * total) / top);
  if (total / top < 0.4) return ["hard", `全队 HP 只剩 ${percent}%`];
  return ["ok", `全队 HP ${percent}%`];
}

/**
 * 11-03: in FF5 a wipe does not always end the game. The party is put back at the entrance of
 * the map (or the boss's map), and the title screen does not come back. Say where they are and
 * leave the save alone; only a real title screen is loaded.
 */
export async function wipeReport(io: GameIO, names: string, slot = 20): Promise<string> {
  const context = menuContext(io);
  const who = names === "" ? "未知敌人" : names;
  const pos = await context.client.pos();
  const state = pos.state ?? "";
  let sample: Sample | null = null;
  let readError = "";
  try {
    sample = await context.client.sample();
  } catch (error) {
    // Cancellation belongs to dsh, not to a failed reading: let the tool boundary see it.
    if (isAbortError(error)) throw error;
    readError = describeError(error);
  }
  const sampleBattle = sample?.battle ?? null;
  if (pos.battle || state === "Battle" || sampleBattle?.active === true) {
    return `全灭(敌人:${who}),按了确认还是停在战斗画面(状态 ${show(state || "读不到")}),没有读档`;
  }
  if (state === "GotoTitle" || state === "Init" || isTitleScene(sample)) {
    const loaded = await loadGame(io, slot);
    return `全灭(敌人:${who}),游戏回到了标题画面;${loaded}`;
  }
  const mapId = pos.map ?? sample?.user?.mapId ?? null;
  const cell = pos.cell;
  if (mapId !== null && cell !== null) {
    const party = (sample?.party ?? [])
      .map((member) => {
        const marks = gambit.statuses(member);
        const status = marks.length > 0 ? `[${marks.join("、")}]` : "";
        return `${show(member.name)} ${show(member.hp)}/${show(member.maxHp)}${status}`;
      })
      .join("、");
    const team = party === "" ? "读不到队伍" : party;
    const read = readError === "" ? "" : `(读不到场景:${readError})`;
    return (
      `全灭(敌人:${who}),游戏把队伍放回了地图 ${show(mapId)} 的 ` +
      `(${cell.join(",")})${read};${team}。没有读档,` +
      "先把队伍回复,再考虑回城补给、换策略或练级。"
    );
  }
  const read = readError === "" ? "" : `;读不到场景:${readError}`;
  return `全灭(敌人:${who}),按了确认但没有回到地图(状态 ${show(state || "读不到")}${read}),也没有读档`;
}

/** 10-29: on the title screen the bridge reports scene "Title" with a null state. */
function isTitleScene(sample: Sample | null): boolean {
  const scene = sample?.scene ?? null;
  return scene !== null && scene.name === "Title" && (scene.state === null || scene.state === "");
}

/**
 * Task 91: after a battle bring the party back over the HP threshold. Task 19: this only waits
 * for the battle scene to end and hands the healing to `healParty`; the old thresholds map to
 * its options. Task 66: the structured `HealPartyResult` is returned as is, so a caller can
 * tell whether anyone was healed; it writes the Chinese display text itself.
 *
 * The dated experience for the healing rules (10-27 eye drops, 11-11 Siren, 11-12 Ether and the
 * boss 95% line) lives with those rules in `src/skills/recovery/field.ts`.
 */
export async function patchUp(
  io: GameIO,
  say: (line: string) => void = () => undefined,
  casts = 4,
  report?: (message: string) => void,
  options: PatchUpOptions = {},
): Promise<HealPartyResult> {
  const context = menuContext(io);
  // The bridge waits up to 30 s; the transport may take 40 s (old patchUp's numbers). healParty
  // must not wait again (waitForBattleEnd: false), so the battle end is polled exactly once.
  await context.client.wait(30_000, 40_000);
  const healed = await healParty(io, {
    fullHpPercent: options.hpTarget ?? 70,
    mpReservePercent: options.mpReservePercent ?? 30,
    itemHpPercent: options.itemHpPercent ?? 40,
    allowTent: options.allowTent === true,
    attempts: casts,
    waitForBattleEnd: false,
    say: (line) => {
      say(`  ${line}`);
    },
    report,
  });
  return healed;
}
