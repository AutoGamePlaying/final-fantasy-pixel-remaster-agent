import assert from "node:assert/strict";
import test from "node:test";
import type { GameItemDetails, MagicRow } from "../../../../src/data/index.ts";
import {
  catalogFromData,
  defaultTable,
  evaluate,
  isReviveAction,
} from "../../../../src/skills/battle/rules/index.ts";

function content(
  id: number,
  kind: "item" | "magic",
  typeValue: number,
  ja: string,
  zhc: string,
  cures: readonly string[] = [],
): GameItemDetails {
  return {
    id,
    kind,
    typeId: kind === "item" ? 1 : 4,
    typeValue,
    nameKey: null,
    names: { ja, en: null, zhc },
    price: null,
    cures,
    restores: null,
  };
}

function magic(id: number, name: string, cures: readonly string[] = []): MagicRow {
  return { id, name, school: "White", mp: 4, cures };
}

function fixture(): ReturnType<typeof catalogFromData> {
  return catalogFromData({
    items: [
      content(4, "item", 3, "フェニックスの尾", "不死鸟之尾"),
      content(2, "item", 1, "ポーション", "恢复药"),
      content(108, "magic", 108, "ケアル", "治疗"),
      content(115, "magic", 115, "レイズ", "复活"),
    ],
    magic: [magic(108, "治疗"), magic(115, "复活")],
  });
}

void test("the same item is found by its Japanese and Chinese data names", () => {
  const catalog = fixture();
  assert.equal(catalog.itemByName("フェニックスの尾")?.id, 4);
  assert.equal(catalog.itemByName("不死鸟之尾")?.id, 4);
  assert.equal(catalog.itemByName("フェニックスの尾")?.effects.includes("revive"), true);
  assert.equal(catalog.itemByName("ポーション")?.effects.includes("heal"), true);
});

void test("a numeric item clause counts the same item under its Japanese name", () => {
  const catalog = fixture();
  const snapshot = {
    allies: [],
    enemies: [],
    items: { フェニックスの尾: 2 },
    catalog,
  };
  assert.equal(evaluate("item(4)", snapshot), 2);
  assert.equal(evaluate("item(不死鸟之尾)", snapshot), 2);
});

void test("the same spell is found by its Japanese and Chinese data names", () => {
  const catalog = fixture();
  assert.equal(catalog.magicByName("レイズ")?.id, 115);
  assert.equal(catalog.magicByName("复活")?.id, 115);
  assert.equal(catalog.magicByName("ケアル")?.effects.includes("heal"), true);
});

void test("revive recognition uses the catalog id, not the localized name", () => {
  const catalog = fixture();
  assert.equal(isReviveAction("道具:フェニックスの尾", undefined, catalog), true);
  assert.equal(isReviveAction("道具:不死鸟之尾", undefined, catalog), true);
  assert.equal(isReviveAction("白魔法:レイズ", undefined, catalog), true);
  assert.equal(isReviveAction("白魔法:复活", undefined, catalog), true);
  assert.equal(isReviveAction("白魔法:ケアル", undefined, catalog), false);
});

void test("the default table carries item and spell ids next to the display names", () => {
  const table = defaultTable(
    [
      {
        name: "角色甲",
        hp: 80,
        maxHp: 100,
        mp: 20,
        jobName: "白魔法师",
        abilities: [{ name: "ケアル", mp: 4 }],
      },
    ],
    fixture(),
  );
  const rules = table["角色甲"] ?? [];
  const revive = rules.find((rule) => rule.itemId === 4);
  assert.ok(revive);
  assert.equal(revive.do, "道具:不死鸟之尾");
  assert.match(String(revive.if), /item\.4 > 0/u);
  const spell = rules.find((rule) => rule.magicId === 115);
  assert.ok(spell);
  assert.equal(spell.do, "白魔法:复活");
});
