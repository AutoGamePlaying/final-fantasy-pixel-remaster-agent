/**
 * `accept_action_direction`, the Tiled map-object bitmask that says from which side(s) of an
 * object the player may press the action key. The decompiled `IInteractiveEntity` exposes it as
 * an `int` and its `IsAcceptActionDirection(Vector2 normalDir)` takes only a normalized
 * object-to-player vector, not the player's facing, so the bits describe the player's side of
 * the object. `MapUtility.GetBinaryNumberByDirection` names the same values "binary number".
 *
 * 11-24 (task 90, live map 30030 (20,11)): value 1 accepts only the player standing above; the
 * player below or to the left got no reaction. The bit order follows the game's direction enum
 * (0=Up, 1=Right, 2=Down, 3=Left): 1=Up, 2=Right, 4=Down, 8=Left, 15=all four sides.
 */

import { propertyValue } from "./tiled.ts";

export type ActionSide = "Up" | "Right" | "Down" | "Left";

/** Bit for the side of the object the player stands on. */
export const ACTION_SIDE_BITS: Readonly<Record<ActionSide, number>> = {
  Up: 1,
  Right: 2,
  Down: 4,
  Left: 8,
};

/** Every side accepts an action; this is the game's default. */
export const ALL_ACTION_SIDES = 15;

/**
 * The object's accepted side becomes the direction the player faces. A player standing above the
 * object faces Down, so the accepted side Up maps to facing Down.
 */
export function actionSideOfFacing(facing: ActionSide): ActionSide {
  switch (facing) {
    case "Up":
      return "Down";
    case "Right":
      return "Left";
    case "Down":
      return "Up";
    case "Left":
      return "Right";
  }
}

/**
 * Read the raw Tiled property. Undefined means the property was absent (the step-event objects
 * have none); null means it was present but is not a known 1..15 bitmask. Both 0 and values above
 * 15 stay unknown instead of being guessed.
 */
export function readActionDirection(object: unknown): number | null | undefined {
  const value = propertyValue(object, "accept_action_direction");
  if (value === undefined) return undefined;
  let parsed: number;
  if (typeof value === "number") parsed = value;
  else if (typeof value === "string" && value.trim() !== "") parsed = Number(value);
  else return null;
  return Number.isInteger(parsed) && parsed >= 1 && parsed <= ALL_ACTION_SIDES ? parsed : null;
}

/** Spread over an exported object only when the source object set the property. */
export function actionDirectionFields(object: unknown): {
  readonly acceptActionDirection?: number | null;
} {
  const direction = readActionDirection(object);
  return direction === undefined ? {} : { acceptActionDirection: direction };
}

/**
 * Whether this side may be used. Undefined (no property) and null (unrecognized) cannot restrict
 * the caller; a known mask must contain the bit.
 */
export function actionDirectionAllows(
  direction: number | null | undefined,
  side: ActionSide,
): boolean {
  if (direction === undefined || direction === null) return true;
  return (direction & ACTION_SIDE_BITS[side]) !== 0;
}

const SIDE_TEXT: Readonly<Record<ActionSide, string>> = {
  Up: "上",
  Right: "右",
  Down: "下",
  Left: "左",
};

export function actionSideText(side: ActionSide): string {
  return SIDE_TEXT[side];
}

/** Human-readable side list for failure messages, e.g. `上、右、下`. */
export function actionSidesText(direction: number): string {
  return (["Up", "Right", "Down", "Left"] as const)
    .filter((side) => (direction & ACTION_SIDE_BITS[side]) !== 0)
    .map((side) => SIDE_TEXT[side])
    .join("、");
}
