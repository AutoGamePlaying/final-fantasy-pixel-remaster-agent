/**
 * `query("scenarioflags")`: FF5's four scenario-flag banks and the `Calc` variable tables
 * (bridge 0.14.11). `flags` is the complete 0/1 table keyed `ScenarioFlagN[index]`, so a missing
 * key means that slot could not be read rather than "unset". `banks` is the same read as the set
 * indices per bank (either form is enough; the runner compares `flags`). An old bridge that does
 * not know the op returns no member, and the caller gets `{ready:false}`.
 */

import { booleanOrFalse, listOrEmpty, numberOrNull, recordOrNull, replyMember } from "./common.ts";

export interface ScenarioFlags {
  /** False when the bridge did not answer (old plugin) or DataStorage is not ready. */
  readonly ready: boolean;
  /** `ScenarioFlagN[index]` → 0/1. A missing key means that slot was unreadable. */
  readonly flags: Readonly<Record<string, number>>;
  /** Bank name (`ScenarioFlag1`…) → indices whose bit is set; [] when the bank is empty. */
  readonly banks: Readonly<Record<string, readonly number[]>>;
  /** `ScenarioVariable[index]` and the three local tables → integer value. */
  readonly variables: Readonly<Record<string, number>>;
  /** Number of flag entries the bridge reported. */
  readonly total: number;
  /** Number of variable slots the bridge reported. */
  readonly variableTotal: number;
}

const ACTION = "查剧情旗标";

export function parseScenarioFlags(reply: unknown): ScenarioFlags {
  const body = recordOrNull(replyMember(reply, "scenarioflags", ACTION), "scenarioflags", ACTION);
  if (body === null) {
    return { ready: false, flags: {}, banks: {}, variables: {}, total: 0, variableTotal: 0 };
  }
  const flags = numberMap(body.flags, "scenarioflags.flags");
  const variables = numberMap(body.variables, "scenarioflags.variables");
  return {
    ready: booleanOrFalse(body.ready, "scenarioflags.ready", ACTION),
    flags,
    banks: indexMap(body.banks, "scenarioflags.banks"),
    variables,
    total: numberOrNull(body.total, "scenarioflags.total", ACTION) ?? Object.keys(flags).length,
    variableTotal:
      numberOrNull(body.variableTotal, "scenarioflags.variableTotal", ACTION) ??
      Object.keys(variables).length,
  };
}

/** A flag/variable table: missing is empty, boolean becomes 0/1, anything else is an error. */
function numberMap(value: unknown, path: string): Readonly<Record<string, number>> {
  const raw = recordOrNull(value, path, ACTION);
  const map: Record<string, number> = {};
  if (raw === null) return map;
  for (const [key, item] of Object.entries(raw)) {
    if (typeof item === "boolean") map[key] = item ? 1 : 0;
    else if (typeof item === "number" && Number.isFinite(item)) map[key] = item;
    else throw new Error(`${ACTION}失败:${path}[${key}] 不是数字或布尔值`);
  }
  return map;
}

/** `{ScenarioFlag1: [0, 3]}`: arrays of integer indices, checked one by one. */
function indexMap(value: unknown, path: string): Readonly<Record<string, readonly number[]>> {
  const raw = recordOrNull(value, path, ACTION);
  const map: Record<string, readonly number[]> = {};
  if (raw === null) return map;
  for (const [key, item] of Object.entries(raw)) {
    map[key] = listOrEmpty(item, `${path}[${key}]`, ACTION).map((index, position) => {
      if (typeof index !== "number" || !Number.isInteger(index)) {
        throw new Error(`${ACTION}失败:${path}[${key}][${position}] 不是整数`);
      }
      return index;
    });
  }
  return map;
}
