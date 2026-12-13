import assert from "node:assert/strict";
import test from "node:test";
import {
  buildItems,
  mapTitleNames,
  mergePartyRewards,
  parseContentCsv,
  parseCsvTable,
  parseEncounterAreaGrids,
  parseEncounterAreas,
  parseMapCsv,
  parseMessageTable,
  parseMonsterParties,
  parseMonsterResources,
  parseMonsterRewards,
  parseMonsterSets,
  parseScriptNames,
  parseTransportationGroups,
  parseTreasureBoxCsv,
} from "../../../src/data/index.ts";
import { fixtureMap, fixtureMaps, fixtureText, FIXTURE_FILES } from "./helpers.ts";
import { join } from "node:path";

void test("CSV keeps quoted commas, doubled quotes, CRLF and a BOM", () => {
  assert.deepEqual(parseCsvTable('\ufeffid,text\r\n1,"甲,乙"\r\n2,"他说""嗨"""\r\n'), [
    { id: "1", text: "甲,乙" },
    { id: "2", text: '他说"嗨"' },
  ]);
});

void test("map CSV derives package directories and nullable resource fields", async () => {
  const maps = await fixtureMaps();
  assert.deepEqual(
    maps.map((map) => [map.id, map.name, map.packageName, map.areaId, map.saveAvailable]),
    [
      [7, "Map_70001", "Map_70001", 3, true],
      [1, "Map_10090", "Map_10090", 0, true],
    ],
  );
  assert.deepEqual(parseMapCsv("id,map_name,asset_name\n0,Skipped,\n8,Map_80001_2,map_80001,\n"), [
    {
      id: 8,
      name: "Map_80001_2",
      assetName: "map_80001",
      packageName: "Map_80001",
      titleKey: null,
      areaId: null,
      saveAvailable: null,
      monsterSetId: null,
      encountAreaGridId: null,
      requiredStepsMin: null,
      requiredStepsMax: null,
      subtractSteps: null,
    },
  ]);
});

void test("message keys become clean three-language item and map names", async () => {
  const messages = {
    ja: parseMessageTable(await fixtureText("Data/Message/system_ja.txt")),
    en: parseMessageTable(await fixtureText("Data/Message/system_en.txt")),
    zhc: parseMessageTable(await fixtureText("Data/Message/system_zhc.txt")),
  };
  const items = buildItems(parseContentCsv(await fixtureText("Data/Master/content.csv")), messages);
  assert.deepEqual(items[0], {
    id: 101,
    kind: "weapon",
    typeId: 2,
    typeValue: 12,
    nameKey: "ITEM_TEST_SWORD",
    names: { ja: "テスト剣", en: "Test Sword", zhc: "测试剑" },
    restores: null,
    revive: null,
    cures: [],
  });
  assert.equal(items[2]?.kind, "gil");
  assert.deepEqual(mapTitleNames(await fixtureMap(), messages), {
    ja: "テスト庭園",
    en: "Test Garden",
    zhc: "测试庭院",
  });
  assert.equal(cleanComparisonText("self.hp < 50"), "self.hp < 50");
});

function cleanComparisonText(value: string): string {
  return parseMessageTable(`KEY\t${value}`).get("KEY") ?? "";
}

void test("master tables read scripts, treasure types and mixed transportation headers", async () => {
  assert.deepEqual(
    [...parseScriptNames(await fixtureText("Data/Master/script.csv")).entries()][0],
    [901, "sc_test_item"],
  );
  assert.deepEqual(
    [...parseTreasureBoxCsv(await fixtureText("Data/Master/treasure_box.csv")).entries()],
    [
      [500, 1],
      [501, 2],
    ],
  );
  const groups = parseTransportationGroups(
    await fixtureText("Data/Master/transportation_group.csv"),
  );
  assert.deepEqual([...(groups.get(1) ?? [])], [5, 6]);
  assert.deepEqual([...(groups.get(2) ?? [])], [17]);
});

void test("monster sets, parties, encounter areas and grids retain their distinct semantics", () => {
  assert.deepEqual(
    parseMonsterSets(
      "id,monster_set1,monster_set1_rate,monster_set2,monster_set2_rate\n3,40,5,41,2\n",
    ),
    [
      {
        id: 3,
        slots: [
          { partyId: 40, rate: 5 },
          { partyId: 41, rate: 2 },
        ],
      },
    ],
  );
  const parties = parseMonsterParties("id,monster1,monster2,monster3,get_ap\n800,71,72,71,4\n");
  assert.deepEqual(parties, [{ id: 800, monsterIds: [71, 72], getAp: 4 }]);
  const area = parseEncounterAreas(
    "id,encount_area_grid_number,foot01_monster_set,foot02_monster_set\n9,4,30,30\n",
  )[0];
  assert.ok(area);
  assert.equal(area.id, 9);
  assert.equal(area.gridNumber, 4);
  assert.equal(area.feet.length, 32);
  assert.deepEqual(area.feet.slice(0, 3), [
    { foot: 1, monsterSetId: 30 },
    { foot: 2, monsterSetId: 30 },
    { foot: 3, monsterSetId: 0 },
  ]);
  assert.deepEqual(
    parseEncounterAreaGrids(
      "id,grid_width,grid_height,base_number,x_start_point,y_start_point\n4,8,6,100,2,3\n",
    ),
    [{ id: 4, width: 8, height: 6, baseNumber: 100, xStartPoint: 2, yStartPoint: 3 }],
  );
});

void test("monster rewards accept aliases and party ABP uses frequency then smallest value", () => {
  const rewards = parseMonsterRewards(
    "id,mes_id_name,boss,experience,gold\n71,MONSTER_TEST_A,0,12,8\n",
  );
  assert.deepEqual(rewards.get(71), { exp: 12, gil: 8, abp: null });
  assert.deepEqual(parseMonsterResources("id,mes_id_name,boss\n72,MONSTER_TEST_B,1\n"), [
    { id: 72, nameKey: "MONSTER_TEST_B", boss: true },
  ]);
  const parties = parseMonsterParties("id,monster1,get_ap\n1,71,4\n2,71,4\n3,71,2\n4,72,0\n");
  const merged = mergePartyRewards(rewards, parties);
  assert.deepEqual(merged.get(71), { exp: 12, gil: 8, abp: 4 });
  assert.deepEqual(merged.get(72), { exp: null, gil: null, abp: 0 });
});

void test("fixture paths contain only the fabricated FF1 tree", () => {
  assert.ok(FIXTURE_FILES.endsWith(join("ff1", "export")));
});
