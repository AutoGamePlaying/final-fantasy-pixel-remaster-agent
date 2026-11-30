import assert from "node:assert/strict";
import test from "node:test";
import {
  chestByFlag,
  encounterGroupById,
  encountersForArea,
  encountersForWorldCell,
  encountersForMap,
  eventById,
  exitAt,
  hiddenItemAt,
  hiddenItemByFlag,
  itemById,
  itemsNamed,
  magicById,
  magicNamed,
  mapById,
  mapsNamed,
  monsterById,
  monsterRewardById,
  monstersByBookId,
  npcById,
  objectsAt,
  parseWorldEncounters,
  pointById,
  restorePointAt,
  savePointAt,
  shopById,
} from "../../../../src/data/index.ts";
import { fixtureGameData } from "../helpers.ts";

void test("mapById resolves a map with its trilingual title and static area name", async () => {
  const data = await fixtureGameData();
  const hit = mapById(data, 1);
  assert.equal(hit.reason, null);
  const map = hit.value;
  assert.ok(map);
  assert.equal(map.title?.en, "Test Town");
  assert.equal(map.areaName, "测试镇");
  assert.equal(map.areaType, "0");

  const miss = mapById(data, 99);
  assert.equal(miss.value, undefined);
  assert.match(miss.reason ?? "", /没有找到地图 99/);
});

void test("event and npc references are scoped by map, file and entity id", async () => {
  const data = await fixtureGameData();
  const event = eventById(data, 1, "ev_town.json", 7);
  assert.equal(event.reason, null);
  assert.equal(event.value?.name, "测试事件甲");
  assert.deepEqual(eventById(data, 1, "ev_town.json", 8).value, undefined);
  assert.match(eventById(data, 1, "ev_town.json", 8).reason ?? "", /没有找到/);

  const npc = npcById(data, 1, "entity_default.json", 8);
  assert.equal(npc.reason, null);
  assert.equal(npc.value?.name, "测试路人");
  assert.equal(npcById(data, 1, "entity_default.json", 7).value, undefined);
});

void test("visible chests resolve by flag and hidden chests are hidden items only", async () => {
  const data = await fixtureGameData();
  const chest = chestByFlag(data, 1, 11);
  assert.equal(chest.reason, null);
  assert.equal(chest.value?.contentId, 10);
  assert.equal(chestByFlag(data, 1, 99).value, undefined);
  assert.equal(chestByFlag(data, 2, 13).value, undefined, "hidden chest is not a visible chest");

  const hiddenChest = hiddenItemByFlag(data, 2, 13);
  assert.equal(hiddenChest.reason, null);
  assert.equal(hiddenChest.value?.contentId, 14);
});

void test("hidden items resolve by flag, or by cell plus content id when unflagged", async () => {
  const data = await fixtureGameData();
  const flagged = hiddenItemByFlag(data, 1, 12);
  assert.equal(flagged.reason, null);
  assert.equal(flagged.value?.contentId, 11);
  assert.equal(hiddenItemByFlag(data, 1, 99).value, undefined);

  const byCell = hiddenItemAt(data, 1, [7, 7]);
  assert.equal(byCell.reason, null);
  assert.equal(byCell.value?.contentId, 12, "the flagged row on that cell is not an unflagged hit");

  const ambiguous = hiddenItemAt(data, 1, [9, 9]);
  assert.equal(ambiguous.value, undefined);
  assert.match(ambiguous.reason ?? "", /有 2 条/);
  assert.equal(hiddenItemAt(data, 1, [9, 9], 20).value?.contentId, 20);
  assert.equal(hiddenItemAt(data, 1, [9, 9], 99).value, undefined);
});

void test("exits narrow repeated cells by toMap and toPoint", async () => {
  const data = await fixtureGameData();
  const single = exitAt(data, 1, [7, 7]);
  assert.equal(single.reason, null);
  const exit = single.value;
  assert.ok(exit);
  assert.equal(exit.toMap, 2);
  assert.equal(exit.toPoint, 3);

  const ambiguous = exitAt(data, 2, [2, 2]);
  assert.equal(ambiguous.value, undefined);
  assert.match(ambiguous.reason ?? "", /有 2 条/);
  assert.equal(exitAt(data, 2, [2, 2], 1).value?.toPoint, 1);
  assert.equal(exitAt(data, 2, [2, 2], 3).value?.toPoint, null);
  assert.equal(exitAt(data, 1, [7, 7], 2, 99).value, undefined);
});

void test("arrival points resolve by their PointIn number", async () => {
  const data = await fixtureGameData();
  const hit = pointById(data, 1, 3);
  assert.equal(hit.reason, null);
  assert.deepEqual(hit.value, { mapId: 1, id: 3, cell: [4, 5], layer: 1, direction: 4 });
  assert.equal(pointById(data, 1, 9).value, undefined);
  assert.match(pointById(data, 1, 9).reason ?? "", /没有找到地图 1 的到达点 9/);
});

void test("save and restore points resolve independently by cell", async () => {
  const data = await fixtureGameData();
  assert.equal(savePointAt(data, 1, [7, 7]).value?.kind, "save");
  assert.equal(savePointAt(data, 1, [5, 5]).value, undefined);
  assert.equal(restorePointAt(data, 1, [7, 7]).value?.kind, "restore");
  assert.equal(restorePointAt(data, 1, [5, 5]).value, undefined);
});

void test("shop location comes from the clerk shopId, not the static product-group mapId", async () => {
  const data = await fixtureGameData();
  const hit = shopById(data, 100);
  assert.equal(hit.reason, null);
  const shop = hit.value;
  assert.ok(shop);
  assert.equal(shop.areaName, "错误地点", "static display text is kept as is");
  assert.equal(shop.clerks.length, 1);
  const clerk = shop.clerks[0];
  assert.ok(clerk);
  assert.equal(clerk.mapId, 1);
  assert.deepEqual(clerk.cell, [5, 5]);
  assert.equal(shop.products[0]?.itemId, 10);

  assert.equal(shopById(data, 999).value, undefined);
  assert.match(shopById(data, 999).reason ?? "", /没有找到商店 999/);
});

void test("monsters resolve by id and every row with a bestiary number is returned", async () => {
  const data = await fixtureGameData();
  const hit = monsterById(data, 50);
  assert.equal(hit.reason, null);
  assert.equal(hit.value?.name, "测试怪");
  assert.equal(monsterById(data, 999).value, undefined);

  assert.deepEqual(
    monstersByBookId(data, 500).values.map((monster) => monster.id),
    [50],
  );
  assert.equal(monstersByBookId(data, 999).values.length, 0);
  assert.match(monstersByBookId(data, 999).reason ?? "", /没有找到图鉴 999/);
  assert.deepEqual(monsterRewardById(data, 50), {
    value: { exp: 30, gil: 15, abp: 2 },
    reason: null,
  });
  assert.equal(monsterRewardById(data, 999).value, undefined);
  assert.match(monsterRewardById(data, 999).reason ?? "", /monster\.csv 奖励/);
});

void test("encountersForMap returns only the map's own rows, never the map area's rows", async () => {
  const data = await fixtureGameData();
  // Map 1 has its own row and also sits in area 10, whose area row 701 must not leak in.
  assert.deepEqual(
    encountersForMap(data, 1).values.map((row) => row.groupId),
    [700],
  );
  // Map 2 only sits in area 20, whose area rows must not become map encounters.
  assert.equal(encountersForMap(data, 2).values.length, 0);
  assert.match(encountersForMap(data, 2).reason ?? "", /没有找到/);
  assert.equal(encountersForMap(data, 3).values.length, 0);
  assert.match(encountersForMap(data, 3).reason ?? "", /没有找到/);

  assert.deepEqual(
    encountersForArea(data, 10).values.map((row) => row.groupId),
    [701],
  );
  assert.deepEqual(
    encountersForArea(data, 20).values.map((row) => row.groupId),
    [702, 700],
  );
  assert.equal(encountersForArea(data, 99).values.length, 0);

  const group = encounterGroupById(data, 700);
  assert.equal(group.reason, null);
  const encounter = group.value;
  assert.ok(encounter);
  assert.deepEqual(encounter.monsterIds, [50, 50]);
  assert.equal(encounter.rows.length, 2);
  assert.equal(encounterGroupById(data, 999).value, undefined);
});

void test("items resolve by id with merged static details and by exact trilingual name", async () => {
  const data = await fixtureGameData();
  const hit = itemById(data, 10);
  assert.equal(hit.reason, null);
  const item = hit.value;
  assert.ok(item);
  assert.equal(item.price, 30);
  assert.deepEqual(item.cures, ["毒"]);
  assert.deepEqual(item.restores, { hp: 100 });
  assert.deepEqual(item.revive, { hpPercent: 25 });
  assert.equal(itemById(data, 999).value, undefined);

  assert.deepEqual(
    itemsNamed(data, "Test Potion").values.map((item) => item.id),
    [10],
  );
  assert.deepEqual(
    itemsNamed(data, "测试剑").values.map((item) => item.id),
    [20],
  );
  assert.equal(itemsNamed(data, "test potion").values.length, 0, "exact match, not fuzzy");
});

void test("magic names fall back to the content export and magic lookups use ability ids", async () => {
  const data = await fixtureGameData();
  const hit = magicById(data, 900);
  assert.equal(hit.reason, null);
  assert.ok(hit.value);
  assert.equal(hit.value.name, "测试魔法");
  assert.equal(hit.value.school, "White");
  assert.equal(magicById(data, 999).value, undefined);
  assert.deepEqual(
    magicNamed(data, "测试魔法").values.map((row) => row.id),
    [900],
  );
});

void test("map names are exact trilingual matches for display and debugging only", async () => {
  const data = await fixtureGameData();
  assert.deepEqual(
    mapsNamed(data, "Test Cave").values.map((map) => map.id),
    [2],
  );
  assert.equal(mapsNamed(data, "Test Cave").reason, null);
  assert.equal(mapsNamed(data, "cave").values.length, 0);
});

void test("objectsAt lists every object on a shared cell and nothing from neighbours", async () => {
  const data = await fixtureGameData();
  const hit = objectsAt(data, 1, [7, 7]);
  assert.equal(hit.reason, null);
  const objects = hit.value;
  assert.ok(objects);
  assert.equal(objects.events.length, 2);
  assert.equal(objects.npcs.length, 1);
  assert.equal(objects.chests.length, 1);
  assert.equal(objects.hiddenItems.length, 2);
  assert.equal(objects.exits.length, 1);
  assert.equal(objects.savePoints.length, 1);
  assert.equal(objects.restorePoints.length, 1);

  const hiddenChestCell = objectsAt(data, 2, [3, 3]);
  const hiddenCell = hiddenChestCell.value;
  assert.ok(hiddenCell);
  assert.equal(hiddenCell.chests.length, 0);
  assert.equal(hiddenCell.hiddenItems.length, 1);

  const miss = objectsAt(data, 1, [1, 1]);
  assert.equal(miss.value, undefined);
  assert.match(miss.reason ?? "", /没有找到地图 1 格子 \(1,1\) 的对象/);
});

void test("world cells resolve grid number, area, foot column and weighted parties", async () => {
  const data = await fixtureGameData();
  const world = parseWorldEncounters({
    game: "ff1",
    grids: [{ id: 4, width: 2, height: 2, rows: ["400,400", "400,402"] }],
    maps: [{ mapId: 1, gridId: 4, width: 2, height: 2, feet: ["5,17", "0,5"] }],
    areas: [
      {
        id: 900,
        gridNumber: 400,
        feet: [
          {
            foot: 5,
            monsterSetId: 30,
            groups: [{ partyId: 800, weight: 7, monsterIds: [50, 50] }],
          },
        ],
      },
    ],
  });
  const withWorld = { ...data, worldEncounters: world };
  assert.deepEqual(encountersForWorldCell(withWorld, 1, [0, 0]), {
    value: {
      mapId: 1,
      cell: [0, 0],
      gridId: 4,
      gridNumber: 400,
      areaId: 900,
      foot: 5,
      monsterSetId: 30,
      groups: [{ partyId: 800, weight: 7, monsterIds: [50, 50] }],
    },
    reason: null,
  });
  assert.match(encountersForWorldCell(withWorld, 1, [1, 0]).reason ?? "", /没有遇敌组/);
  assert.match(encountersForWorldCell(withWorld, 1, [2, 0]).reason ?? "", /超出/);
  assert.match(encountersForWorldCell(withWorld, 2, [0, 0]).reason ?? "", /不是带遇敌格/);
});

void test("a world cell inside a NonEncountArea reports the stopped area", async () => {
  const data = await fixtureGameData();
  const world = parseWorldEncounters({
    game: "ff1",
    grids: [{ id: 4, width: 2, height: 2, rows: ["400,400", "400,402"] }],
    maps: [
      {
        mapId: 1,
        gridId: 4,
        width: 2,
        height: 2,
        feet: ["5,17", "0,5"],
        nonEncountAreas: [{ x1: 0, y1: 0, x2: 0, y2: 0 }],
      },
    ],
    areas: [
      {
        id: 900,
        gridNumber: 400,
        feet: [
          {
            foot: 5,
            monsterSetId: 30,
            groups: [{ partyId: 800, weight: 7, monsterIds: [50, 50] }],
          },
        ],
      },
    ],
  });
  const stopped = encountersForWorldCell({ ...data, worldEncounters: world }, 1, [0, 0]);
  assert.equal(stopped.value, undefined);
  assert.match(stopped.reason ?? "", /遇敌停止区/);
});
