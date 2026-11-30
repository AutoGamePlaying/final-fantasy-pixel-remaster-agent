/**
 * Chinese text shared by the menu skills. `show` formats a value a failure message embeds
 * message embeds, so a missing field reads `None` rather than `undefined`. The activity-log
 * formatting (`keyRuns`) is kept from the old cursor diagnostic, which named a repeated key
 * as `Down×3`.
 */

export function show(value: unknown): string {
  if (value === null || value === undefined) return "None";
  if (typeof value === "string") return value;
  if (typeof value === "boolean") return value ? "True" : "False";
  if (typeof value === "number" || typeof value === "bigint") return String(value);
  if (Array.isArray(value)) return `[${value.map(show).join(", ")}]`;
  if (typeof value === "object") {
    const pairs = Object.entries(value).map(([key, item]) => `'${key}': ${show(item)}`);
    return `{${pairs.join(", ")}}`;
  }
  return JSON.stringify(value);
}

/** A key sequence as `Tab→Down→Enter×2` for a failure report. */
export function keyRuns(keys: readonly string[]): string {
  const runs: string[] = [];
  let key = "";
  let count = 0;
  for (const next of keys) {
    if (next === key) {
      count += 1;
      continue;
    }
    if (key !== "") runs.push(count === 1 ? key : `${key}×${count}`);
    key = next;
    count = 1;
  }
  if (key !== "") runs.push(count === 1 ? key : `${key}×${count}`);
  return runs.join("→");
}
