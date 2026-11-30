/**
 * L5 planning: chapter-plan types, fact sheets for the model, guide index, validation, and the
 * submission gate that pre-runs a plan in the simulated game. It corresponds to
 * docs/migration-plan.md §3 and task M7. This layer may depend on shared, data, io/types.ts,
 * skills, and runner.
 */

export * from "./chapters.ts";
export * from "./guide/index.ts";
export * from "./facts/index.ts";
export * from "./gate/index.ts";
