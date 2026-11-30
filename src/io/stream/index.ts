/**
 * The one definition of every event the bridge plugin pushes, plus the dispatcher the live
 * layer and the future simulated game share. Known types are narrowed by their own parser; an
 * unknown type becomes `UnknownStreamEvent` with the original record, so a newer bridge adding
 * an event cannot break the stream (the key log still receives the raw record).
 * Corresponds to docs/migration-plan.md §3 (L2) and §4.
 */

import { eventOf } from "./common.ts";
import { parseHelloEvent, type HelloEvent } from "./hello.ts";
import { parseSampleEvent, type SampleEvent } from "./sample.ts";
import {
  parseChoiceOpenEvent,
  parseDialogCloseEvent,
  parseDialogPlayEvent,
  type ChoiceOpenEvent,
  type DialogCloseEvent,
  type DialogPlayEvent,
} from "./dialog.ts";
import {
  parseAchievementProgressEvent,
  parseBestiaryRegisterEvent,
  parseSaveWriteEvent,
  parseSteamSetAchievementEvent,
  parseSteamSetProgressEvent,
  parseSystemMessageEvent,
  parseTimerEndEvent,
  parseTimerStartEvent,
  type AchievementProgressEvent,
  type BestiaryRegisterEvent,
  type SaveWriteEvent,
  type SteamSetAchievementEvent,
  type SteamSetProgressEvent,
  type SystemMessageEvent,
  type TimerEndEvent,
  type TimerStartEvent,
} from "./notices.ts";
import {
  parseMapChangeEvent,
  parsePositionChangeEvent,
  type MapChangeEvent,
  type PositionChangeEvent,
} from "./world.ts";
import {
  parseBattleActEvent,
  parseBattleAiEvent,
  parseBattleHitEvent,
  type BattleActEvent,
  type BattleAiEvent,
  type BattleHitEvent,
} from "./battle.ts";
import {
  parseWalkEndEvent,
  parseWalkProgressEvent,
  parseWalkStartEvent,
  type WalkEndEvent,
  type WalkProgressEvent,
  type WalkStartEvent,
} from "./walk.ts";

export type { StreamHeader } from "./common.ts";
export { parseHelloEvent, type HelloEvent } from "./hello.ts";
export { parseSampleEvent, type SampleEvent } from "./sample.ts";
export {
  parseChoiceOpenEvent,
  parseDialogCloseEvent,
  parseDialogPlayEvent,
  type ChoiceOpenEvent,
  type DialogCloseEvent,
  type DialogPlayEvent,
} from "./dialog.ts";
export {
  parseAchievementProgressEvent,
  parseBestiaryRegisterEvent,
  parseSaveWriteEvent,
  parseSteamSetAchievementEvent,
  parseSteamSetProgressEvent,
  parseSystemMessageEvent,
  parseTimerEndEvent,
  parseTimerStartEvent,
  type AchievementProgressEvent,
  type BestiaryRegisterEvent,
  type SaveWriteEvent,
  type SteamSetAchievementEvent,
  type SteamSetProgressEvent,
  type SystemMessageEvent,
  type TimerEndEvent,
  type TimerStartEvent,
} from "./notices.ts";
export {
  parseMapChangeEvent,
  parsePositionChangeEvent,
  type MapChangeEvent,
  type PositionChangeEvent,
} from "./world.ts";
export {
  parseBattleActEvent,
  parseBattleAiEvent,
  parseBattleHitEvent,
  type BattleAbilityRef,
  type BattleActBrief,
  type BattleActEvent,
  type BattleAiEvent,
  type BattleCommandRef,
  type BattleConditionRef,
  type BattleHitEvent,
  type BattleItemRef,
  type BattleUnitRef,
} from "./battle.ts";
export {
  parseWalkEndEvent,
  parseWalkProgressEvent,
  parseWalkStartEvent,
  type WalkEndEvent,
  type WalkProgressEvent,
  type WalkSegment,
  type WalkStartEvent,
} from "./walk.ts";

/** An event type this version does not know; the raw record is kept for the key log. */
export interface UnknownStreamEvent {
  readonly type: "unknown";
  /** The `type` string the bridge sent. */
  readonly rawType: string;
  /** The whole record, unknown, as it arrived. */
  readonly raw: unknown;
}

/** Every pushed event: the known bridge types plus the forward-compatible fallback. */
export type StreamEvent =
  | HelloEvent
  | SampleEvent
  | DialogPlayEvent
  | DialogCloseEvent
  | ChoiceOpenEvent
  | SystemMessageEvent
  | SaveWriteEvent
  | BestiaryRegisterEvent
  | SteamSetAchievementEvent
  | SteamSetProgressEvent
  | AchievementProgressEvent
  | TimerStartEvent
  | TimerEndEvent
  | MapChangeEvent
  | PositionChangeEvent
  | BattleActEvent
  | BattleHitEvent
  | BattleAiEvent
  | WalkStartEvent
  | WalkProgressEvent
  | WalkEndEvent
  | UnknownStreamEvent;

/**
 * Narrow one record by its `type`. A known event with a field of the wrong type throws a
 * Chinese error; an unknown type is returned as `UnknownStreamEvent`, never thrown.
 */
export function parseStreamEvent(value: unknown): StreamEvent {
  const body = eventOf(value, "解析推流事件");
  const type = body.type;
  if (typeof type !== "string" || type === "") {
    throw new Error("解析推流事件失败:type 不是字符串");
  }
  switch (type) {
    case "hello":
      return parseHelloEvent(body);
    case "sample":
      return parseSampleEvent(body);
    case "dialog.play":
      return parseDialogPlayEvent(body);
    case "dialog.close":
      return parseDialogCloseEvent(body);
    case "choice.open":
      return parseChoiceOpenEvent(body);
    case "sysmsg":
      return parseSystemMessageEvent(body);
    case "save.write":
      return parseSaveWriteEvent(body);
    case "bestiary.register":
      return parseBestiaryRegisterEvent(body);
    case "steam.setAchievement":
      return parseSteamSetAchievementEvent(body);
    case "steam.setProgress":
      return parseSteamSetProgressEvent(body);
    case "achievement.progress":
      return parseAchievementProgressEvent(body);
    case "timer.start":
      return parseTimerStartEvent(body);
    case "timer.end":
      return parseTimerEndEvent(body);
    case "map.change":
      return parseMapChangeEvent(body);
    case "pos.change":
      return parsePositionChangeEvent(body);
    case "battle.act":
      return parseBattleActEvent(body);
    case "battle.hit":
      return parseBattleHitEvent(body);
    case "battle.ai":
      return parseBattleAiEvent(body);
    case "walk.start":
      return parseWalkStartEvent(body);
    case "walk.progress":
      return parseWalkProgressEvent(body);
    case "walk.end":
      return parseWalkEndEvent(body);
    default:
      return { type: "unknown", rawType: type, raw: value };
  }
}
