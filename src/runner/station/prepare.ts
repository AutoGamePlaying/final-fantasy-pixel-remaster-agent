/**
 * Departure preparation before a segment: finish a leftover dialog, close a leftover menu,
 * change jobs, put on the strongest equipment and buy supplies (docs/game-split.md §2.3
 * `planChangeJob`/
 * `optimizeEquipment`/`planLeaveMenu`, §3.5 `healLogged/prepareBoss`, §4 `runner/prepare`,
 * §5 task J and §7 item 5). A failed preparation is logged and never aborts the segment; the
 * station loop still runs and the chapter report keeps the warning.
 */

import { createGameClient } from "../../io/index.ts";
import {
  advanceStory,
  changeJob,
  leaveMenu,
  optimizeEquipment,
  readScene,
} from "../../skills/index.ts";
import type { RunnerContext } from "./types.ts";
import type { PrepareAction, PrepareOutcome } from "./types.ts";
import { evidence } from "./types.ts";
import type { PlanPrepPurchase, PlanPurchase, SegmentPlan } from "../plan/index.ts";
import { buyAtShop } from "./purchases.ts";
import { resolveShopReference } from "./resolve.ts";
import { withSegment } from "./context.ts";

/** 11-10: a restart can leave the main menu open; close it before any preparation reads state. */
async function closeResidualMenu(context: RunnerContext): Promise<PrepareAction | null> {
  let scene;
  try {
    scene = await readScene(context.io);
  } catch (error) {
    return {
      kind: "menu",
      ok: false,
      detail: `准备前读不到场面:${error instanceof Error ? error.message : String(error)}`,
      evidence: [],
    };
  }
  if (scene.kind === "free") return null;
  if (scene.kind === "dialog" || scene.kind === "naming") {
    try {
      const outcome = await advanceStory(context.io);
      if (outcome.stop === "free") {
        const detail = `准备前翻完残留对话（${outcome.pages} 页）`;
        return { kind: "menu", ok: true, detail, evidence: [evidence("dialog", detail)] };
      }
      return {
        kind: "menu",
        ok: false,
        detail: `准备前推进残留对话后停在 ${outcome.stop}，不能准备`,
        evidence: [],
      };
    } catch (error) {
      return {
        kind: "menu",
        ok: false,
        detail: `准备前翻残留对话失败:${error instanceof Error ? error.message : String(error)}`,
        evidence: [],
      };
    }
  }
  // 11-12 (G:3898): choices and battles still own the screen; preparation cannot choose or fight.
  if (scene.kind !== "menu" && scene.kind !== "shop") {
    return {
      kind: "menu",
      ok: false,
      detail: `当前场面是 ${scene.kind}，不能准备；等能自由行动再准备`,
      evidence: [],
    };
  }
  try {
    const text = await leaveMenu(context.io);
    return {
      kind: "menu",
      ok: true,
      detail: `关掉残留${scene.kind === "shop" ? "商店" : "菜单"}:${text}`,
      evidence: [evidence("menu", text)],
    };
  } catch (error) {
    return {
      kind: "menu",
      ok: false,
      detail: `关残留菜单失败:${error instanceof Error ? error.message : String(error)}`,
      evidence: [],
    };
  }
}

async function prepareJobs(context: RunnerContext, segment: SegmentPlan): Promise<PrepareAction[]> {
  const actions: PrepareAction[] = [];
  if (segment.prep.jobs.length === 0) return actions;
  let party: readonly { readonly name: string | null; readonly jobName: string | null }[];
  try {
    party = (await createGameClient(context.io).sample()).party;
  } catch (error) {
    return [
      {
        kind: "job",
        ok: false,
        detail: `换职业前读不到队伍:${error instanceof Error ? error.message : String(error)}`,
        evidence: [],
      },
    ];
  }
  for (const change of segment.prep.jobs) {
    const member = party.find((row) => row.name === change.member);
    if (member === undefined) {
      actions.push({
        kind: "job",
        ok: false,
        detail: `队伍里没有「${change.member}」，没有换职业`,
        evidence: [],
      });
      continue;
    }
    if (member.jobName === change.job) {
      actions.push({
        kind: "job",
        ok: true,
        detail: `${change.member} 已经是「${change.job}」`,
        evidence: [evidence("job", `${change.member} 职业已经是 ${change.job}`)],
      });
      continue;
    }
    try {
      const text = await changeJob(context.io, change.member, change.job);
      actions.push({
        kind: "job",
        ok: true,
        detail: text,
        evidence: [evidence("job", text)],
      });
    } catch (error) {
      actions.push({
        kind: "job",
        ok: false,
        detail: `换职业失败:${error instanceof Error ? error.message : String(error)}`,
        evidence: [],
      });
    }
  }
  return actions;
}

async function prepareEquipment(
  context: RunnerContext,
  segment: SegmentPlan,
): Promise<PrepareAction | null> {
  if (segment.prep.equip === "keep") {
    return {
      kind: "equipment",
      ok: true,
      detail: "计划要求保留当前装备",
      evidence: [],
    };
  }
  try {
    const text = await optimizeEquipment(context.io);
    return {
      kind: "equipment",
      ok: true,
      detail: text,
      evidence: [evidence("equipment", text)],
    };
  } catch (error) {
    return {
      kind: "equipment",
      ok: false,
      detail: `最强装备失败:${error instanceof Error ? error.message : String(error)}`,
      evidence: [],
    };
  }
}

interface PurchaseGroup {
  readonly shop: PlanPrepPurchase["shop"];
  readonly clerk?: PlanPrepPurchase["clerk"];
  readonly purchases: PlanPurchase[];
}

function purchaseGroups(purchases: readonly PlanPrepPurchase[]): readonly PurchaseGroup[] {
  const groups = new Map<string, { group: PurchaseGroup; rows: PlanPurchase[] }>();
  for (const purchase of purchases) {
    const clerkKey =
      purchase.clerk === undefined
        ? ""
        : `${purchase.clerk.mapId}/${purchase.clerk.file}#${purchase.clerk.entityId}`;
    const key = `${purchase.shop.shopId}|${clerkKey}`;
    const entry = groups.get(key) ?? {
      group: {
        shop: purchase.shop,
        ...(purchase.clerk === undefined ? {} : { clerk: purchase.clerk }),
        purchases: [],
      },
      rows: [],
    };
    entry.rows.push({ item: purchase.item, count: purchase.count });
    groups.set(key, entry);
  }
  return [...groups.values()].map((entry) => ({ ...entry.group, purchases: entry.rows }));
}

/**
 * Buy each planned line at the shop the plan names, walking to the optional clerk when one is
 * given. The old “only buy when exactly one data shop sells everything” inference is gone; a
 * missing or unreachable shop/clerk is a logged preparation warning, never a guessed town.
 */
async function prepareBuy(
  context: RunnerContext,
  segment: SegmentPlan,
): Promise<readonly PrepareAction[]> {
  if (segment.prep.buy.length === 0) return [];
  const stationContext = withSegment(context, segment);
  const actions: PrepareAction[] = [];
  for (const group of purchaseGroups(segment.prep.buy)) {
    const resolved = resolveShopReference(context.data, group.shop, group.clerk);
    if (resolved.kind === "failed") {
      actions.push({
        kind: "buy",
        ok: false,
        detail: `商店 ${group.shop.shopId} 解析不了，没有采购:${resolved.detail}`,
        evidence: [],
      });
      continue;
    }
    if (resolved.target.kind !== "shop") {
      actions.push({
        kind: "buy",
        ok: false,
        detail: "商店引用没有解析成商店，没有采购",
        evidence: [],
      });
      continue;
    }
    const result = await buyAtShop(stationContext, resolved.target, group.purchases);
    actions.push({
      kind: "buy",
      ok: result.ok,
      detail: result.detail,
      evidence: result.evidence,
    });
  }
  return actions;
}

/**
 * Do the segment's preparation. Rows are deliberately not faked: the old `planSetRow` only
 * ever refused, and no `skills/menu` primitive implements formation yet (game-split §2.3).
 */
export async function prepareSegment(
  context: RunnerContext,
  segment: SegmentPlan,
): Promise<PrepareOutcome> {
  const actions: PrepareAction[] = [];
  const warnings: string[] = [];
  const menu = await closeResidualMenu(context);
  if (menu !== null) {
    actions.push(menu);
    if (!menu.ok) {
      warnings.push(menu.detail);
      context.log.record({ type: "warn", note: menu.detail });
      return { kind: "skipped", actions, warnings };
    }
  }
  for (const action of await prepareJobs(context, segment)) {
    actions.push(action);
    if (!action.ok) warnings.push(action.detail);
  }
  const equipment = await prepareEquipment(context, segment);
  if (equipment !== null) {
    actions.push(equipment);
    if (!equipment.ok) warnings.push(equipment.detail);
  }
  for (const action of await prepareBuy(context, segment)) {
    actions.push(action);
    if (!action.ok) warnings.push(action.detail);
  }
  if (segment.prep.rows.length > 0) {
    const rowAction: PrepareAction = {
      kind: "rows",
      ok: false,
      detail:
        "计划写了队形，但 prep.rows 只表示前后排（front/back）；换队长/队伍顺序没有" +
        "真机验证过的菜单原语，没有假装设置成功",
      evidence: [],
    };
    actions.push(rowAction);
    warnings.push(rowAction.detail);
  }
  for (const warning of warnings) {
    context.log.record({ type: "warn", note: warning });
  }
  return {
    kind: warnings.length === 0 ? "done" : actions.length === 0 ? "skipped" : "partial",
    actions,
    warnings,
  };
}
