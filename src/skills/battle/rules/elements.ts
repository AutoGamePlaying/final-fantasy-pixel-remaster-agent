/**
 * Element names and the injected enemy element knowledge (task 07): the eight Chinese element
 * characters, the English guide spellings that map to them, and the read-only query battle
 * rules use. The knowledge itself is owned by the caller (later, progress read from
 * elements-ff5.json); this module neither loads nor saves it. Corresponds to
 * docs/migration-plan.md §6 M5.
 *
 *     const elements: ElementKnowledge = progress.elements;
 *     elements.lookup({ book: 9001, name: "测试首领" }); // { weak: ["冰"], ... }
 */

/** The eight elements, as the rules and the bridge's magic names use them. */
export const ELEMENTS = ["火", "冰", "雷", "水", "风", "土", "圣", "毒"] as const;
export type Element = (typeof ELEMENTS)[number];

// The walkthrough writes the English names; Thunder is the same element as Lightning.
const ELEMENT_NAMES: ReadonlyMap<string, Element> = new Map([
  ["fire", "火"],
  ["ice", "冰"],
  ["lightning", "雷"],
  ["thunder", "雷"],
  ["water", "水"],
  ["wind", "风"],
  ["air", "风"],
  ["earth", "土"],
  ["holy", "圣"],
  ["poison", "毒"],
  ...ELEMENTS.map((element) => [element, element] as const),
]);

/** An English or Chinese element name as a single Chinese character, or null. */
export function toElement(name: string): Element | null {
  return ELEMENT_NAMES.get(name.trim().toLowerCase()) ?? null;
}

export function isElement(value: string): value is Element {
  return (ELEMENTS as readonly string[]).includes(value);
}

/** What a battle row is known to do with an element; all three lists are Chinese. */
export interface EnemyResistances {
  readonly weak: readonly Element[];
  readonly absorb: readonly Element[];
  readonly immune: readonly Element[];
}

/** A source of element knowledge: battle choices only need to look rows up. */
export interface ElementKnowledge {
  lookup(enemy: unknown): EnemyResistances | null;
}

/** `弱 冰;吸收 —` body: the known rows, — when nothing is known. */
export function describeElements(info: EnemyResistances): string {
  const weak = info.weak.length > 0 ? info.weak.join("、") : "—";
  const absorb = info.absorb.length > 0 ? info.absorb.join("、") : "—";
  const immune = info.immune.length > 0 ? `;无效 ${info.immune.join("、")}` : "";
  return `弱 ${weak};吸收 ${absorb}${immune}`;
}
