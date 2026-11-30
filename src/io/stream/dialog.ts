/**
 * Dialog and choice pushes (Hooks.cs `DialogPlay`, `DialogClose`, `SelectOpen`, `ChoiceOpen`).
 * They arrive while the main state is `Message` / `Event`, so the state is carried along for
 * the key log. Speaker names leave this layer cleaned of icon markers.
 */

import {
  booleanOrFalse,
  nameOrNull,
  numberOrNull,
  stringOrNull,
  stringsOrEmpty,
} from "../replies/common.ts";
import { eventOf, headerOf, type StreamHeader } from "./common.ts";

export interface DialogPlayEvent extends StreamHeader {
  readonly type: "dialog.play";
  /** Main-game state when the window opened (`Message`, `Event` ...). */
  readonly state: string | null;
  /** True for the field window, false for a battle/menu window. */
  readonly field: boolean;
  /** True when the game is advancing pages by itself. */
  readonly auto: boolean;
  /** Speaker name, icon markers removed; null when the box has none. */
  readonly speaker: string | null;
  /** The lines currently shown, one per drawn line. */
  readonly lines: string[];
  /** Message IDs matched to these lines by the bridge's lookups. */
  readonly ids: string[];
  /** IDs looked up since the previous dialog, for offline analysis. */
  readonly lookups: string[];
}

export interface DialogCloseEvent extends StreamHeader {
  readonly type: "dialog.close";
  readonly state: string | null;
}

export interface ChoiceOpenEvent extends StreamHeader {
  readonly type: "choice.open";
  /** `select` for the two-option window, `multiple` for the multi-option one. */
  readonly kind: string | null;
  readonly state: string | null;
  /** Highlighted option for `select`; null for `multiple` or when unreadable. */
  readonly default: number | null;
  /** Option texts from the message list; empty for a system yes/no prompt. */
  readonly options: string[];
  /** Labels drawn on screen, used when the message list is empty. */
  readonly labels: string[];
}

const PLAY = "解析 dialog.play 事件";
const CLOSE = "解析 dialog.close 事件";
const CHOICE = "解析 choice.open 事件";

export function parseDialogPlayEvent(value: unknown): DialogPlayEvent {
  const body = eventOf(value, PLAY);
  return {
    ...headerOf(body, PLAY),
    type: "dialog.play",
    state: stringOrNull(body.state, "dialog.play.state", PLAY),
    field: booleanOrFalse(body.field, "dialog.play.field", PLAY),
    auto: booleanOrFalse(body.auto, "dialog.play.auto", PLAY),
    speaker: nameOrNull(body.speaker, "dialog.play.speaker", PLAY),
    lines: stringsOrEmpty(body.lines, "dialog.play.lines", PLAY),
    ids: stringsOrEmpty(body.ids, "dialog.play.ids", PLAY),
    lookups: stringsOrEmpty(body.lookups, "dialog.play.lookups", PLAY),
  };
}

export function parseDialogCloseEvent(value: unknown): DialogCloseEvent {
  const body = eventOf(value, CLOSE);
  return {
    ...headerOf(body, CLOSE),
    type: "dialog.close",
    state: stringOrNull(body.state, "dialog.close.state", CLOSE),
  };
}

export function parseChoiceOpenEvent(value: unknown): ChoiceOpenEvent {
  const body = eventOf(value, CHOICE);
  return {
    ...headerOf(body, CHOICE),
    type: "choice.open",
    kind: stringOrNull(body.kind, "choice.open.kind", CHOICE),
    state: stringOrNull(body.state, "choice.open.state", CHOICE),
    default: numberOrNull(body.default, "choice.open.default", CHOICE),
    options: stringsOrEmpty(body.options, "choice.open.options", CHOICE),
    labels: stringsOrEmpty(body.labels, "choice.open.labels", CHOICE),
  };
}
