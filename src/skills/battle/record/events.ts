/**
 * Folding the io layer's typed `battle.act` / `battle.hit` pushes (task 40, bridge 0.13) into
 * the record's event shape. Names already arrive cleaned of icon markers, and a missing field is
 * null; this module only maps them, never re-reads the raw JSON. Corresponds to
 * docs/migration-plan.md §6 M5; migrated from engine/battle-record.ts.
 */

import type { BattleActEvent, BattleHitEvent } from "../../../io/index.ts";
import type { BattleRecordEvent } from "./types.ts";

/** One typed push; null when the action has no actor to name. */
export function parseBattleEvent(
  event: BattleActEvent | BattleHitEvent,
  fallbackAt: number,
): BattleRecordEvent | null {
  const brief = event.type === "battle.hit" ? event.act : event;
  const actor = brief?.actor?.name ?? "";
  if (actor === "") return null;
  const command = brief?.command?.name ?? "";
  const abilities = (brief?.abilities ?? [])
    .map((ability) => ability.name ?? "")
    .filter((name) => name !== "");
  const action = abilities[0] ?? command;
  const targets =
    event.type === "battle.hit"
      ? [event.target?.name ?? ""]
      : (event.targets ?? []).map((unit) => unit.name ?? "");
  const target = targets.filter((name) => name !== "").join("、");
  const counter = brief?.counter ?? false;
  const at = fallbackAt;
  const magic =
    /魔法|召唤|青魔法|时魔法|白魔法|黑魔法/u.test(command) ||
    /炎|冰|雷|风|水|土|毒|神圣|核融|陨石|究极|治疗|复活|护盾|加速|减速|沉默|睡眠|麻痹|混乱/u.test(
      action,
    );
  if (event.type === "battle.act") {
    return {
      at,
      kind: event.type,
      actor,
      action,
      target,
      counter,
      value: null,
      heal: false,
      magic,
    };
  }
  const value = event.value;
  const hit = event.hit ?? "";
  const heal = event.heal || hit === "Recovery";
  const miss = event.miss || hit === "Miss";
  const conditions = event.conditions
    .map((condition) => condition.name ?? "")
    .filter((name) => name !== "");
  const detail = [miss ? "落空" : "", hit, ...conditions].filter((part) => part !== "").join("·");
  return {
    at,
    kind: event.type,
    actor,
    action,
    target,
    counter,
    value,
    heal,
    magic,
    ...(detail === "" ? {} : { detail }),
  };
}
