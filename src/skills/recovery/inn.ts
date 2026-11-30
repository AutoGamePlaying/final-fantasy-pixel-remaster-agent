/**
 * Inn sleeping (docs/game-split.md §2.2 `planRestAt`, §3.3 `sleepAtInn/restAtInn`, §4
 * `skills/recovery/inn` and §5 task I). The caller resolves the innkeeper from data and passes
 * its map, cell and entity id; this module only walks up to it, answers the lodging question,
 * and verifies the result from the party read before and after. An unreadable party is a
 * different answer from "still hurt", and a failed read never becomes a successful sleep.
 *
 * Dated field experience kept from the old `skills/grind.ts`:
 * - 11-12: the inn question is selected by cursor, not by matching Chinese question text; the
 *   first option is the yes answer for FF5, but the caller may pass another index or text.
 * - The old code also refused to report success when nobody was revived: an inn revives the
 *   fallen and must refill every living member's HP and MP.
 */

import type { Cell, GameData } from "../../data/index.ts";
import { createGameClient, type GameIO, type PartyMember } from "../../io/index.ts";
import {
  interactAt,
  type InteractOptions,
  type InteractResult,
  type InteractionTarget,
} from "../interact/index.ts";
import type { MoveSession, NavigateOptions } from "../move/index.ts";
import { advanceStory, chooseOption, type StoryOutcome } from "../story/index.ts";

/** One member's vitals as read from `sample.party`; null fields stay unknown, never zero. */
export interface VitalRow {
  readonly name: string;
  readonly hp: number | null;
  readonly maxHp: number | null;
  readonly mp: number | null;
  readonly maxMp: number | null;
  readonly statuses: readonly string[];
}

export interface PartyVitals {
  readonly members: readonly VitalRow[];
}

/** The innkeeper the caller found in data; `cell` is the keeper's own cell. */
export interface InnTarget {
  readonly mapId: number;
  readonly cell: Cell;
  readonly entityId?: number | null;
  readonly name?: string | null;
  /**
   * Which option is the yes answer: a zero-based index or the exact label (default 0, the
   * first option). The plan may pass the game's own text; no question text is matched here.
   */
  readonly choice?: number | string;
}

export interface SleepAtInnOptions {
  /** Static data the interaction's walk planner reads. */
  readonly data: GameData;
  readonly session?: MoveSession;
  readonly move?: Omit<NavigateOptions, "data" | "session">;
  /** Display-only progress lines. */
  readonly say?: (line: string) => void;
  /** How long one interaction/story slice may take (passed through). */
  readonly waitMs?: number;
  /** Test/host seam for the interaction; defaults to `skills/interact.interactAt`. */
  readonly interact?: (
    io: GameIO,
    target: InteractionTarget,
    options: InteractOptions,
  ) => Promise<InteractResult>;
  /** Test/host seam for the choice press; defaults to `skills/story.chooseOption`. */
  readonly choose?: (io: GameIO, option: number | string) => Promise<unknown>;
  /** Test/host seam for the remaining story pages; defaults to `skills/story.advanceStory`. */
  readonly advance?: (io: GameIO) => Promise<StoryOutcome>;
}

export type SleepFailure =
  "not-found" | "interact" | "no-choice" | "choice" | "story" | "battle" | "shop" | "gameover";

export type SleepUnknownStage = "party-before" | "party-after";

interface SleepBase {
  readonly target: InnTarget;
  readonly before: PartyVitals | null;
  readonly after: PartyVitals | null;
  /** Chinese display text; control flow uses `kind` and the fields. */
  readonly detail: string;
}

export interface SleptResult extends SleepBase {
  readonly kind: "slept";
  readonly after: PartyVitals;
  /** How many fallen members the inn brought back. */
  readonly revived: number;
}

export interface SleepIncompleteResult extends SleepBase {
  readonly kind: "incomplete";
  readonly after: PartyVitals;
  readonly blockers: readonly string[];
}

export interface SleepFailedResult extends SleepBase {
  readonly kind: "failed";
  readonly reason: SleepFailure;
}

export interface SleepUnknownResult extends SleepBase {
  readonly kind: "unknown";
  readonly stage: SleepUnknownStage;
  readonly error: string;
}

export type SleepAtInnResult =
  SleptResult | SleepIncompleteResult | SleepFailedResult | SleepUnknownResult;

function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

/** Read the party as the inn needs it; a failed query throws for the caller to classify. */
export async function readPartyVitals(io: GameIO): Promise<PartyVitals> {
  const sample = await createGameClient(io).sample();
  return { members: sample.party.map(vitalOf) };
}

function vitalOf(member: PartyMember): VitalRow {
  return {
    name: member.name ?? "?",
    hp: member.hp,
    maxHp: member.maxHp,
    mp: member.mp,
    maxMp: member.maxMp,
    statuses: [...member.status],
  };
}

function fallenCount(party: PartyVitals): number {
  return party.members.filter((member) => (member.hp ?? 0) <= 0).length;
}

/** Every living member at full HP and MP; a member with no max is not counted as full. */
function isFullyRestored(party: PartyVitals): boolean {
  if (party.members.length === 0) return false;
  return party.members.every((member) => {
    if (member.hp === null || member.maxHp === null) return false;
    if (member.hp <= 0 || member.hp < member.maxHp) return false;
    if (member.maxMp !== null && member.maxMp > 0) {
      if (member.mp === null || member.mp < member.maxMp) return false;
    }
    return true;
  });
}

function unmetMembers(party: PartyVitals): string[] {
  return party.members
    .filter((member) => {
      if (member.hp === null || member.maxHp === null) return true;
      if (member.hp <= 0 || member.hp < member.maxHp) return true;
      return member.maxMp !== null && member.maxMp > 0
        ? member.mp === null || member.mp < member.maxMp
        : false;
    })
    .map((member) => `${member.name} ${member.hp ?? "?"}/${member.maxHp ?? "?"} HP`);
}

function targetOf(target: InnTarget): InteractionTarget {
  return {
    kind: "npc",
    mapId: target.mapId,
    cell: target.cell,
    ...(target.entityId === undefined ? {} : { entityId: target.entityId }),
    ...(target.name === undefined ? {} : { name: target.name }),
  };
}

/**
 * Stand beside the innkeeper, answer the lodging question and prove the inn worked. The caller
 * must already be on the inn's map; travelling here and back is `skills/grind`'s job.
 */
export async function sleepAtInn(
  io: GameIO,
  target: InnTarget,
  options: SleepAtInnOptions,
): Promise<SleepAtInnResult> {
  const say = options.say ?? (() => undefined);
  const interact = options.interact ?? interactAt;
  const choose = options.choose ?? chooseOption;
  const advance = options.advance ?? advanceStory;

  let before: PartyVitals;
  try {
    before = await readPartyVitals(io);
  } catch (error) {
    return {
      kind: "unknown",
      target,
      before: null,
      after: null,
      stage: "party-before",
      error: errorText(error),
      detail: `住宿前读不到队伍:${errorText(error)}`,
    };
  }

  const acted = await interact(io, targetOf(target), {
    data: options.data,
    ...(options.session === undefined ? {} : { session: options.session }),
    ...(options.move === undefined ? {} : { move: options.move }),
    say,
  });
  if (acted.kind === "failed") {
    return {
      kind: "failed",
      target,
      before,
      after: null,
      reason: "interact",
      detail: `和旅店店主说话失败:${acted.detail}`,
    };
  }
  if (acted.kind === "handoff") {
    if (acted.reason !== "choice") {
      const reason: SleepFailure =
        acted.reason === "battle"
          ? "battle"
          : acted.reason === "shop"
            ? "shop"
            : acted.reason === "gameover"
              ? "gameover"
              : "no-choice";
      return {
        kind: "failed",
        target,
        before,
        after: null,
        reason,
        detail: `旅店没有问要不要住宿(场面:${acted.reason})`,
      };
    }
    try {
      await choose(io, target.choice ?? 0);
    } catch (error) {
      return {
        kind: "failed",
        target,
        before,
        after: null,
        reason: "choice",
        detail: `没选成住宿:${errorText(error)}`,
      };
    }
    try {
      const outcome = await advance(io);
      if (outcome.stop !== "free") {
        return {
          kind: "failed",
          target,
          before,
          after: null,
          reason: "story",
          detail: `住宿对话没有结束(停在 ${outcome.stop})`,
        };
      }
    } catch (error) {
      return {
        kind: "failed",
        target,
        before,
        after: null,
        reason: "story",
        detail: `住宿对话翻页失败:${errorText(error)}`,
      };
    }
  } else if (acted.kind !== "done" && acted.kind !== "already-done") {
    return {
      kind: "failed",
      target,
      before,
      after: null,
      reason: "interact",
      detail: `旅店交互没有成功:${acted.detail}`,
    };
  }

  // The sleep screen is an animation before the healed party is readable. A wait that fails
  // must not be mistaken for a completed sleep; the party read below still decides.
  try {
    await createGameClient(io).wait(options.waitMs ?? 30_000, (options.waitMs ?? 30_000) + 10_000);
  } catch (error) {
    say(`  住宿后等待动画失败:${errorText(error)}`);
  }

  let after: PartyVitals;
  try {
    after = await readPartyVitals(io);
  } catch (error) {
    return {
      kind: "unknown",
      target,
      before,
      after: null,
      stage: "party-after",
      error: errorText(error),
      detail: `住宿后读不到队伍:${errorText(error)}`,
    };
  }

  const revived = Math.max(0, fallenCount(before) - fallenCount(after));
  if (!isFullyRestored(after)) {
    return {
      kind: "incomplete",
      target,
      before,
      after,
      blockers: unmetMembers(after),
      detail: `住了一晚但没有回满:${unmetMembers(after).join("、") || "队伍仍是空的"}`,
    };
  }
  const text = `在旅店住了一晚,HP/MP 回满` + (revived > 0 ? `,倒下 ${revived} 人复活` : "");
  say(`  ${text}`);
  return { kind: "slept", target, before, after, revived, detail: text };
}
