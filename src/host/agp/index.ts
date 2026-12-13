/**
 * AGP external game-module host surface (`src/host/agp/`, `docs/migration-plan.md` §3 L6).
 * Re-exports the JSON-RPC 2.0 transport and the FFPR planning module adapter.
 */

export * from "./protocol.ts";
export * from "./stepper.ts";
export * from "./module.ts";
