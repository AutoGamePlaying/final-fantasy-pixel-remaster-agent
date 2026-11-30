import assert from "node:assert/strict";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import {
  Elements,
  elementsPath,
  type ElementPriorEntry,
} from "../../../../src/skills/battle/record/index.ts";
import type { ElementKnowledge } from "../../../../src/skills/battle/rules/index.ts";

const PRIOR: readonly ElementPriorEntry[] = [
  {
    book: 9001,
    name: "测试小怪☆",
    weak: ["冰", "Lightning"],
    absorb: ["fire"],
    immune: ["圣"],
  },
  { name: "测试史莱姆", weak: ["water"] },
];

void test("injected prior knowledge is looked up by bestiary number or by name", () => {
  const elements = Elements.fromPrior(PRIOR);
  const knowledge: ElementKnowledge = elements;
  assert.deepEqual(knowledge.lookup({ book: 9001 }), {
    weak: ["冰", "雷"],
    absorb: ["火"],
    immune: ["圣"],
  });
  assert.deepEqual(elements.lookup({ name: "测试小怪" }), {
    weak: ["冰", "雷"],
    absorb: ["火"],
    immune: ["圣"],
  });
  assert.deepEqual(elements.lookup({ name: "测试史莱姆" })?.weak, ["水"]);
  assert.equal(elements.lookup({ book: 9002 }), null);
  assert.equal(elements.lookup(null), null);
});

void test("a learned absorb is saved and read back, and overrides the prior weakness", async () => {
  const directory = await mkdtemp(join(tmpdir(), "ffpr-elements-"));
  const path = elementsPath("ff5", { FFPR_DEPS: directory });
  try {
    assert.equal(path, join(directory, "run", "elements-ff5.json"));
    const elements = await Elements.load(path, [
      { book: 9001, name: "测试小怪", weak: ["冰", "水"], absorb: ["火"] },
    ]);
    const first = await elements.learnAbsorb({ book: 9001, name: "测试小怪" }, "冰");
    assert.equal(first, "测试小怪 吸收冰,以后不对它用冰");
    assert.equal(await elements.learnAbsorb({ book: 9001, name: "测试小怪" }, "冰"), null);
    assert.deepEqual(elements.lookup({ book: 9001 })?.weak, ["水"]);
    assert.deepEqual(elements.lookup({ book: 9001 })?.absorb, ["火", "冰"]);

    const saved = JSON.parse(await readFile(path, "utf8")) as {
      "9001": { absorb: string[] };
    };
    // The prior's fire is not persisted; only what this battle learned is.
    assert.deepEqual(saved["9001"].absorb, ["冰"]);

    const reloaded = await Elements.load(path, [
      { book: 9001, name: "测试小怪", weak: ["冰", "水"], absorb: ["火"] },
    ]);
    assert.deepEqual(reloaded.lookup({ book: 9001 })?.absorb, ["火", "冰"]);
    assert.deepEqual(reloaded.lookup({ book: 9001 })?.weak, ["水"]);
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

void test("a later prior weakness cannot contradict an earlier absorbed element", () => {
  const elements = Elements.fromPrior([{ book: 9001, name: "测试小怪", absorb: ["火"] }]);
  elements.addPrior({ book: 9001, name: "测试小怪", weak: ["火", "冰"] });
  assert.deepEqual(elements.lookup({ book: 9001 }), {
    weak: ["冰"],
    absorb: ["火"],
    immune: [],
  });
});

void test("a saved file without a book falls back to its numeric key and merges weaknesses", async () => {
  const directory = await mkdtemp(join(tmpdir(), "ffpr-elements-"));
  const path = join(directory, "elements-ff5.json");
  try {
    await writeFile(
      path,
      JSON.stringify({
        "9002": { name: "测试幽灵", weak: ["Ice"], immune: ["Holy"] },
        测试水母: { name: "测试水母", absorb: ["Water"] },
      }),
      "utf8",
    );
    const elements = await Elements.load(path);
    assert.deepEqual(elements.lookup({ book: 9002 })?.weak, ["冰"]);
    assert.deepEqual(elements.lookup({ book: 9002 })?.immune, ["圣"]);
    assert.deepEqual(elements.lookup({ name: "测试水母" })?.absorb, ["水"]);
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

void test("an unknown element or an unidentifiable enemy teaches nothing", async () => {
  const elements = Elements.fromPrior([
    { book: 9001, name: "测试小怪", weak: ["冰"], immune: ["冰"] },
  ]);
  assert.equal(await elements.learnAbsorb({ book: 9001, name: "测试小怪" }, "木"), null);
  assert.equal(await elements.learnAbsorb(null, "冰"), null);
  assert.deepEqual(elements.lookup({ book: 9001 })?.weak, ["冰"]);
});

void test("a malformed element file reports what could not be read", async () => {
  const directory = await mkdtemp(join(tmpdir(), "ffpr-elements-"));
  const path = join(directory, "elements-ff5.json");
  try {
    await writeFile(path, "{not json", "utf8");
    await assert.rejects(Elements.load(path), /读不懂属性知识/u);
    await writeFile(path, "[]", "utf8");
    await assert.rejects(Elements.load(path), /不是 JSON 对象/u);
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});
