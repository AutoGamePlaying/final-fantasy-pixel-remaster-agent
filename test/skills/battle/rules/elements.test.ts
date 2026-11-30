import assert from "node:assert/strict";
import test from "node:test";
import {
  describeElements,
  ELEMENTS,
  isElement,
  toElement,
  type ElementKnowledge,
} from "../../../../src/skills/index.ts";

void test("the eight elements and their English spellings normalise", () => {
  assert.deepEqual([...ELEMENTS], ["火", "冰", "雷", "水", "风", "土", "圣", "毒"]);
  assert.equal(toElement("fire"), "火");
  assert.equal(toElement(" Thunder "), "雷");
  assert.equal(toElement("air"), "风");
  assert.equal(toElement("holy"), "圣");
  assert.equal(toElement("冰"), "冰");
  assert.equal(toElement("木"), null);
  assert.equal(isElement("毒"), true);
  assert.equal(isElement("lightning"), false);
});

void test("describeElements shows weaknesses, absorbs and immunities", () => {
  assert.equal(
    describeElements({ weak: ["冰", "雷"], absorb: ["火"], immune: ["圣"] }),
    "弱 冰、雷;吸收 火;无效 圣",
  );
  assert.equal(describeElements({ weak: [], absorb: [], immune: [] }), "弱 —;吸收 —");
});

void test("element knowledge is an injected read-only query", () => {
  const knowledge: ElementKnowledge = {
    lookup(enemy: unknown) {
      if (typeof enemy === "object" && enemy !== null && "book" in enemy) {
        return (enemy as { book?: unknown }).book === 9001
          ? { weak: ["冰"], absorb: [], immune: [] }
          : null;
      }
      return null;
    },
  };
  assert.deepEqual(knowledge.lookup({ book: 9001 }), {
    weak: ["冰"],
    absorb: [],
    immune: [],
  });
  assert.equal(knowledge.lookup({ book: 9002 }), null);
});
