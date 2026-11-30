import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import test from "node:test";
import { bestiary, isPlace, sections, shops, treasures } from "../../../src/planner/guide/steam.ts";

const FIXTURES = join(import.meta.dirname, "..", "..", "fixtures", "planner", "guide");

async function fixture(...parts: readonly string[]): Promise<string> {
  return readFile(join(FIXTURES, ...parts), "utf8");
}

const walkthrough = sections(await fixture("steam", "walkthrough.html"));
const names = new Set(bestiary(await fixture("steam", "bestiary.html")).values());

void test("steam sections keep guide order, titles and text", () => {
  assert.deepEqual(
    walkthrough.map((section) => section.title),
    [
      "Test Town",
      "Tower of Test Town",
      "Test Market",
      "Test Wreck",
      "Test Skyship: Part I",
      "Test Cave",
      "Test Village",
    ],
  );
  assert.ok(walkthrough[0]?.text.includes("Rest\n12"));
  assert.ok(walkthrough[0]?.text.includes("Open the chest for a Test Ring. [7/225]"));
  const last = walkthrough.at(-1);
  assert.ok(last?.text.includes("End of the test walkthrough."));
  assert.ok(!last?.text.includes("Comments after the walkthrough"));
});

void test("steam bestiary reads number to English name and keeps the first duplicate", async () => {
  assert.deepEqual(
    [...bestiary(await fixture("steam", "bestiary.html"))],
    [
      [1, "Moss Pup"],
      [2, "Cave Wisp"],
      [90, "Test Chieftain☆"],
      [99, "Test Behemoth"],
    ],
  );
});

void test("steam shop tables carry where, kind, price and description", () => {
  const town = walkthrough[0];
  assert.ok(town);
  const tables = shops(town, names);
  assert.deepEqual(
    tables.map((table) => [table.where, table.kind]),
    [
      ["Test Town", "旅店"],
      ["Test Town - Armory", "武器"],
      ["Test Town - Magic Shop", "魔法"],
    ],
  );
  assert.deepEqual(tables[0]?.goods, [{ name: "Rest", cost: 12, note: "" }]);
  assert.deepEqual(tables[1]?.goods, [
    { name: "Test Blade", cost: 150, note: "Attack +8" },
    { name: "Test Guard", cost: null, note: "Defense +5" },
  ]);
  assert.deepEqual(tables[2]?.goods, [{ name: "Test Spark", cost: 90, note: "Zaps one foe." }]);
});

void test("steam treasures mark chests and hidden items with their sub-area", () => {
  const town = walkthrough[0];
  assert.ok(town);
  assert.deepEqual(treasures(town, names), [
    {
      kind: "hidden",
      n: 3,
      where: "Test Town",
      text: "Inspect the blue pot for a Test Herb.",
    },
    {
      kind: "chest",
      n: 7,
      where: "Test Tower - 2F",
      text: "Open the chest for a Test Ring.",
    },
  ]);
  assert.equal(treasures(town)[1]?.where, "Moss Pup");
});

void test("isPlace rejects sentences, table cells and monster names", () => {
  assert.equal(isPlace("Test Cavern - 1F"), true);
  assert.equal(isPlace("Open the chest."), false);
  assert.equal(isPlace("Cost"), false);
  assert.equal(isPlace("Moss Pup"), true);
  assert.equal(isPlace("Moss Pup", names), false);
  assert.equal(isPlace("12"), false);
  assert.equal(isPlace("Weapons"), false);
});
