import assert from "node:assert/strict";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import {
  battleLogPath,
  bestiarySavePath,
  elementsPath,
} from "../../../../src/skills/battle/record/index.ts";

void test("FFPR_DEPS puts all three files under its run directory with the old names", async () => {
  const directory = await mkdtemp(join(tmpdir(), "ffpr-record-paths-"));
  const previous = process.env.FFPR_DEPS;
  process.env.FFPR_DEPS = directory;
  try {
    const run = join(directory, "run");
    assert.equal(battleLogPath("ff5"), join(run, "battles-ff5.jsonl"));
    assert.equal(elementsPath("ff5"), join(run, "elements-ff5.json"));
    assert.equal(bestiarySavePath("ff5"), join(run, "bestiary-save-ff5.json"));
    assert.equal(battleLogPath("ff6"), join(run, "battles-ff6.jsonl"));
  } finally {
    if (previous === undefined) delete process.env.FFPR_DEPS;
    else process.env.FFPR_DEPS = previous;
    await rm(directory, { recursive: true, force: true });
  }
});

void test("an explicit environment argument wins over the process environment", () => {
  const first = { FFPR_DEPS: join(tmpdir(), "ffpr-a") };
  const second = { FFPR_DEPS: join(tmpdir(), "ffpr-b") };
  assert.equal(elementsPath("ff5", first), join(first.FFPR_DEPS, "run", "elements-ff5.json"));
  assert.notEqual(elementsPath("ff5", first), elementsPath("ff5", second));
});
