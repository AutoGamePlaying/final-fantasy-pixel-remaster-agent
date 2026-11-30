/**
 * What each monster is weak to, absorbs and is immune to (task 07): the prior knowledge a
 * planner or data layer injects, merged with what a battle taught us, kept in
 * runDir()/elements-<game>.json. Enemy rows are keyed by the bestiary number (`book`) when they
 * have one, otherwise by name, because the game shows Chinese names in battle while a guide
 * may write them in English.
 *
 * The old guide/ludo.ts reader is deliberately not migrated: prior knowledge now arrives as an
 * explicit parameter (default empty) from the planner or data layer.
 *
 *     const elements = await Elements.load(elementsPath("ff5"), prior);
 *     elements.lookup({ book: 9001, name: "测试小怪" }); // weak to ice (`弱 冰`)
 *     await elements.learnAbsorb(enemy, "冰");           // HP rose: it absorbs ice
 *
 * Corresponds to docs/migration-plan.md §6 M5; migrated from engine/elements.ts.
 */

import { mkdir, readFile, writeFile } from "node:fs/promises";
import { dirname } from "node:path";
import {
  describeError,
  isMissingFile,
  isRecord,
  list,
  num,
  text,
  type Json,
} from "../../../shared/index.ts";
import {
  toElement,
  type Element,
  type ElementKnowledge,
  type EnemyResistances,
} from "../rules/index.ts";

/** One monster's known elements, supplied before any battle is fought. */
export interface ElementPriorEntry {
  /** Bestiary number; when absent the name is the key. */
  readonly book?: number | null;
  readonly name?: string;
  readonly weak?: readonly string[];
  readonly absorb?: readonly string[];
  readonly immune?: readonly string[];
}

/** Element knowledge that can also grow from a battle. */
export interface ElementLearner extends ElementKnowledge {
  learnAbsorb(enemy: unknown, element: string): Promise<string | null>;
}

interface Entry {
  key: string;
  name: string;
  book: number | null;
  weak: Element[];
  absorb: Element[];
  immune: Element[];
  /** Absorb elements a battle taught us; only these are written back to the file. */
  learned: Set<Element>;
}

/** Guide names carry a ☆ for bosses and may differ in case from the bestiary. */
function normalizeName(name: string): string {
  return name.replace(/[☆★*]/g, "").replace(/\s+/g, " ").trim().toLowerCase();
}

function addUnique(target: Element[], items: readonly Element[]): void {
  for (const item of items) if (!target.includes(item)) target.push(item);
}

function elementsOf(names: readonly string[] | undefined): Element[] {
  const out: Element[] = [];
  for (const name of names ?? []) {
    const element = toElement(name);
    if (element !== null && !out.includes(element)) out.push(element);
  }
  return out;
}

/**
 * Enemy element knowledge. `load` merges the injected prior lists with the file of what
 * battles learned; `fromPrior` builds the prior half alone, for tests and callers that already
 * have the knowledge in memory.
 */
export class Elements implements ElementLearner {
  readonly path: string | undefined;
  private readonly byKey = new Map<string, Entry>();
  private readonly byBook = new Map<number, Entry>();
  private readonly byName = new Map<string, Entry>();

  constructor(path?: string) {
    this.path = path;
  }

  static fromPrior(prior: readonly ElementPriorEntry[] = [], path?: string): Elements {
    const elements = new Elements(path);
    for (const entry of prior) elements.addPrior(entry);
    return elements;
  }

  static async load(
    path?: string,
    prior: readonly ElementPriorEntry[] = [],
    signal?: AbortSignal,
  ): Promise<Elements> {
    const elements = Elements.fromPrior(prior, path);
    await elements.read(signal);
    return elements;
  }

  /** Merge one prior row; unknown element spellings are ignored, as the guide reader did. */
  addPrior(prior: ElementPriorEntry): void {
    const book = prior.book ?? null;
    const name = (prior.name ?? "").trim();
    if (book === null && name === "") return;
    const entry = this.ensure(book, name);
    addUnique(entry.weak, elementsOf(prior.weak));
    addUnique(entry.absorb, elementsOf(prior.absorb));
    addUnique(entry.immune, elementsOf(prior.immune));
    // A learned absorb beats the prior's weakness, even when the prior is merged after it.
    entry.weak = entry.weak.filter((element) => !entry.absorb.includes(element));
  }

  private ensure(book: number | null, name: string): Entry {
    const key = book !== null ? String(book) : normalizeName(name);
    let entry = this.byKey.get(key);
    if (entry === undefined) {
      entry = { key, name, book, weak: [], absorb: [], immune: [], learned: new Set() };
      this.byKey.set(key, entry);
    }
    if (name) {
      entry.name = entry.name || name;
      this.byName.set(normalizeName(name), entry);
    }
    if (book !== null) this.byBook.set(book, entry);
    return entry;
  }

  lookup(enemy: unknown): EnemyResistances | null {
    const entry = this.findEntry(enemy);
    if (entry === null) return null;
    return {
      weak: [...entry.weak],
      absorb: [...entry.absorb],
      immune: [...entry.immune],
    };
  }

  private findEntry(enemy: unknown): Entry | null {
    if (!isRecord(enemy)) return null;
    const book = num(enemy.book);
    if (book !== undefined) {
      const entry = this.byBook.get(book);
      if (entry !== undefined) return entry;
    }
    const name = text(enemy.name);
    if (name !== undefined) return this.byName.get(normalizeName(name)) ?? null;
    return null;
  }

  /** The row's entry, created on first sight when it has a number or a name. */
  private entryFor(enemy: unknown): Entry | null {
    const known = this.findEntry(enemy);
    if (known !== null) return known;
    if (!isRecord(enemy)) return null;
    const book = num(enemy.book) ?? null;
    const name = text(enemy.name) ?? "";
    if (book === null && name === "") return null;
    return this.ensure(book, name);
  }

  /**
   * Record an element the enemy absorbed (its HP rose after the hit) and save. Returns what
   * to tell the player, or null when it was already known.
   */
  async learnAbsorb(enemy: unknown, element: string): Promise<string | null> {
    const wanted = toElement(element);
    const entry = this.entryFor(enemy);
    if (wanted === null || entry === null || entry.absorb.includes(wanted)) return null;
    entry.absorb.push(wanted);
    entry.learned.add(wanted);
    entry.weak = entry.weak.filter((known) => known !== wanted);
    entry.immune = entry.immune.filter((known) => known !== wanted);
    await this.save();
    const name = (isRecord(enemy) ? text(enemy.name) : undefined) ?? entry.name;
    return `${name} 吸收${wanted},以后不对它用${wanted}`;
  }

  async save(): Promise<void> {
    if (this.path === undefined) return;
    await mkdir(dirname(this.path), { recursive: true });
    // Only what battles learned belongs in this file; the prior half is rebuilt from the
    // injected knowledge on every load, so an updated prior is never overridden by stale saves.
    const data: Record<string, Json> = {};
    for (const entry of this.byKey.values()) {
      if (entry.learned.size === 0) continue;
      data[entry.key] = {
        name: entry.name,
        book: entry.book,
        absorb: [...entry.learned],
      };
    }
    try {
      await writeFile(this.path, JSON.stringify(data, null, 1), "utf8");
    } catch (error) {
      throw new Error(`写不了属性知识 ${this.path}:${describeError(error)}`, {
        cause: error,
      });
    }
  }

  private async read(signal?: AbortSignal): Promise<void> {
    if (this.path === undefined) return;
    let body: string;
    try {
      body = await readFile(this.path, { encoding: "utf8", signal });
    } catch (error) {
      if (isMissingFile(error)) return;
      signal?.throwIfAborted();
      throw new Error(`读不了属性知识 ${this.path}:${describeError(error)}`, {
        cause: error,
      });
    }
    let parsed: unknown;
    try {
      parsed = JSON.parse(body);
    } catch (error) {
      throw new Error(`读不懂属性知识 ${this.path}:${describeError(error)}`, {
        cause: error,
      });
    }
    if (!isRecord(parsed)) throw new Error(`属性知识 ${this.path} 不是 JSON 对象`);
    for (const [key, raw] of Object.entries(parsed)) {
      if (!isRecord(raw)) continue;
      const name = text(raw.name) ?? key;
      const stored = num(raw.book);
      const book = stored ?? (/^\d+$/.test(key) ? Number(key) : null);
      const entry = this.ensure(book, name);
      addUnique(entry.weak, elementsOf(stringList(raw.weak)));
      const absorbed = elementsOf(stringList(raw.absorb));
      addUnique(entry.absorb, absorbed);
      for (const element of absorbed) entry.learned.add(element);
      addUnique(entry.immune, elementsOf(stringList(raw.immune)));
      // The file's absorb was learned in battle; it overrides the prior's weakness.
      entry.weak = entry.weak.filter((element) => !entry.absorb.includes(element));
      entry.immune = entry.immune.filter((element) => !entry.absorb.includes(element));
    }
  }
}

function stringList(value: unknown): string[] {
  return list(value).filter((item): item is string => typeof item === "string");
}
