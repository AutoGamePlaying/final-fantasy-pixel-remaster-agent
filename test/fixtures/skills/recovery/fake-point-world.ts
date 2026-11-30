/**
 * A save/load world with a party and a movable field cell, for the save/restore point tests.
 * The save list, overwrite confirmation and slot checking come from the existing
 * FakeSaveWorld; this subclass only adds the sample party and a `wait` reply.
 */

import type { Fields, Reply } from "../../../../src/io/types.ts";
import { FakeSaveWorld } from "../menu/fake-save-world.ts";
import type { FakeSaveWorldOptions } from "../menu/fake-save-world.ts";

export interface FakePointMember {
  readonly name: string;
  hp: number;
  readonly maxHp: number;
  mp: number;
  readonly maxMp: number;
  readonly status?: readonly string[];
}

export interface FakePointOptions extends FakeSaveWorldOptions {
  readonly mapId?: number;
  readonly cell?: readonly [number, number];
  readonly party?: readonly FakePointMember[];
}

export class FakePointWorld extends FakeSaveWorld {
  mapId: number;
  cell: readonly [number, number];
  party: FakePointMember[];

  constructor(options: FakePointOptions = {}) {
    super(options);
    this.mapId = options.mapId ?? 5;
    this.cell = options.cell ?? [1, 1];
    this.party = (
      options.party ?? [{ name: "角色甲", hp: 100, maxHp: 100, mp: 20, maxMp: 20 }]
    ).map((member) => ({ ...member }));
  }

  protected override answerSend(op: string, fields: Fields): Reply {
    if (op === "wait") return { ok: true, error: null };
    if (op === "pos") {
      return {
        pos: {
          state: "Player",
          map: this.mapId,
          cell: [...this.cell],
          saves: this.saves,
          moving: false,
          dialog: false,
          battle: false,
        },
      };
    }
    return super.answerSend(op, fields);
  }

  protected override answerQuery(q: string): Reply {
    if (q === "sample") {
      return {
        sample: {
          user: { gil: 5000 },
          field: { moveState: "Walk", cell: [...this.cell] },
          party: this.party.map((member) => ({
            name: member.name,
            hp: member.hp,
            maxHp: member.maxHp,
            mp: member.mp,
            maxMp: member.maxMp,
            status: [...(member.status ?? [])],
            abilities: [],
          })),
        },
      };
    }
    return super.answerQuery(q);
  }
}
