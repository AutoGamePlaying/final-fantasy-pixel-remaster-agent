/**
 * A scripted GameIO for the grind tests. It answers only the reads the loop makes: position,
 * sample, bestiary achievements, blue magic, encounters and the dismount key. Walking, travel
 * and battle are injected through GrindContext, so this fake never pretends to execute them.
 */

import type { Fields, GameIO, Reply } from "../../../../src/io/types.ts";

export interface FakeGrindMember {
  readonly name: string;
  level: number;
  hp: number;
  readonly maxHp: number;
  mp: number;
  readonly maxMp: number;
}

export interface FakeGrindEncounter {
  readonly enabled?: boolean | null;
  readonly vehicle?: {
    readonly id: number | null;
    readonly encounter: boolean | null;
  } | null;
  readonly parties?: readonly {
    readonly id: number | null;
    readonly rate: number;
    readonly notEscape: boolean;
    readonly monsters: readonly {
      readonly name: string;
      readonly book: number | null;
    }[];
  }[];
  readonly region?: {
    readonly grid: number | null;
    readonly start: readonly [number, number] | null;
    readonly end: readonly [number, number] | null;
    readonly current: boolean;
    readonly parties: readonly never[];
  } | null;
}

export interface FakeGrindOptions {
  readonly mapId?: number;
  readonly cell?: readonly [number, number];
  readonly ride?: string;
  readonly gil?: number;
  readonly party?: readonly FakeGrindMember[];
  readonly bestiary?: readonly number[];
  readonly blueMagic?: readonly {
    readonly id: number | null;
    readonly name: string | null;
  }[];
  readonly blueMagicAll?: readonly {
    readonly id: number | null;
    readonly name: string | null;
    readonly learnedBy: string | null;
  }[];
  readonly encounters?: FakeGrindEncounter;
  /** Throw the encounters query, as an unreadable table. */
  readonly unreadableEncounters?: boolean;
  /** Return a null bestiary section, as a failed book read. */
  readonly unreadableBestiary?: boolean;
  /** Return a null learned list, as an unreadable blue-magic read. */
  readonly unreadableBlueMagic?: boolean;
}

export class FakeGrindWorld implements GameIO {
  mapId: number;
  cell: readonly [number, number];
  ride: string;
  gil: number;
  party: FakeGrindMember[];
  bestiary: Set<number>;
  blueMagic: { id: number | null; name: string | null }[];
  blueMagicAll: {
    id: number | null;
    name: string | null;
    learnedBy: string | null;
  }[];
  encounters: FakeGrindEncounter;
  unreadableEncounters: boolean;
  unreadableBestiary: boolean;
  unreadableBlueMagic: boolean;
  readonly keysSent: string[][] = [];
  private clock = 0;

  constructor(options: FakeGrindOptions = {}) {
    this.mapId = options.mapId ?? 500;
    this.cell = options.cell ?? [1, 1];
    this.ride = options.ride ?? "Walk";
    this.gil = options.gil ?? 100;
    this.party = (
      options.party ?? [{ name: "角色甲", level: 10, hp: 100, maxHp: 100, mp: 20, maxMp: 20 }]
    ).map((member) => ({ ...member }));
    this.bestiary = new Set(options.bestiary ?? []);
    this.blueMagic = [...(options.blueMagic ?? [])];
    this.blueMagicAll = [...(options.blueMagicAll ?? [])];
    this.encounters = options.encounters ?? {
      enabled: true,
      vehicle: null,
      parties: [
        {
          id: 1,
          rate: 100,
          notEscape: false,
          monsters: [
            { name: "测试史莱姆", book: 101 },
            { name: "测试哥布林", book: 102 },
          ],
        },
      ],
      region: null,
    };
    this.unreadableEncounters = options.unreadableEncounters === true;
    this.unreadableBestiary = options.unreadableBestiary === true;
    this.unreadableBlueMagic = options.unreadableBlueMagic === true;
  }

  async send(op: string, fields: Fields = {}): Promise<Reply> {
    await Promise.resolve();
    if (op === "pos") {
      return {
        pos: {
          map: this.mapId,
          cell: [...this.cell],
          state: "Player",
          moving: false,
          dialog: false,
          battle: false,
          saves: 0,
        },
      };
    }
    if (op === "keys") {
      const keys = Array.isArray(fields.keys)
        ? fields.keys.filter((key): key is string => typeof key === "string")
        : [];
      this.keysSent.push(keys);
      if (keys.includes("Backspace") && this.ride === "Chocobo") this.ride = "Walk";
      return { ok: true, sent: keys.length, via: "game", error: null };
    }
    if (op === "wait") return { ok: true, error: null };
    if (op === "leave") return { ok: true, presses: 1, pos: { state: "Player" } };
    throw new Error(`假刷怪世界没有 op「${op}」`);
  }

  async query(q: string): Promise<Reply> {
    await Promise.resolve();
    if (q === "sample") {
      return {
        sample: {
          user: { gil: this.gil },
          field: { moveState: this.ride, cell: [...this.cell] },
          party: this.party.map((member) => ({
            name: member.name,
            lv: member.level,
            hp: member.hp,
            maxHp: member.maxHp,
            mp: member.mp,
            maxMp: member.maxMp,
            status: [],
            abilities: [],
          })),
        },
      };
    }
    if (q === "encounters") {
      if (this.unreadableEncounters) throw new Error("测试:读不到遇敌表");
      return {
        encounters: {
          monsterSet: 1,
          parties: this.encounters.parties ?? [],
          region: this.encounters.region ?? null,
          regions: [],
          enabled: this.encounters.enabled ?? true,
          vehicle: this.encounters.vehicle ?? null,
          map: null,
        },
      };
    }
    if (q === "achievements") {
      return {
        achievements: {
          defs: [],
          account: null,
          save: null,
          bestiary: this.unreadableBestiary
            ? null
            : {
                entries: [101, 102, 103].map((book) => ({
                  number: book,
                  name: `测试图鉴 ${book}`,
                  registered: this.bestiary.has(book),
                  areas: [],
                })),
                areas: {},
              },
        },
      };
    }
    if (q === "bluemagic") {
      return {
        bluemagic: {
          learned: this.unreadableBlueMagic ? null : this.blueMagic,
          all: this.blueMagicAll,
        },
      };
    }
    if (q === "items") return { items: { normal: [], important: [] } };
    throw new Error(`假刷怪世界没有 query「${q}」`);
  }

  runPs(): Promise<string> {
    return Promise.reject(new Error("假刷怪世界离线不可用"));
  }

  sleep(ms: number): Promise<void> {
    this.clock += ms;
    return Promise.resolve();
  }

  now(): number {
    return this.clock;
  }

  advanceClock(ms: number): void {
    this.clock += ms;
  }

  /** The one battle this fake can model: gil and the given book go up. */
  winBattle(book: number | null, gil = 10): void {
    this.gil += gil;
    if (book !== null) this.bestiary.add(book);
  }
}
