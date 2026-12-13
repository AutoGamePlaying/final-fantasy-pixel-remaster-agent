import assert from "node:assert/strict";
import test from "node:test";
import { loadScripts } from "../../../src/data/script/index.ts";
import { FIXTURES } from "./helpers.ts";

void test("脚本索引同时读取磁盘和内嵌 JSON 并保留重名来源", async () => {
  const index = await loadScripts("ff1", { FFPR_GAME_EXPORT: FIXTURES });
  assert.equal(index.files.length, 3);
  assert.equal(index.files.filter((file) => file.source === "disk").length, 2);
  assert.equal(index.files.filter((file) => file.source === "inline").length, 1);
  assert.equal(index.byName.get("sc_spec_shared")?.length, 2);
  assert.equal(index.byName.get("sc_spec_inline")?.[0]?.source, "inline");
  assert.equal(index.byName.has("sc_spec_asset_only"), false);
});
