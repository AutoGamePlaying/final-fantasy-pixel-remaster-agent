/**
 * Who owns the current chapter (M8, ported from the old task 160 rule). After a plan passes the
 * submit gate the model really leaves: a runner progress file that says running/blocked, or a
 * saved plan with no matching run yet ("等待执行"), refuses every tool except chapter_status.
 *
 * The owner is kept in memory because `ctx.tools.guard` is synchronous (dsh-tools), while the
 * progress file is async. The plugin refreshes it at the first step of each turn and after
 * every chapter_status; a restart therefore adopts the on-disk state before a tool can run.
 *
 * 11-11: the plan's presence without a matching progress record is the durable "等待执行" state.
 * It deliberately has no extra state file; the executor's first progress write will supersede it,
 * and a stale waiting file could otherwise outlive the run it described.
 */

import type { ToolGuard } from "@deepseek-ai/dsh-tools";
import type { ChapterPlan, ChapterProgress } from "../../runner/index.ts";

/** The two execution states that keep the model out; waiting is added by this plugin. */
export type ChapterOwnerPhase = "waiting" | "running" | "blocked";

export interface ChapterOwner {
  readonly chapter: number;
  readonly phase: ChapterOwnerPhase;
}

/** The one Chinese answer for a model tool call while the executor owns the chapter. */
export function chapterBusyText(owner: ChapterOwner): string {
  const state =
    owner.phase === "waiting"
      ? `第 ${owner.chapter} 章的计划已经提交，正在等执行器接手`
      : owner.phase === "running"
        ? `第 ${owner.chapter} 章正由执行器在后台跑`
        : `第 ${owner.chapter} 章正在等待开发修复`;
  return `${state}，这一轮到此结束，不要再调用工具；整章跑完会再叫你`;
}

/**
 * Transport-agnostic chapter ownership check shared by the dsh plugin and the AGP module.
 * Everything is refused except the read-only `chapter_status`, matching the old task 160 guard;
 * the returned string is the one Chinese sentence the model sees, so a stale round cannot
 * resubmit or start another goal.
 */
export function checkChapterToolGuard(
  toolName: string,
  owner: ChapterOwner | null,
): string | undefined {
  if (toolName === "chapter_status") return undefined;
  return owner === null ? undefined : chapterBusyText(owner);
}

/**
 * The model's tool guard while the executor owns the chapter. Wraps `checkChapterToolGuard` in
 * dsh-tools' `ToolGuard` signature.
 */
export function chapterToolGuard(owner: () => ChapterOwner | null): ToolGuard {
  return (execution) => checkChapterToolGuard(execution.name, owner());
}

/**
 * Decide the owner from the two durable facts. A running/blocked run always owns its chapter;
 * a saved plan owns it as "waiting" until that chapter has a progress record of its own. A
 * finished run releases the model, and a saved plan for the next chapter waits again.
 */
export function ownerOf(
  plan: ChapterPlan | null,
  progress: ChapterProgress | null,
): ChapterOwner | null {
  if (progress !== null && (progress.status === "running" || progress.status === "blocked")) {
    return { chapter: progress.chapter, phase: progress.status };
  }
  if (plan === null) return null;
  if (progress === null || plan.chapter > progress.chapter) {
    return { chapter: plan.chapter, phase: "waiting" };
  }
  return null;
}

/**
 * Small mutable holder shared by the tools and the per-agent guards. `adopt` is called from an
 * async refresh; `current` is what the synchronous guard reads.
 */
export class ChapterGate {
  private owner: ChapterOwner | null = null;

  current(): ChapterOwner | null {
    return this.owner;
  }

  adopt(plan: ChapterPlan | null, progress: ChapterProgress | null): ChapterOwner | null {
    const next = ownerOf(plan, progress);
    // A background launch sets "running" before the executor writes its first progress row.
    // Reading the files in that short window must not downgrade the in-memory owner back to
    // "waiting"; a fresh process has no owner and still adopts the durable waiting state.
    if (
      next?.phase === "waiting" &&
      this.owner?.phase === "running" &&
      this.owner.chapter === next.chapter
    ) {
      return this.owner;
    }
    this.owner = next;
    return next;
  }

  /** A passed submission is immediately "等待执行" for this chapter. */
  submitted(plan: ChapterPlan): void {
    this.owner = { chapter: plan.chapter, phase: "waiting" };
  }

  /**
   * The handoff has launched the background run, so the model must see "执行器在跑" before the
   * first progress write lands. Progress or completion later replaces this in-memory owner.
   */
  executing(chapter: number): void {
    this.owner = { chapter, phase: "running" };
  }

  /** Tests and an operator reset; mirrors the old `--abandon` hand-back of planning rights. */
  clear(): void {
    this.owner = null;
  }
}
