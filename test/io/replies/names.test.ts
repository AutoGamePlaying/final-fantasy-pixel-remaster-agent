import assert from "node:assert/strict";
import test from "node:test";
import { parseAchievements } from "../../../src/io/replies/achievements.ts";
import { parseBattleMenu } from "../../../src/io/replies/battlemenu.ts";
import { parseBestiary } from "../../../src/io/replies/bestiary.ts";
import { parseBlueMagic } from "../../../src/io/replies/bluemagic.ts";
import { parseCollision } from "../../../src/io/replies/collision.ts";
import { parseConfig } from "../../../src/io/replies/config.ts";
import { parseEncounters } from "../../../src/io/replies/encounters.ts";
import { parseEntities } from "../../../src/io/replies/entities.ts";
import { parseGameover } from "../../../src/io/replies/gameover.ts";
import { parseItems } from "../../../src/io/replies/items.ts";
import { parseMenu } from "../../../src/io/replies/menu.ts";
import { parseMonsters } from "../../../src/io/replies/monsters.ts";
import { parsePos } from "../../../src/io/replies/pos.ts";
import { parseSample } from "../../../src/io/replies/sample.ts";
import { parseShop } from "../../../src/io/replies/shop.ts";
import { parseTextInput } from "../../../src/io/replies/textinput.ts";
import { parseVehicles } from "../../../src/io/replies/vehicles.ts";

function first<T>(items: readonly T[] | null): T {
  assert.ok(items);
  const item = items[0];
  assert.ok(item);
  return item;
}

function required<T>(value: T | null | undefined): T {
  assert.ok(value);
  return value;
}

void test("send replies hand out names without icon tags", () => {
  const pos = parsePos({ ok: true, pos: { areaText: "<IC_A>测试村", state: "Player" } });
  assert.equal(pos.areaText, "测试村");
  assert.equal(pos.state, "Player");

  const collision = parseCollision({
    ok: true,
    collision: {
      name: "<IC_B>测试碰撞",
      layers: [{ name: "<IC_C>Ground", rows: ["0000"] }],
    },
  });
  assert.equal(collision.name, "测试碰撞");
  assert.equal(collision.layers[0]?.name, "Ground");

  const entities = parseEntities({
    ok: true,
    entities: {
      entities: [{ kind: "TresureBox", name: "<IC_D>测试宝箱", contentName: "<IC_E>测试剑" }],
    },
  });
  const chest = entities.entities[0];
  assert.ok(chest);
  assert.equal(chest.name, "测试宝箱");
  assert.equal(chest.contentName, "测试剑");
  assert.equal(chest.kind, "TresureBox");
});

void test("query replies hand out names without icon tags", () => {
  const items = parseItems({
    ok: true,
    items: { normal: [{ name: "<IC_A>测试药", count: 1 }], important: [] },
  });
  assert.equal(items.normal[0]?.name, "测试药");

  const bestiary = parseBestiary({ ok: true, bestiary: [{ name: "<IC_B>木桩怪" }] });
  assert.equal(bestiary[0]?.name, "木桩怪");

  const encounters = parseEncounters({
    ok: true,
    encounters: {
      parties: [{ id: 1, rate: 1, monsters: [{ name: "<IC_C>测试鸟", book: 1 }] }],
    },
  });
  assert.equal(encounters.parties[0]?.monsters[0]?.name, "测试鸟");

  const magic = parseBlueMagic({
    ok: true,
    bluemagic: {
      learned: [{ id: 1, name: "<IC_D>测试青魔法" }],
      all: [{ id: 1, name: "<IC_E>测试青魔法", learnedBy: "<IC_F>怪物施放" }],
    },
  });
  assert.equal(first(required(magic.learned)).name, "测试青魔法");
  const all = first(magic.all);
  assert.equal(all.name, "测试青魔法");
  assert.equal(all.learnedBy, "怪物施放");

  const vehicles = parseVehicles({
    ok: true,
    vehicles: { list: [{ id: 1, typeName: "<IC_G>Ship" }] },
  });
  assert.equal(first(vehicles.list).typeName, "Ship");
});

void test("battlemenu and menu hand out every name without icon tags", () => {
  const battlemenu = parseBattleMenu({
    ok: true,
    battlemenu: {
      actor: "<IC_A>角色甲",
      ability: "<IC_B>测试魔法",
      commands: [{ name: "<IC_C>攻击", id: 1, enabled: true }],
      items: [{ id: 2, name: "<IC_D>测试药", count: 1 }],
      abilities: [{ id: 3, name: "<IC_E>测试魔法", mp: 4 }],
      shown: [{ id: 3, name: "<IC_F>测试魔法", mp: 4, focus: true }],
      players: [{ name: "<IC_G>角色甲", hp: 10 }],
      enemies: [{ name: "<IC_H>测试首领", hp: 20 }],
    },
  });
  assert.equal(battlemenu.actor, "角色甲");
  assert.equal(battlemenu.ability, "测试魔法");
  assert.equal(first(battlemenu.commands).name, "攻击");
  assert.equal(first(battlemenu.items).name, "测试药");
  assert.equal(first(battlemenu.abilities).name, "测试魔法");
  assert.equal(first(battlemenu.shown).name, "测试魔法");
  assert.equal(first(battlemenu.players).name, "角色甲");
  assert.equal(first(battlemenu.enemies).name, "测试首领");

  const menu = parseMenu({
    ok: true,
    menu: {
      commands: [{ id: "Item", name: "<IC_I>道具", enabled: true }],
      item: {
        selected: "<IC_J>测试药",
        rows: [{ name: "<IC_K>测试药", count: 1 }],
        targets: [{ name: "<IC_L>角色甲" }],
      },
      magic: {
        character: "<IC_M>角色甲",
        commands: [{ name: "<IC_N>白魔法" }],
        abilities: [{ name: "<IC_O>测试魔法" }],
        targets: [{ name: "<IC_P>角色甲" }],
      },
      equipment: {
        slot: "<IC_Q>Weapon",
        slots: [{ slot: "<IC_R>Head", item: "<IC_S>测试剑" }],
      },
      job: {
        character: "<IC_T>角色甲",
        targets: ["<IC_U>测试职业"],
        jobs: [{ name: "<IC_V>测试职业" }],
        popup: {
          job: "<IC_W>测试职业",
          confirm: "<IC_X>确定",
          commands: [{ name: "<IC_Y>是" }],
        },
      },
    },
  });
  assert.equal(first(menu.commands).name, "道具");
  const item = required(menu.item);
  assert.equal(item.selected, "测试药");
  assert.equal(first(item.rows).name, "测试药");
  assert.equal(first(item.targets).name, "角色甲");
  const magicWindow = required(menu.magic);
  assert.equal(magicWindow.character, "角色甲");
  assert.equal(first(magicWindow.commands).name, "白魔法");
  assert.equal(first(magicWindow.abilities).name, "测试魔法");
  const equipment = required(menu.equipment);
  assert.equal(equipment.slot, "Weapon");
  const slot = first(equipment.slots);
  assert.equal(slot.slot, "Head");
  assert.equal(slot.item, "测试剑");
  const jobWindow = required(menu.job);
  assert.equal(jobWindow.character, "角色甲");
  assert.deepEqual(jobWindow.targets, ["测试职业"]);
  assert.equal(first(jobWindow.jobs).name, "测试职业");
  const popup = required(jobWindow.popup);
  assert.equal(popup.job, "测试职业");
  assert.equal(popup.confirm, "确定");
  assert.equal(first(popup.commands).name, "是");
});

void test("sample hands out character, job, spell and unit names without tags", () => {
  const sample = parseSample({
    ok: true,
    sample: {
      scene: { name: "<IC_A>测试场景" },
      user: { areaText: "<IC_B>测试村", locationText: "<IC_C>广场" },
      party: [
        {
          name: "<IC_D>角色甲",
          jobName: "<IC_E>测试职业",
          abilities: [{ name: "<IC_F>测试魔法", mp: 4 }],
        },
      ],
      dialog: { speaker: "<IC_G>角色乙" },
      battle: {
        players: [{ name: "<IC_H>角色甲" }],
        enemies: [{ name: "<IC_I>测试首领" }],
      },
    },
  });
  assert.equal(required(sample.scene).name, "测试场景");
  const user = required(sample.user);
  assert.equal(user.areaText, "测试村");
  assert.equal(user.locationText, "广场");
  const partyMember = first(sample.party);
  assert.equal(partyMember.name, "角色甲");
  assert.equal(partyMember.jobName, "测试职业");
  assert.equal(first(required(partyMember.abilities)).name, "测试魔法");
  assert.equal(required(sample.dialog).speaker, "角色乙");
  const battle = required(sample.battle);
  assert.equal(first(battle.players).name, "角色甲");
  assert.equal(first(battle.enemies).name, "测试首领");
});

void test("achievement, shop, monster, input and prompt names lose their tags", () => {
  const achievements = parseAchievements({
    ok: true,
    achievements: {
      defs: [{ id: 1, typeName: "<IC_A>成就类型" }],
      account: [{ name: "<IC_B>成就名" }],
      save: {
        treasure: [{ name: "<IC_C>测试村" }],
        members: [{ name: "<IC_D>角色甲" }],
      },
      bestiary: {
        entries: [{ name: "<IC_E>木桩怪" }],
        areas: { "7": "<IC_F>测试村" },
      },
    },
  });
  assert.equal(first(achievements.defs).typeName, "成就类型");
  assert.equal(first(required(achievements.account)).name, "成就名");
  const save = required(achievements.save);
  assert.equal(first(required(save.treasure)).name, "测试村");
  assert.equal(first(required(save.members)).name, "角色甲");
  const bestiary = required(achievements.bestiary);
  assert.equal(first(bestiary.entries).name, "木桩怪");
  assert.equal(bestiary.areas["7"], "测试村");

  const shop = parseShop({
    ok: true,
    shop: {
      products: [{ name: "<IC_G>测试剑", id: 1 }],
      party: [{ name: "<IC_H>角色甲" }],
      rows: [{ name: "<IC_I>测试剑", price: "500" }],
    },
  });
  assert.equal(first(shop.products).name, "测试剑");
  assert.equal(first(shop.party).name, "角色甲");
  assert.equal(first(required(shop.rows)).name, "测试剑");

  const monsters = parseMonsters({
    ok: true,
    monsters: [
      {
        name: "<IC_J>木桩怪",
        attributes: [{ id: 1, name: "<IC_K>对冰属性抵抗力低" }],
        conditions: ["<IC_L>毒"],
        drops: ["<IC_M>测试药"],
        steals: ["<IC_N>测试剑"],
      },
    ],
  });
  const monster = first(monsters);
  assert.equal(monster.name, "木桩怪");
  assert.equal(first(monster.attributes).name, "对冰属性抵抗力低");
  assert.deepEqual(monster.conditions, ["毒"]);
  assert.deepEqual(monster.drops, ["测试药"]);
  assert.deepEqual(monster.steals, ["测试剑"]);

  const input = parseTextInput({
    ok: true,
    textinput: { fields: [{ name: "<IC_O>测试输入框", text: "角色甲" }] },
  });
  assert.equal(first(input.fields).name, "测试输入框");

  const gameover = parseGameover({
    ok: true,
    gameover: {
      open: true,
      autosave: { map: "<IC_P>测试村 1 层", label: "<IC_Q>自动保存", time: "1:00" },
    },
  });
  const autosave = required(gameover.autosave);
  assert.equal(autosave.map, "测试村 1 层");
  assert.equal(autosave.label, "自动保存");
});

void test("config keeps its button label without icon tags", () => {
  const config = parseConfig({
    ok: true,
    config: { battleModeButtonName: "<IC_A>right" },
  });
  assert.ok(config);
  assert.equal(config.battleModeButtonName, "right");
});
