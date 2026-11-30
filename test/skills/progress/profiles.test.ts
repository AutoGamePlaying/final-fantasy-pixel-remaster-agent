import assert from "node:assert/strict";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { emptyProfile, readProfile } from "../../../src/skills/progress/profiles/index.ts";
import { PROFILE_ROOT } from "./data.ts";

const ENV = { FFPR_DEPS: PROFILE_ROOT };

void test("a profile JSON is read into the typed shape", async () => {
  const read = await readProfile("ff5", ENV);
  assert.equal(read.message, null);
  assert.equal(read.profile.key, "ff5");
  assert.equal(read.profile.hiddenItemAchievement, "hidden_2");
  assert.equal(read.profile.chestCompletionAchievement, undefined);
  assert.equal(read.profile.achievements.length, 12);
  assert.equal(read.profile.achievements[1]?.name, "测试的第一步");
  assert.deepEqual(read.profile.oneTimePlaces[0], {
    area: 71,
    until: "打倒测试塔首领前",
    past: "scenario_1",
  });
  assert.deepEqual(read.profile.bestiaryMissables[0]?.numbers, [28]);
  assert.deepEqual(read.profile.areaGoals[0], {
    api: "sealed_3",
    area: 55,
    kind: "hidden",
  });
  assert.equal(read.profile.elements[4], "丁");
});

void test("a missing profile returns an empty one with a Chinese explanation", async () => {
  const read = await readProfile("ff6", ENV);
  assert.deepEqual(read.profile, emptyProfile("ff6"));
  assert.match(read.message ?? "", /没有 FF6 的档案/);
  assert.match(read.message ?? "", /按空处理/);
});

void test("a non-JSON profile is reported instead of thrown", async () => {
  const root = await mkdtemp(join(tmpdir(), "ffpr-profile-"));
  try {
    await mkdir(join(root, "profiles"));
    await writeFile(join(root, "profiles", "ff4.json"), '{"key":', "utf8");
    const read = await readProfile("ff4", { FFPR_DEPS: root });
    assert.deepEqual(read.profile, emptyProfile("ff4"));
    assert.match(read.message ?? "", /不是合法 JSON/);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

void test("a wrongly shaped profile is reported instead of thrown", async () => {
  const read = await readProfile("ff3", ENV);
  assert.deepEqual(read.profile, emptyProfile("ff3"));
  assert.match(read.message ?? "", /格式不对/);
  assert.match(read.message ?? "", /achievements 不是数组/);
});

void test("an empty profile has no rows of any kind", () => {
  assert.deepEqual(emptyProfile("ff2"), {
    key: "ff2",
    achievements: [],
    oneTimePlaces: [],
    bestiaryMissables: [],
    areaGoals: [],
    elements: {},
  });
});
