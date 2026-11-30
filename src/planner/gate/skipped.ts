/**
 * Skipped-target warnings for the submit gate. A skip is a deliberate choice, but a boss, a
 * boss-only bestiary/blue-magic entry, or a treasure that is the item's only source cannot be
 * obtained later. Data that cannot answer (no move rows, no treasure table) is `无法确认`.
 */

import { monsterById, type GameData } from "../../data/index.ts";
import type { ChapterSkipped } from "../../runner/index.ts";
import type { GateContext, GateLocation } from "./context.ts";
import { pushProblem } from "./context.ts";
import { cellText, type ResolvedReference } from "./reference.ts";

function itemSources(data: GameData, contentId: number): number {
  const treasures = data.treasures.filter((row) => row.contentId === contentId).length;
  const products = data.shops.filter((shop) =>
    shop.products.some((product) => product.itemId === contentId),
  ).length;
  return treasures + products;
}

function chestOrHiddenWarning(
  context: GateContext,
  location: GateLocation,
  resolved: ResolvedReference,
  label: string,
): void {
  const contentId = resolved.chest?.contentId ?? resolved.hiddenItem?.contentId;
  if (contentId === undefined) {
    pushProblem(context, "警告", location, `无法确认：${label}没有道具内容编号。`);
    return;
  }
  const sources = itemSources(context.data, contentId);
  if (sources === 0) {
    pushProblem(
      context,
      "警告",
      location,
      `无法确认：道具 ${contentId} 在宝箱/隐藏道具/商店表里都没有来源，判断不了是否还能再拿。`,
    );
    return;
  }
  if (sources === 1) {
    const cell = resolved.cell === null ? "未知格" : cellText(resolved.cell);
    pushProblem(
      context,
      "警告",
      location,
      `跳过的是道具 ${contentId} 的唯一来源（${label} ${cell}），以后不可再获得。`,
    );
  }
}

/** Warn when a skipped row is one-time; do not reject, because skipping is allowed. */
export function checkSkippedRetention(
  context: GateContext,
  location: GateLocation,
  skipped: ChapterSkipped,
  resolved: ResolvedReference | null,
): void {
  switch (skipped.kind) {
    case "boss":
      pushProblem(
        context,
        "警告",
        location,
        `跳过首领「${skipped.target.name ?? skipped.target.groupId}」；首领战通常只打一次，打不到就不可再获得。`,
      );
      return;
    case "shop":
      return;
    case "bestiary": {
      const monster = monsterById(context.data, skipped.monsterId);
      if (monster.value === undefined) {
        pushProblem(
          context,
          "警告",
          location,
          `无法确认：怪物 ${skipped.monsterId} 不在怪物表里，判断不了图鉴是否还能补。`,
        );
        return;
      }
      if (monster.value.boss === true) {
        pushProblem(
          context,
          "警告",
          location,
          `跳过图鉴 ${skipped.monsterId}「${monster.value.name ?? ""}」；它是首领，错过就不可再获得。`,
        );
      }
      return;
    }
    case "blueMagic": {
      const spell = context.data.magic.find((row) => row.id === skipped.contentId);
      if (spell === undefined) {
        pushProblem(
          context,
          "警告",
          location,
          `无法确认：魔法 ${skipped.contentId} 不在魔法表里。`,
        );
        return;
      }
      const teachers = context.data.monsters.filter((monster) =>
        (monster.moves ?? []).some(
          (move) => move.blueMagic === true && move.abilityId === skipped.contentId,
        ),
      );
      if (teachers.length === 0) {
        pushProblem(
          context,
          "警告",
          location,
          `无法确认：没有怪物招式标出青魔法 ${skipped.contentId}，判断不了是否还能学。`,
        );
        return;
      }
      if (teachers.every((monster) => monster.boss === true)) {
        pushProblem(
          context,
          "警告",
          location,
          `跳过青魔法 ${skipped.contentId}「${spell.name ?? ""}」；只有首领（${teachers
            .map((monster) => monster.name ?? String(monster.id))
            .join("、")}）教它，错过就不可再获得。`,
        );
      }
      return;
    }
    case "chest":
    case "hidden":
      if (resolved === null) {
        pushProblem(context, "警告", location, "无法确认：跳过项没有解析出宝箱或隐藏道具。");
        return;
      }
      chestOrHiddenWarning(
        context,
        location,
        resolved,
        skipped.kind === "chest" ? "宝箱" : "隐藏道具",
      );
      return;
  }
}
