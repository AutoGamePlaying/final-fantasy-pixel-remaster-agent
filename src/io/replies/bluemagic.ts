/**
 * `query("bluemagic")`: FF5 blue magic (bridge 0.14.4). `learned` is what the party knows and
 * is null when the character/ability lists could not be read; an empty array means the save was
 * read and nothing is learned. `all` is every Ability with TypeId 504, with a learning note.
 */

import { listOrEmpty, nameOrNull, numberOrNull, recordOrNull, replyMember } from "./common.ts";

export interface BlueMagicLearned {
  /** Ability id. */
  readonly id: number | null;
  /** Ability display name. */
  readonly name: string | null;
}

export interface BlueMagicAll {
  readonly id: number | null;
  readonly name: string | null;
  /** How the spell is learned: "Lv… 学会" / "魔法石" / "剧情" / ...; null when unknown. */
  readonly learnedBy: string | null;
}

export interface BlueMagic {
  /** Null when the user data/ability lists could not be read. */
  readonly learned: BlueMagicLearned[] | null;
  readonly all: BlueMagicAll[];
}

export function parseBlueMagic(reply: unknown): BlueMagic {
  const body = recordOrNull(replyMember(reply, "bluemagic", "查青魔法"), "bluemagic", "查青魔法");
  if (body === null) return { learned: null, all: [] };
  return {
    learned:
      body.learned === undefined || body.learned === null
        ? null
        : listOrEmpty(body.learned, "bluemagic.learned", "查青魔法").map((item, index) => {
            const row = recordOrNull(item, `bluemagic.learned[${index}]`, "查青魔法");
            if (row === null) throw new Error(`查青魔法失败:bluemagic.learned[${index}] 不是对象`);
            return {
              id: numberOrNull(row.id, `bluemagic.learned[${index}].id`, "查青魔法"),
              name: nameOrNull(row.name, `bluemagic.learned[${index}].name`, "查青魔法"),
            };
          }),
    all: listOrEmpty(body.all, "bluemagic.all", "查青魔法").map((item, index) => {
      const row = recordOrNull(item, `bluemagic.all[${index}]`, "查青魔法");
      if (row === null) throw new Error(`查青魔法失败:bluemagic.all[${index}] 不是对象`);
      return {
        id: numberOrNull(row.id, `bluemagic.all[${index}].id`, "查青魔法"),
        name: nameOrNull(row.name, `bluemagic.all[${index}].name`, "查青魔法"),
        learnedBy: nameOrNull(row.learnedBy, `bluemagic.all[${index}].learnedBy`, "查青魔法"),
      };
    }),
  };
}
