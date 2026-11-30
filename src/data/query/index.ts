/**
 * Public L1 game-data query API for docs/migration-plan.md §2 principles 2 and 4 and §4
 * "游戏数据查询". It only answers questions about the game's own static data; walkthrough text,
 * save progress, atlas records and live observations stay outside this layer.
 */

export * from "./event-battles.ts";
export * from "./load.ts";
export * from "./query.ts";
export * from "./script-map-edges.ts";
export * from "./types.ts";
