import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import { test } from "node:test";
import { parseAchievements } from "../../../src/io/replies/achievements.ts";
import { parseBattleMenu } from "../../../src/io/replies/battlemenu.ts";
import { parseBestiary } from "../../../src/io/replies/bestiary.ts";
import { parseBlueMagic } from "../../../src/io/replies/bluemagic.ts";
import { parseConfig } from "../../../src/io/replies/config.ts";
import { parseEncounters } from "../../../src/io/replies/encounters.ts";
import { parseEntities } from "../../../src/io/replies/entities.ts";
import { parseGameover } from "../../../src/io/replies/gameover.ts";
import { parseItems } from "../../../src/io/replies/items.ts";
import { parseMenu } from "../../../src/io/replies/menu.ts";
import { parseMonsters } from "../../../src/io/replies/monsters.ts";
import { parseSample } from "../../../src/io/replies/sample.ts";
import { parseSaveUi } from "../../../src/io/replies/saveui.ts";
import { parseShop } from "../../../src/io/replies/shop.ts";
import { parseScenarioFlags } from "../../../src/io/replies/scenarioflags.ts";
import { parseTextInput } from "../../../src/io/replies/textinput.ts";
import { parseTreasureFlags } from "../../../src/io/replies/treasureflags.ts";
import { parseVehicles } from "../../../src/io/replies/vehicles.ts";

interface QueryFixture {
  readonly full: Readonly<Record<string, unknown>>;
  readonly missing: Readonly<Record<string, unknown>>;
}

const fixture = JSON.parse(
  await readFile(
    join(import.meta.dirname, "..", "..", "fixtures", "io", "replies", "query.json"),
    "utf8",
  ),
) as QueryFixture;

function full(name: string): unknown {
  return fixture.full[name];
}

function missing(name: string): unknown {
  return fixture.missing[name];
}

void test("sample keeps the scene, user, party, dialog, choice, battle and timer", () => {
  const sample = parseSample(full("sample"));
  assert.ok(sample.scene);
  assert.equal(sample.scene.name, "测试场景");
  assert.equal(sample.scene.state, "Player");
  assert.ok(sample.user);
  assert.equal(sample.user.mapId, 101);
  assert.equal(sample.user.areaId, 7);
  assert.equal(sample.user.area, "MSG_MAP_NAME_TEST");
  assert.equal(sample.user.areaText, "测试村");
  assert.equal(sample.user.gil, 1234);
  assert.equal(sample.user.saves, 4);
  assert.equal(sample.party.length, 2);
  const first = sample.party[0];
  assert.ok(first);
  assert.equal(first.name, "角色甲");
  assert.equal(first.hp, 80);
  assert.deepEqual(first.status, ["毒"]);
  assert.deepEqual(first.abilities, [{ name: "测试魔法", type: 1, mp: 4 }]);
  assert.ok(sample.field);
  assert.deepEqual(sample.field.cell, [12, 8]);
  assert.equal(sample.field.moveState, "Walk");
  assert.ok(sample.dialog);
  assert.equal(sample.dialog.speaker, "角色乙");
  assert.deepEqual(sample.dialog.lines, ["测试台词一", "测试台词二"]);
  assert.ok(sample.choice);
  assert.deepEqual(sample.choice.select, {
    open: true,
    options: ["是", "否"],
    labels: ["是", "否"],
    cursor: 0,
  });
  assert.ok(sample.battle);
  assert.equal(sample.battle.active, true);
  assert.equal(sample.battle.atb, "wait");
  const enemy = sample.battle.enemies?.[0];
  assert.ok(enemy);
  assert.equal(enemy.name, "木桩怪");
  assert.equal(enemy.book, 12);
  const player = sample.battle.players?.[0];
  assert.ok(player);
  assert.equal(player.name, "角色甲");
  assert.deepEqual(sample.timer, { active: true, seconds: 71.5, paused: true });
  assert.ok(sample.gameover);
  assert.equal(sample.gameover.open, false);
});

void test("sample missing sections are null or empty", () => {
  const sample = parseSample(missing("sample"));
  assert.equal(sample.scene, null);
  assert.equal(sample.user, null);
  assert.equal(sample.field, null);
  assert.equal(sample.dialog, null);
  assert.equal(sample.choice, null);
  assert.equal(sample.battle, null);
  assert.equal(sample.timer, null);
  assert.equal(sample.gameover, null);
  assert.deepEqual(sample.party, []);
});

void test("sample user area is a message key, never a numeric area id", () => {
  const sample = parseSample({
    ok: true,
    sample: { user: { areaId: 17, area: "MSG_MAP_NAME_18" } },
  });
  const user = sample.user;
  assert.ok(user);
  assert.equal(user.areaId, 17);
  assert.equal(user.area, "MSG_MAP_NAME_18");
  assert.equal(parseSample({ ok: true, sample: { user: { area: null } } }).user?.area, null);
  assert.throws(
    () => parseSample({ ok: true, sample: { user: { area: 17 } } }),
    /查快照失败:sample\.user\.area 不是字符串/,
  );
});

void test("sample party abilities is null when the bridge did not send the list", () => {
  const sample = parseSample({
    ok: true,
    sample: { party: [{ name: "角色甲", jobName: "测试职业" }] },
  });
  const member = sample.party[0];
  assert.ok(member);
  assert.equal(member.abilities, null);

  const empty = parseSample({
    ok: true,
    sample: { party: [{ name: "角色甲", abilities: [] }] },
  });
  assert.deepEqual(empty.party[0]?.abilities, []);
});

void test("items keep normal and important counts", () => {
  const items = parseItems(full("items"));
  assert.deepEqual(items.normal, [
    { name: "测试药", count: 3 },
    { name: "测试剑", count: 1 },
  ]);
  assert.deepEqual(items.important, [{ name: "测试钥", count: 1 }]);
  assert.deepEqual(parseItems(missing("items")), { normal: [], important: [] });
});

void test("battlemenu keeps the command, ability, item and target windows", () => {
  const menu = parseBattleMenu(full("battlemenu"));
  assert.equal(menu.battle, true);
  assert.equal(menu.menuState, "CommandSelecting");
  assert.equal(menu.actor, "角色甲");
  assert.deepEqual(menu.commands[0], { name: "攻击", id: 1, enabled: true });
  const defence = menu.commands[1];
  assert.ok(defence);
  assert.equal(defence.enabled, false);
  assert.deepEqual(menu.target, { state: "Enemys", cursor: 1 });
  assert.equal(menu.itemState, "UseSelect");
  assert.deepEqual(menu.items[0], { id: 77, name: "测试药", count: 3 });
  assert.deepEqual(menu.abilities[0], { name: "测试魔法", id: 301, mp: 4 });
  assert.equal(menu.ability, "测试魔法");
  const shown = menu.shown[0];
  assert.ok(shown);
  assert.equal(shown.focus, true);
  const player = menu.players?.[0];
  assert.ok(player);
  assert.equal(player.name, "角色甲");
  const enemy = menu.enemies?.[0];
  assert.ok(enemy);
  assert.equal(enemy.book, 12);
  assert.equal(menu.notEscape, false);
  assert.equal(menu.boss, false);
  const empty = parseBattleMenu(missing("battlemenu"));
  assert.equal(empty.battle, false);
  assert.deepEqual(empty.commands, []);
});

void test("encounters keep the current set, regions and whole-map union", () => {
  const table = parseEncounters(full("encounters"));
  assert.equal(table.monsterSet, 3);
  assert.deepEqual(table.parties, [
    { id: 21, rate: 250, notEscape: false, monsters: [{ name: "木桩怪", book: 12 }] },
  ]);
  assert.ok(table.region);
  assert.equal(table.region.grid, 5);
  assert.equal(table.region.current, true);
  const regionParty = table.region.parties[0];
  assert.ok(regionParty);
  assert.deepEqual(regionParty.monsters, [{ name: "测试鸟", book: 13 }]);
  assert.equal(table.regions.length, 1);
  assert.equal(table.enabled, true);
  assert.deepEqual(table.vehicle, { id: 4, encounter: false });
  assert.ok(table.map);
  assert.equal(table.map.scope, "area");
  assert.deepEqual(table.map.grids, [5]);
  assert.deepEqual(table.map.setIds, [8, 9]);
  assert.equal(table.map.error, null);
  const empty = parseEncounters(missing("encounters"));
  assert.deepEqual(empty.parties, []);
  assert.equal(empty.map, null);
});

void test("bestiary keeps the row ids and display group", () => {
  const rows = parseBestiary(full("bestiary"));
  assert.equal(rows.length, 1);
  assert.deepEqual(rows[0], {
    id: 3,
    monster: 201,
    name: "木桩怪",
    scenario: 1,
    display: 1,
    habitat: 7,
    group: 12,
    groupType: 1,
  });
  assert.deepEqual(parseBestiary(missing("bestiary")), []);
});

void test("achievements keep defs, account, save and bestiary progress", () => {
  const data = parseAchievements(full("achievements"));
  const definition = data.defs?.[0];
  assert.ok(definition);
  assert.equal(definition.api, "test_api_10");
  assert.ok(data.account);
  const account = data.account[0];
  assert.ok(account);
  assert.equal(account.current, 4);
  assert.ok(data.save);
  assert.equal(data.save.playTime, 3600);
  assert.equal(data.save.saveCount, 4);
  assert.equal(data.save.totalGil, 5678);
  assert.deepEqual(data.save.treasure, [{ area: 7, name: "测试村", type: 1, total: 2, open: 1 }]);
  assert.ok(data.save.members);
  const member = data.save.members[0];
  assert.ok(member);
  assert.deepEqual(member.jobs, [{ id: 1, level: 12, mastered: false }]);
  assert.deepEqual(data.save.flags, { "5": [1, 0, null, 0] });
  assert.ok(data.bestiary);
  const bestiary = data.bestiary.entries[0];
  assert.ok(bestiary);
  assert.equal(bestiary.number, 12);
  assert.deepEqual(data.bestiary.areas, { "7": "测试村" });
  const empty = parseAchievements(missing("achievements"));
  assert.equal(empty.defs, null);
  assert.equal(empty.save, null);
  assert.equal(empty.treasure, null);
  assert.equal(empty.bestiary, null);
});

void test("treasureflags turn flag keys into numbers and keep null flags", () => {
  const flags = parseTreasureFlags(full("treasureflags"));
  assert.equal(flags.ready, true);
  assert.equal(flags.total, 3);
  assert.equal(flags.flags.get(12), true);
  assert.equal(flags.flags.get(13), false);
  assert.equal(flags.flags.get(14), null);
  // 11-24 live: a successful reply has no `ready`; only an unready one writes `{ready:false}`.
  assert.equal(parseTreasureFlags({ ok: true, treasureflags: { ready: false } }).ready, false);
  const empty = parseTreasureFlags(missing("treasureflags"));
  assert.equal(empty.ready, false);
  assert.equal(empty.flags.size, 0);
  assert.equal(empty.total, 0);
});

void test("scenarioflags keeps the 0/1 table, banks and Calc variables", () => {
  const scenario = parseScenarioFlags(full("scenarioflags"));
  assert.equal(scenario.ready, true);
  assert.equal(scenario.total, 3);
  assert.equal(scenario.variableTotal, 2);
  assert.equal(scenario.flags["ScenarioFlag1[0]"], 1);
  assert.equal(scenario.flags["ScenarioFlag1[1]"], 0);
  assert.equal(scenario.flags["ScenarioFlag4[233]"], 1);
  assert.deepEqual(scenario.banks, {
    ScenarioFlag1: [0],
    ScenarioFlag2: [],
    ScenarioFlag3: [],
    ScenarioFlag4: [233],
  });
  assert.equal(scenario.variables["ScenarioVariable[0]"], 3);
  assert.equal(scenario.variables["AreaLocalVariable[2]"], 5);
  const empty = parseScenarioFlags(missing("scenarioflags"));
  assert.equal(empty.ready, false);
  assert.deepEqual(empty.flags, {});
  assert.deepEqual(empty.banks, {});
  assert.deepEqual(empty.variables, {});
  assert.equal(empty.total, 0);
  assert.equal(empty.variableTotal, 0);
  assert.throws(
    () => parseScenarioFlags({ ok: false, error: "未知的 op:scenarioflags" }),
    /查剧情旗标失败:未知的 op:scenarioflags/,
  );
});

void test("vehicles keep the parked map, cell and riding state", () => {
  const vehicles = parseVehicles(full("vehicles"));
  assert.equal(vehicles.ready, true);
  assert.equal(vehicles.list.length, 2);
  assert.deepEqual(vehicles.list[0], {
    id: 4,
    type: 2,
    typeName: "Ship",
    map: 1,
    cell: [150, 89],
    layer: 0,
    direction: 2,
    enabled: true,
    riding: false,
  });
  const chocobo = vehicles.list[1];
  assert.ok(chocobo);
  assert.equal(chocobo.typeName, "YellowChocobo");
  const empty = parseVehicles(missing("vehicles"));
  assert.equal(empty.ready, false);
  assert.deepEqual(empty.list, []);
});

void test("bluemagic keeps learned and all, with learned null when unreadable", () => {
  const magic = parseBlueMagic(full("bluemagic"));
  assert.deepEqual(magic.learned, [{ id: 392, name: "测试青魔法" }]);
  assert.deepEqual(magic.all, [{ id: 392, name: "测试青魔法", learnedBy: "怪物施放" }]);
  const empty = parseBlueMagic(missing("bluemagic"));
  assert.equal(empty.learned, null);
  assert.deepEqual(empty.all, []);
});

void test("menu keeps command, item, magic, equipment and job windows", () => {
  const menu = parseMenu(full("menu"));
  assert.equal(menu.open, true);
  assert.equal(menu.state, "Command");
  assert.deepEqual(menu.commands[0], { id: "Item", name: "道具", enabled: true });
  assert.equal(menu.partyCursor, 1);
  assert.ok(menu.item);
  assert.equal(menu.item.selected, "测试药");
  assert.deepEqual(menu.item.rows, [{ name: "测试药", count: 3 }]);
  assert.equal(menu.item.targetMode, "Single");
  assert.ok(menu.magic);
  assert.equal(menu.magic.character, "角色甲");
  assert.equal(menu.magic.abilityIndex, 2);
  assert.equal(menu.magic.abilityCursor, 0);
  assert.deepEqual(menu.magic.slotIds, [300, 301, null]);
  assert.equal(menu.magic.selectedId, 301);
  assert.ok(menu.equipment);
  const slot = menu.equipment.slots[0];
  assert.ok(slot);
  assert.equal(slot.item, "测试剑");
  assert.ok(menu.job);
  assert.equal(menu.job.gridCursor.col, 1);
  const job = menu.job.jobs[0];
  assert.ok(job);
  assert.equal(job.name, "测试职业");
  assert.ok(menu.job.popup);
  assert.equal(menu.job.popup.open, true);
  const command = menu.job.popup.commands[0];
  assert.ok(command);
  assert.equal(command.name, "是");
  const empty = parseMenu(missing("menu"));
  assert.equal(empty.open, false);
  assert.equal(empty.item, null);
});

void test("saveui keeps the display-order slot ids and the current slot", () => {
  const ui = parseSaveUi(full("saveui"));
  assert.equal(ui.open, true);
  assert.equal(ui.current, 20);
  assert.equal(ui.cursor, 2);
  assert.deepEqual(ui.slots, [21, 22, 1, 2, 20]);
  const empty = parseSaveUi(missing("saveui"));
  assert.equal(empty.open, false);
  assert.deepEqual(empty.slots, []);
});

void test("shop keeps products, equip marks, drawn rows and the trade window", () => {
  const shop = parseShop(full("shop"));
  assert.equal(shop.open, true);
  assert.equal(shop.state, "SelectProduct");
  assert.deepEqual(shop.commands, ["Buy", "Sell"]);
  assert.deepEqual(shop.products[0], { name: "测试剑", id: 88, buy: 500, type: "Weapon" });
  assert.equal(shop.listCursor, 0);
  assert.deepEqual(shop.party[0], {
    name: "角色甲",
    canEquip: true,
    up: true,
    down: false,
    equipped: false,
  });
  const rows = shop.rows;
  assert.ok(rows);
  assert.deepEqual(rows[0], {
    name: "测试剑",
    price: "500",
    have: "1",
    canSelect: true,
    focus: true,
  });
  assert.equal(shop.cursor, 0);
  assert.deepEqual(shop.trade, { count: 2, max: 9, price: 1000 });
  assert.equal(parseShop(missing("shop")).open, false);
  assert.equal(parseShop({ ok: true, shop: { open: true } }).rows, null);
  assert.deepEqual(parseShop({ ok: true, shop: { rows: [] } }).rows, []);
});

void test("textinput keeps every field and which one is focused", () => {
  const input = parseTextInput(full("textinput"));
  assert.equal(input.open, true);
  assert.deepEqual(input.fields, [{ name: "测试输入框", text: "角色甲", focused: true }]);
  assert.deepEqual(parseTextInput(missing("textinput")), { open: false, fields: [] });
});

void test("gameover keeps the prompt, cursor and autosave row", () => {
  const gameover = parseGameover(full("gameover"));
  assert.equal(gameover.open, true);
  assert.equal(gameover.prompt, "continue");
  assert.equal(gameover.cursor, 0);
  assert.deepEqual(gameover.autosave, {
    map: "测试村 1 层",
    label: "自动保存",
    time: "2026/11/22 1:00",
  });
  const empty = parseGameover(missing("gameover"));
  assert.equal(empty.open, false);
  assert.equal(empty.prompt, null);
});

void test("config keeps the raw indices, mapped ATB mode and current auto switch", () => {
  const config = parseConfig(full("config"));
  assert.ok(config);
  assert.equal(config.battleModeIndex, 0);
  assert.equal(config.battleMode, "wait");
  assert.equal(config.battleSpeedIndex, 2);
  assert.equal(config.isAutoDash, 1);
  assert.equal(config.battleModeButtonName, "right");
  assert.equal(config.battleAuto, null);
  const empty = parseConfig(missing("config"));
  assert.ok(empty);
  assert.equal(empty.battleMode, null);
});

void test("monsters keep stats, resistances, drops and steals", () => {
  const monsters = parseMonsters(full("monsters"));
  assert.equal(monsters.length, 1);
  const monster = monsters[0];
  assert.ok(monster);
  assert.equal(monster.number, 12);
  assert.equal(monster.monster, 201);
  assert.equal(monster.hp, 40);
  assert.equal(monster.boss, false);
  assert.deepEqual(monster.attributes, [{ id: 2, name: "对冰属性抵抗力低", type: 1 }]);
  assert.deepEqual(monster.conditions, ["毒"]);
  assert.deepEqual(monster.drops, ["测试药"]);
  assert.deepEqual(monster.steals, ["测试剑"]);
  assert.deepEqual(parseMonsters(missing("monsters")), []);
});

void test("a query failure is thrown with the bridge's reason", () => {
  assert.throws(() => parseSample({ ok: false, error: "桥插件忙" }), /查快照失败:桥插件忙/);
});

void test("a wrong query field type names the call and the field", () => {
  assert.throws(
    () => parseSample({ ok: true, sample: { party: "x" } }),
    /查快照失败:sample\.party 不是数组/,
  );
  assert.throws(
    () => parseItems({ ok: true, items: { normal: "x" } }),
    /查道具失败:items\.normal 不是数组/,
  );
  assert.throws(
    () => parseBattleMenu({ ok: true, battlemenu: { commands: "x" } }),
    /查战斗菜单失败:battlemenu\.commands 不是数组/,
  );
  assert.throws(
    () => parseEncounters({ ok: true, encounters: { parties: "x" } }),
    /查遇敌失败:encounters\.parties 不是数组/,
  );
  assert.throws(() => parseBestiary({ ok: true, bestiary: "x" }), /查图鉴失败:bestiary 不是数组/);
  assert.throws(
    () => parseAchievements({ ok: true, achievements: { defs: "x" } }),
    /查成就失败:achievements\.defs 不是数组/,
  );
  assert.throws(
    () => parseTreasureFlags({ ok: true, treasureflags: { flags: "x" } }),
    /查宝箱旗标失败:treasureflags\.flags 不是对象/,
  );
  assert.throws(
    () => parseScenarioFlags({ ok: true, scenarioflags: { flags: { "ScenarioFlag1[0]": "x" } } }),
    /查剧情旗标失败:scenarioflags\.flags\[ScenarioFlag1\[0\]\] 不是数字或布尔值/,
  );
  assert.throws(
    () => parseScenarioFlags({ ok: true, scenarioflags: { banks: { ScenarioFlag1: ["0"] } } }),
    /查剧情旗标失败:scenarioflags\.banks\[ScenarioFlag1\]\[0\] 不是整数/,
  );
  assert.throws(
    () => parseVehicles({ ok: true, vehicles: { list: "x" } }),
    /查交通工具失败:vehicles\.list 不是数组/,
  );
  assert.throws(
    () => parseBlueMagic({ ok: true, bluemagic: { all: "x" } }),
    /查青魔法失败:bluemagic\.all 不是数组/,
  );
  assert.throws(
    () => parseMenu({ ok: true, menu: { commands: "x" } }),
    /查菜单失败:menu\.commands 不是数组/,
  );
  assert.throws(
    () => parseSaveUi({ ok: true, saveui: { slots: "x" } }),
    /查存档列表失败:saveui\.slots 不是数组/,
  );
  assert.throws(
    () => parseShop({ ok: true, shop: { rows: "x" } }),
    /查商店失败:shop\.rows 不是数组/,
  );
  assert.throws(
    () => parseTextInput({ ok: true, textinput: { fields: "x" } }),
    /查输入框失败:textinput\.fields 不是数组/,
  );
  assert.throws(
    () => parseGameover({ ok: true, gameover: { cursor: {} } }),
    /查游戏结束失败:gameover\.cursor 不是数字/,
  );
  assert.throws(
    () => parseConfig({ ok: true, config: { battleModeIndex: {} } }),
    /查设置失败:config\.battleModeIndex 不是数字/,
  );
  assert.throws(() => parseMonsters({ ok: true, monsters: "x" }), /查怪物失败:monsters 不是数组/);
});

void test("sample keeps null abilities, section errors and a party that failed to read", () => {
  const explicitNull = parseSample({
    ok: true,
    sample: { party: [{ name: "角色甲", abilities: null }] },
  });
  assert.equal(explicitNull.party[0]?.abilities, null);

  const failed = parseSample({
    ok: true,
    sample: {
      battle: { error: "读不到战斗" },
      party: { error: "读不到队伍" },
      scene: { error: "读不到场景" },
    },
  });
  assert.equal(failed.battle, null);
  assert.deepEqual(failed.party, []);
  assert.equal(failed.scene, null);
  assert.deepEqual(failed.errors, {
    battle: "读不到战斗",
    party: "读不到队伍",
    scene: "读不到场景",
  });
});

void test("battle arrays keep null (unreadable) apart from [] (no rows)", () => {
  const sample = parseSample({
    ok: true,
    sample: { battle: { players: null, enemies: [] } },
  });
  const battle = sample.battle;
  assert.ok(battle);
  assert.equal(battle.players, null);
  assert.deepEqual(battle.enemies, []);

  const menu = parseBattleMenu({
    battlemenu: { battle: true, players: null, enemies: [] },
  });
  assert.equal(menu.players, null);
  assert.deepEqual(menu.enemies, []);
  assert.equal(menu.notEscape, null);
  assert.equal(menu.boss, null);
});

void test("achievements keep a failed master, the top-level treasure and null rows", () => {
  const data = parseAchievements({
    ok: true,
    achievements: {
      defs: null,
      account: [null, { api: "test_api_10", current: 1 }],
      save: { releasedJobs: [1, null, 2] },
      treasure: [{ area: 7, name: "测试村", type: 1, total: 4, open: null }],
    },
  });
  assert.equal(data.defs, null);
  assert.equal(data.account?.length, 1);
  assert.deepEqual(data.save?.releasedJobs, [1, 2]);
  assert.deepEqual(data.treasure, [{ area: 7, name: "测试村", type: 1, total: 4, open: null }]);

  const nullDefs = parseAchievements({ ok: true, achievements: { defs: [null] } });
  assert.deepEqual(nullDefs.defs, []);
});

void test("saveui and job targets skip the bridge's legal null rows", () => {
  const saveui = parseSaveUi({
    ok: true,
    saveui: { open: true, slots: [21, null, 20], cursor: 2 },
  });
  assert.deepEqual(saveui.slots, [21, 20]);

  const menu = parseMenu({
    ok: true,
    menu: { job: { targets: ["角色甲", null, "角色乙"] } },
  });
  const job = menu.job;
  assert.ok(job);
  assert.deepEqual(job.targets, ["角色甲", "角色乙"]);
});

void test("monsters keep unreadable attributes, conditions, drops and steals as null", () => {
  const [monster] = parseMonsters({
    ok: true,
    monsters: [{ number: 1, attributes: null, conditions: null, drops: null, steals: null }],
  });
  assert.ok(monster);
  assert.equal(monster.attributes, null);
  assert.equal(monster.conditions, null);
  assert.equal(monster.drops, null);
  assert.equal(monster.steals, null);

  const [empty] = parseMonsters({
    ok: true,
    monsters: [{ number: 1, attributes: [], conditions: [], drops: [], steals: [] }],
  });
  assert.ok(empty);
  assert.deepEqual(empty.attributes, []);
  assert.deepEqual(empty.conditions, []);
  assert.deepEqual(empty.drops, []);
  assert.deepEqual(empty.steals, []);
});

void test("gameover keeps the popup state that prompt cannot name", () => {
  const gameover = parseGameover({
    ok: true,
    gameover: { open: true, prompt: null, state: "CommandSelect", cursor: 0 },
  });
  assert.equal(gameover.open, true);
  assert.equal(gameover.prompt, null);
  assert.equal(gameover.state, "CommandSelect");
  assert.equal(gameover.cursor, 0);
});

void test("entities keep an unreadable active flag and hidden flag as null", () => {
  const entities = parseEntities({
    ok: true,
    entities: { entities: [{ kind: "TresureBox", active: null, opened: null }] },
  });
  const entity = entities.entities[0];
  assert.ok(entity);
  assert.equal(entity.active, null);
  assert.equal(entity.hidden, null);
});
