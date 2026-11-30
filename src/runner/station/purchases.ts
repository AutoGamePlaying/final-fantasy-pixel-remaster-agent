/**
 * Opening one data-resolved shop and buying the plan's list (docs/game-split.md §2.3
 * `planOpenShop`/`planBuy`, §3.5 `buyAtStation`, §4 `runner/station` and §7 item 5). The shop
 * skill already verifies each purchase against the gil; this module only walks to the clerk,
 * keeps one purchase account for prep and buy stations, and closes the shop.
 * 10-27 (E:548): stand beside the clerk, never on the clerk's cell.
 */

import type { GameIO } from "../../io/index.ts";
import { createGameClient } from "../../io/index.ts";
import { buy, interactAt, leaveMenu, type InteractResult } from "../../skills/index.ts";
import type { PlanPurchase } from "../plan/index.ts";
import type { ResolvedShop } from "./resolve.ts";
import { reachMap } from "./reach.ts";
import { battleHooksFor, battleStep } from "./battle.ts";
import type { StationContext, StationEvidence } from "./types.ts";
import { evidence } from "./types.ts";

export interface PurchaseOutcome {
  readonly ok: boolean;
  readonly detail: string;
  readonly bought: readonly { readonly item: string; readonly count: number }[];
  readonly evidence: readonly StationEvidence[];
}

function bagCounts(
  rows: readonly { readonly name: string | null; readonly count: number | null }[],
): Map<string, number> {
  const out = new Map<string, number>();
  for (const row of rows) {
    if (row.name === null || row.count === null) continue;
    out.set(row.name, (out.get(row.name) ?? 0) + row.count);
  }
  return out;
}

async function readBag(io: GameIO): Promise<Map<string, number> | null> {
  try {
    const bag = await createGameClient(io).items();
    return bagCounts([...bag.normal, ...bag.important]);
  } catch {
    return null;
  }
}

function interactFailure(result: InteractResult): string {
  return result.kind === "failed" || result.kind === "uncertain" ? result.detail : "";
}

/** Open a shop; a visible shop already on screen is accepted without pressing anything. */
export async function openShop(
  context: StationContext,
  shop: ResolvedShop,
): Promise<
  { readonly ok: true; readonly detail: string } | { readonly ok: false; readonly detail: string }
> {
  // The clerk's own cell is solid (behind the counter). Ask travel for the map, not that cell:
  // reachMap's exact-goal check rejected the whole map ("map 40 has no route to 43") and the
  // clerk could never be reached. interactAt then stands beside the counter and faces it.
  const reached = await reachMap(context, shop.mapId, null);
  if (reached.kind === "handoff") {
    return reached.handoff.reason === "shop"
      ? { ok: true, detail: "路上打开的就是商店" }
      : { ok: false, detail: `路上打开了 ${reached.handoff.reason}，不是商店：${reached.detail}` };
  }
  if (reached.kind === "failed") return { ok: false, detail: reached.detail };
  const result = await interactAt(context.io, shop.interaction, {
    data: context.data,
    session: context.session,
    move: { battle: battleHooksFor(context.segment) },
    fight: battleStep(context, { kind: "normal" }),
    ...(context.say === undefined ? {} : { say: context.say }),
  });
  if (result.kind === "handoff" && result.reason === "shop") {
    return { ok: true, detail: "商店已打开" };
  }
  if (result.kind === "handoff") {
    return { ok: false, detail: `店员打开了 ${result.reason} 场面,不是商店` };
  }
  return { ok: false, detail: interactFailure(result) || `没能打开商店:${result.detail}` };
}

/**
 * Buy every planned line in an open shop. A failed line does not hide the successful ones; the
 * caller gets both the account and the first error, so prep can log it and a buy station can
 * fail without inventing a second attempt loop.
 */
export async function buyAtShop(
  context: StationContext,
  shop: ResolvedShop,
  purchases: readonly PlanPurchase[],
): Promise<PurchaseOutcome> {
  const opened = await openShop(context, shop);
  if (!opened.ok) {
    return { ok: false, detail: opened.detail, bought: [], evidence: [] };
  }
  const before = await readBag(context.io);
  const bought: { item: string; count: number }[] = [];
  const rows: StationEvidence[] = [];
  let error: string | null = null;
  try {
    for (const purchase of purchases) {
      try {
        const text = await buy(context.io, purchase.item, purchase.count);
        bought.push({ item: purchase.item, count: purchase.count });
        rows.push(evidence("buy", text));
        context.log.record({
          type: "buy",
          item: purchase.item,
          count: purchase.count,
          note: text,
        });
      } catch (cause) {
        error ??= `买「${purchase.item}」失败:${cause instanceof Error ? cause.message : String(cause)}`;
        break;
      }
    }
  } finally {
    try {
      await leaveMenu(context.io);
    } catch {
      // The shop skill closed what it could; a failed leave is reported by the next scene read.
    }
  }
  const after = await readBag(context.io);
  if (before !== null && after !== null) {
    for (const row of bought) {
      const gained = (after.get(row.item) ?? 0) - (before.get(row.item) ?? 0);
      if (gained > 0) rows.push(evidence("item", `背包里的「${row.item}」多了 ${gained}`));
    }
  }
  return {
    ok: error === null,
    detail:
      error ??
      (bought.length === 0
        ? "没有要买的"
        : `买了 ${bought.map((row) => `${row.item}×${row.count}`).join("、")}`),
    bought,
    evidence: rows,
  };
}
