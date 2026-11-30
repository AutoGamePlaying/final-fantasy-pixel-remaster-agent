import assert from "node:assert/strict";
import test from "node:test";
import { cleanIconTags, cleanName } from "../../src/shared/index.ts";

void test("icon tags are removed from names and sentences, everywhere they appear", () => {
  assert.equal(
    cleanIconTags(
      "角色甲 用了「<IC_WMGC>测试治疗术」,又买了「<IC_BMGC>测试冰结术」×1 和「<IC_BAG>测试药」×4",
    ),
    "角色甲 用了「测试治疗术」,又买了「测试冰结术」×1 和「测试药」×4",
  );
  assert.equal(cleanName("  <IC_ITEM>测试药 "), "测试药");
  assert.equal(cleanName(undefined), "");
});

void test("cleaning icon tags does not eat an ordinary < comparison", () => {
  const rule = "self.hp < 50 and self.mp > 3";
  assert.equal(cleanIconTags(rule), rule);
});
