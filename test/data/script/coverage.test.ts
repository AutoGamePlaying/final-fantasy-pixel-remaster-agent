import assert from "node:assert/strict";
import { join } from "node:path";
import test from "node:test";
import { coverageFromFiles, loadScriptsFromRoot } from "../../../src/data/script/index.ts";
import { FIXTURES } from "./helpers.ts";

void test("覆盖报告同时给出指令类别、未知项和分析失败数", async () => {
  const index = await loadScriptsFromRoot(join(FIXTURES, "files"));
  const report = coverageFromFiles(index);
  assert.equal(report.scripts, 3);
  assert.equal(report.instructions, 4);
  assert.equal(report.mnemonicKinds, 2);
  assert.equal(report.categories["control-flow"].instructions, 3);
  assert.equal(report.categories.presentation.instructions, 1);
  assert.deepEqual(report.unknownMnemonics, {});
  assert.deepEqual(report.unknownSysCalls, {});
  assert.equal(report.unanalyzableScripts.length, 0);
});
