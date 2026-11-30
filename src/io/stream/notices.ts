/**
 * One-off notices: system messages, save writes, bestiary registrations, Steam / in-game
 * achievement progress and the FF5 countdown (Hooks.cs, GameState.Timer.cs). Each is pushed
 * when it happens, not sampled.
 */

import { booleanOrFalse, booleanOrNull, numberOrNull, stringOrNull } from "../replies/common.ts";
import { eventOf, headerOf, type StreamHeader } from "./common.ts";

export interface SystemMessageEvent extends StreamHeader {
  readonly type: "sysmsg";
  readonly state: string | null;
  /** Message key (`MSG_...`); null when the game did not provide one. */
  readonly id: string | null;
  readonly text: string | null;
}

export interface SaveWriteEvent extends StreamHeader {
  readonly type: "save.write";
  /** Save slot written; null when the list controller had no slot. */
  readonly slot: number | null;
  /** The game's `FileOperationUtility.ResultCode` name (`Success` ...). */
  readonly result: string | null;
}

export interface BestiaryRegisterEvent extends StreamHeader {
  readonly type: "bestiary.register";
  /** Monster id the picture book registered. */
  readonly monster: number | null;
  /** The count the game passed to `Registration`. */
  readonly count: number | null;
}

export interface SteamSetAchievementEvent extends StreamHeader {
  readonly type: "steam.setAchievement";
  /** Steam API name. */
  readonly api: string | null;
}

export interface SteamSetProgressEvent extends StreamHeader {
  readonly type: "steam.setProgress";
  /** Steam API name. */
  readonly api: string | null;
  readonly value: number | null;
}

export interface AchievementProgressEvent extends StreamHeader {
  readonly type: "achievement.progress";
  /** `AchievementManager.Type` name. */
  readonly kind: string | null;
  readonly value: number | null;
  readonly condition: number | null;
  /** True when the game reports this as an addition. */
  readonly additional: boolean;
  /** The progress after the change (`GetProgress`). */
  readonly now: number | null;
}

export interface TimerStartEvent extends StreamHeader {
  readonly type: "timer.start";
  /** Remaining seconds, one decimal place. */
  readonly seconds: number | null;
  readonly paused: boolean | null;
  /** Total length in seconds, one decimal place. */
  readonly required: number | null;
}

export interface TimerEndEvent extends StreamHeader {
  readonly type: "timer.end";
  /** `finished`, `cleared` or `restarted`. */
  readonly reason: string | null;
}

const SYSTEM = "解析 sysmsg 事件";
const SAVE = "解析 save.write 事件";
const BESTIARY = "解析 bestiary.register 事件";
const SET_ACHIEVEMENT = "解析 steam.setAchievement 事件";
const SET_PROGRESS = "解析 steam.setProgress 事件";
const ACHIEVEMENT = "解析 achievement.progress 事件";
const TIMER_START = "解析 timer.start 事件";
const TIMER_END = "解析 timer.end 事件";

export function parseSystemMessageEvent(value: unknown): SystemMessageEvent {
  const body = eventOf(value, SYSTEM);
  return {
    ...headerOf(body, SYSTEM),
    type: "sysmsg",
    state: stringOrNull(body.state, "sysmsg.state", SYSTEM),
    id: stringOrNull(body.id, "sysmsg.id", SYSTEM),
    text: stringOrNull(body.text, "sysmsg.text", SYSTEM),
  };
}

export function parseSaveWriteEvent(value: unknown): SaveWriteEvent {
  const body = eventOf(value, SAVE);
  return {
    ...headerOf(body, SAVE),
    type: "save.write",
    slot: numberOrNull(body.slot, "save.write.slot", SAVE),
    result: stringOrNull(body.result, "save.write.result", SAVE),
  };
}

export function parseBestiaryRegisterEvent(value: unknown): BestiaryRegisterEvent {
  const body = eventOf(value, BESTIARY);
  return {
    ...headerOf(body, BESTIARY),
    type: "bestiary.register",
    monster: numberOrNull(body.monster, "bestiary.register.monster", BESTIARY),
    count: numberOrNull(body.count, "bestiary.register.count", BESTIARY),
  };
}

export function parseSteamSetAchievementEvent(value: unknown): SteamSetAchievementEvent {
  const body = eventOf(value, SET_ACHIEVEMENT);
  return {
    ...headerOf(body, SET_ACHIEVEMENT),
    type: "steam.setAchievement",
    api: stringOrNull(body.api, "steam.setAchievement.api", SET_ACHIEVEMENT),
  };
}

export function parseSteamSetProgressEvent(value: unknown): SteamSetProgressEvent {
  const body = eventOf(value, SET_PROGRESS);
  return {
    ...headerOf(body, SET_PROGRESS),
    type: "steam.setProgress",
    api: stringOrNull(body.api, "steam.setProgress.api", SET_PROGRESS),
    value: numberOrNull(body.value, "steam.setProgress.value", SET_PROGRESS),
  };
}

export function parseAchievementProgressEvent(value: unknown): AchievementProgressEvent {
  const body = eventOf(value, ACHIEVEMENT);
  return {
    ...headerOf(body, ACHIEVEMENT),
    type: "achievement.progress",
    kind: stringOrNull(body.kind, "achievement.progress.kind", ACHIEVEMENT),
    value: numberOrNull(body.value, "achievement.progress.value", ACHIEVEMENT),
    condition: numberOrNull(body.condition, "achievement.progress.condition", ACHIEVEMENT),
    additional: booleanOrFalse(body.additional, "achievement.progress.additional", ACHIEVEMENT),
    now: numberOrNull(body.now, "achievement.progress.now", ACHIEVEMENT),
  };
}

export function parseTimerStartEvent(value: unknown): TimerStartEvent {
  const body = eventOf(value, TIMER_START);
  return {
    ...headerOf(body, TIMER_START),
    type: "timer.start",
    seconds: numberOrNull(body.seconds, "timer.start.seconds", TIMER_START),
    paused: booleanOrNull(body.paused, "timer.start.paused", TIMER_START),
    required: numberOrNull(body.required, "timer.start.required", TIMER_START),
  };
}

export function parseTimerEndEvent(value: unknown): TimerEndEvent {
  const body = eventOf(value, TIMER_END);
  return {
    ...headerOf(body, TIMER_END),
    type: "timer.end",
    reason: stringOrNull(body.reason, "timer.end.reason", TIMER_END),
  };
}
