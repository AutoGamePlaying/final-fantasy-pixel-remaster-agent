/**
 * The one definition of every bridge/pilot reply the engine reads, keyed by the call that
 * produces it. io/sim returns these shapes and skills narrow with these functions; a missing
 * field becomes null or an empty array only when the two mean the same thing for that field,
 * while a wrong type is an error. Fields where "not sent / unreadable" differs from "read and
 * empty" (learned abilities, battle rows, shop rows, achievement master, monster lists) keep
 * null, and `listOrEmpty` is not used on them.
 * Corresponds to docs/migration-plan.md §3 (L2) and §4.
 */

export type { Cell } from "./common.ts";
export * from "./pos.ts";
export * from "./timer.ts";
export * from "./collision.ts";
export * from "./entities.ts";
export * from "./cells.ts";
export * from "./walkpath.ts";
export * from "./keys.ts";
export * from "./leave.ts";
export * from "./battle.ts";
export * from "./story.ts";
export * from "./route.ts";
export * from "./status.ts";
export * from "./sample.ts";
export * from "./items.ts";
export * from "./title.ts";
export * from "./battlemenu.ts";
export * from "./encounters.ts";
export * from "./bestiary.ts";
export * from "./achievements.ts";
export * from "./treasureflags.ts";
export * from "./scenarioflags.ts";
export * from "./vehicles.ts";
export * from "./bluemagic.ts";
export * from "./menu.ts";
export * from "./saveui.ts";
export * from "./shop.ts";
export * from "./textinput.ts";
export * from "./gameover.ts";
export * from "./config.ts";
export * from "./monsters.ts";
