/**
 * L3 execution primitives: pathfinding, travel including vehicles, interaction, dialogue and
 * story choices, battle by rule table, menus, shops, save/load, grinding, game-over handling,
 * and progress read from game state (bestiary, treasure, achievements, blue magic). It
 * corresponds to docs/migration-plan.md §3 and task M5. This layer may depend on shared, data,
 * and io/index.ts (or io/types.ts) only; it must not import io/live or io/sim.
 *
 * The battle rule-table engine exports its types, parsing/checking (for the planner's submit
 * gate), Chinese text, and the pure functions that decide each character's action. The menu
 * skills export cursor steering, screen/dialog handling, item and magic use, job and equipment
 * changes, save/load, shops and game-over recovery.
 */

export * from "./battle/fight/index.ts";
export * from "./grind/index.ts";
export * from "./battle/record/index.ts";
export * from "./battle/rules/index.ts";
export * from "./progress/index.ts";
export * from "./recovery/index.ts";
export * from "./story/index.ts";
export * from "./interact/index.ts";
export * from "./travel/index.ts";
export * from "./move/index.ts";
export * from "./menu/cursor.ts";
export * from "./menu/equipment.ts";
export * from "./menu/gameover.ts";
export * from "./menu/job.ts";
export * from "./menu/load.ts";
export * from "./menu/menu.ts";
export * from "./menu/save.ts";
export * from "./menu/screens.ts";
export * from "./menu/shop.ts";
export * from "./menu/slots.ts";
