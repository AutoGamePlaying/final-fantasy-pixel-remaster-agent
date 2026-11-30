/**
 * Shared Tiled object geometry and recursive layer traversal for M2a. A gid object's y is its
 * bottom edge; a rectangle without gid uses its top-left. 11-11: applying the top-left rule to
 * gid objects made every recorded chest one row too low.
 */

import { isRecord, num, records, text } from "../../shared/index.ts";
import type { CellRect, CellTuple, MapBounds } from "./internal-types.ts";

const TILE_SIZE = 16;

export function propertyValue(object: unknown, name: string): unknown {
  if (!isRecord(object)) return undefined;
  for (const property of records(object.properties)) {
    if (text(property.name) === name) return property.value;
  }
  return undefined;
}

export function objectNumber(object: unknown, key: string): number | null {
  if (!isRecord(object)) return null;
  return num(object[key]) ?? null;
}

export function objectName(object: unknown): string {
  return isRecord(object) ? (text(object.name) ?? "") : "";
}

export function objectType(object: unknown): number | null {
  const value = propertyValue(object, "object_type");
  return typeof value === "number" && Number.isInteger(value)
    ? value
    : typeof value === "string" && value.trim() !== "" && Number.isInteger(Number(value))
      ? Number(value)
      : null;
}

export function objectCell(object: unknown): CellTuple | null {
  const x = objectNumber(object, "x");
  const y = objectNumber(object, "y");
  if (x === null || y === null) return null;
  const gid = objectNumber(object, "gid");
  return [Math.floor(x / TILE_SIZE), Math.floor(y / TILE_SIZE) - (gid === null ? 0 : 1)];
}

/** Inclusive cell span; a gid object occupies one cell at its bottom-left. */
export function objectRect(object: unknown): CellRect | null {
  const x = objectNumber(object, "x");
  const y = objectNumber(object, "y");
  if (x === null || y === null) return null;
  const width = objectNumber(object, "width") ?? 0;
  const height = objectNumber(object, "height") ?? 0;
  const gid = objectNumber(object, "gid");
  const x1 = Math.floor(x / TILE_SIZE);
  const y1 = Math.floor(y / TILE_SIZE) - (gid === null ? 0 : 1);
  const x2 = width > 0 ? Math.floor((x + width - 1) / TILE_SIZE) : x1;
  const y2 = gid !== null ? y1 : height > 0 ? Math.floor((y + height - 1) / TILE_SIZE) : y1;
  return { x1, y1, x2, y2 };
}

export function tileLayers(value: unknown): Record<string, unknown>[] {
  const found: Record<string, unknown>[] = [];
  const walk = (node: unknown): void => {
    if (!isRecord(node)) return;
    for (const layer of records(node.layers)) {
      found.push(layer);
      walk(layer);
    }
  };
  walk(value);
  return found;
}

export function tileLayerSize(layer: Record<string, unknown>): [number, number] | null {
  const widthValue = layer.width;
  const heightValue = layer.height;
  const width = typeof widthValue === "number" && Number.isInteger(widthValue) ? widthValue : null;
  const height =
    typeof heightValue === "number" && Number.isInteger(heightValue) ? heightValue : null;
  if (width === null || height === null || width <= 0 || height <= 0) return null;
  return [width, height];
}

/** The first tile layer's size; a map with no tile layer has no bounds to check. */
export function mapSizeOf(value: unknown): MapBounds | null {
  for (const layer of tileLayers(value)) {
    const size = tileLayerSize(layer);
    if (size !== null) return { width: size[0], height: size[1] };
  }
  return null;
}
