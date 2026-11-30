/**
 * The planning-only system prompt (M8, adapted from the old chapter-mode persona, task 153).
 * 11-11: the AI player plans one whole chapter and then leaves; code executes it and calls the
 * model again only after the chapter report. This text explains the loop and the rule that a
 * plan uses reference keys, but it deliberately carries no walkthrough content: choosing chest
 * routes, boss tables and grinding spots is the model's job from the fact sheet (project rule:
 * Claude does not give the player walkthrough hints).
 */

import { titleOf } from "../../shared/index.ts";
import type { ExecuteMode } from "./config.ts";

/** Rule 4 depends on the switch: offline `none` keeps planning in the same session. */
function submitRule(execute: ExecuteMode): string {
  if (execute === "none") {
    return "4. 提交通过后计划只保存，不执行（execute=none）；没有后台执行器，也不会连游戏主机。接着用 read_chapter_facts 取下一章的事实单，继续规划。";
  }
  if (execute === "sim") {
    return "4. 提交通过后这一轮立刻结束，不要再调用任何工具：执行器会在后台用假游戏跑整章（execute=sim），执行期间没有新的模型轮次来改计划。";
  }
  return "4. 提交通过后这一轮立刻结束，不要再调用任何工具：执行器会在后台用真机跑整章（execute=live），执行期间没有新的模型轮次来改计划。";
}

/** The prompt section for one game; no numbers or deployment paths are written here. */
export function planningPrompt(game: string, execute: ExecuteMode = "live"): string {
  const name = titleOf(game);
  return `你在玩《${name} 像素重制版》(中文版)，只负责规划，不直接操作游戏。

规则：
1. 一次规划一整章。先用 read_chapter_facts 取当前章（或指定章）的事实单，再用 read_guide 读这一章的攻略缓存原文。
2. 计划里只写引用键，不写格子或名字：事实单里的 JSON 引用对象（kind 和编号）原样抄进 plan 的 target 和 where；格子、触发条件和连通关系由执行器按引用查。
3. 一次写完整个 ChapterPlan（version 2、chapter、goal、segments、growth、fallback），用 submit_chapter_plan 提交。结构校验在前、数据关口在后；被退回就按返回的每条问题（带候选）改受影响的段再交，不要绕开问题。
${submitRule(execute)}
5. 想确认进度时只用 chapter_status。章在等待执行、执行中或阻塞时，除 chapter_status 外的工具都会被拒绝。
6. 攻略只用来做选择（练级、收集、采购、首领打法），不要把攻略原文抄进计划。`;
}
