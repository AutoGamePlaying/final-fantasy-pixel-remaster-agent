import assert from "node:assert/strict";
import test from "node:test";
import type { GameData, NpcDoorOpener } from "../../../src/data/index.ts";
import type { Fields, Reply } from "../../../src/io/index.ts";
import { interactAt } from "../../../src/skills/interact/index.ts";
import { navigate } from "../../../src/skills/move/index.ts";
import { FakeWalkIO } from "../../fixtures/skills/move/fake-walk-io.ts";
import { makeMap, moveGameData } from "../../fixtures/skills/move/maps.ts";
import { buildIndexes } from "../../../src/data/query/indexes.ts";
import type { StaticTables } from "../../../src/data/query/static.ts";

const EMPTY_STATIC: StaticTables = {
  encounters: [],
  items: [],
  magic: [],
  maps: [],
  monsters: [],
  shops: [],
  treasures: [],
};

/**
 * Self-authored fake IO with directional turning, counter relay talk, dialog/choice state,
 * and treasure flags for testing NPC-scripted door opening without touching real game data.
 */
class NpcDoorFakeIO extends FakeWalkIO {
  dir = "Down";
  chestOpened = false;
  treasureFlagId = 50;
  onConfirmAt: ((cell: readonly [number, number], dir: string, io: NpcDoorFakeIO) => void) | null =
    null;
  onChoiceConfirm: ((index: number, io: NpcDoorFakeIO) => void) | null = null;
  storyPagesAfterChoice = 1;
  private remainingPostChoicePages = 0;

  override send(op: string, fields: Fields = {}): Promise<Reply> {
    if (op === "pos") {
      return super.send(op, fields).then((reply) => {
        const pos = reply.pos;
        if (typeof pos === "object" && pos !== null) {
          return { ...reply, pos: { ...(pos as Record<string, unknown>), dir: this.dir } };
        }
        return reply;
      });
    }
    if (op === "keys") {
      const keys = Array.isArray(fields.keys)
        ? fields.keys.filter((key): key is string => typeof key === "string")
        : [];
      for (const key of keys) {
        const name = key.split(":")[0] ?? key;
        if (this.choiceOpen) {
          if (name === "Down") {
            const current = this.choiceCursor ?? 0;
            this.choiceCursor = Math.min(this.choiceOptions.length - 1, current + 1);
          } else if (name === "Up") {
            const current = this.choiceCursor ?? 0;
            this.choiceCursor = Math.max(0, current - 1);
          } else if (name === "Enter") {
            const picked = this.choiceCursor ?? 0;
            this.choiceOpen = false;
            this.remainingPostChoicePages = this.storyPagesAfterChoice;
            this.onChoiceConfirm?.(picked, this);
          }
          continue;
        }
        if (name === "Up" || name === "Down" || name === "Left" || name === "Right") {
          this.dir = name;
        } else if (name === "Enter") {
          this.onConfirmAt?.([this.cell[0], this.cell[1]], this.dir, this);
        }
      }
      return super.send(op, fields);
    }
    if (op === "story") {
      if (this.choiceOpen) {
        return Promise.resolve({ ok: true, pages: 0, stop: "choice" });
      }
      if (this.remainingPostChoicePages > 0) {
        this.remainingPostChoicePages -= 1;
        this.dialog = false;
        this.state = "Player";
        return Promise.resolve({ ok: true, pages: 1, stop: "free" });
      }
      if (this.dialog) {
        this.dialog = false;
        this.state = "Player";
        return Promise.resolve({ ok: true, pages: 1, stop: "free" });
      }
      return Promise.resolve({ ok: true, pages: 0, stop: "free" });
    }
    return super.send(op, fields);
  }

  override query(query: string, fields: Fields = {}): Promise<Reply> {
    if (query === "treasureflags") {
      return Promise.resolve({
        treasureflags: {
          ready: true,
          flags: { [String(this.treasureFlagId)]: this.chestOpened },
        },
      });
    }
    return super.query(query, fields);
  }
}

/**
 * Self-authored 8x6 room mirroring an alcove behind two solid counter gates at (4,3)/(4,4)
 * and an NPC at (2,1) behind a RelayInteraction counter at (2,2):
 *
 *   y=0: 11111111
 *   y=1: 10000001   NPC at (2,1), inner goal at (6,1)
 *   y=2: 11111001   Counter wall (1..4,2); RelayInteraction at (2,2)
 *   y=3: 10000001   Alcove (1..3,3); solid door #40 at (4,3)
 *   y=4: 10000001   Alcove (1..3,4); solid door #41 at (4,4)
 *   y=5: 11111111
 */
const ALCOVE_ROWS = ["11111111", "10000001", "11111001", "10000001", "10000001", "11111111"];

function alcoveGameData(openers: readonly NpcDoorOpener[]): GameData {
  const map = makeMap(200, {
    width: 8,
    height: 6,
    solids: [
      {
        entityId: 40,
        cell: [4, 3],
        name: "测试柜台门上",
        objectType: 5,
        scriptId: 0,
        file: "entity_default.json",
        layer: "entity_default",
      },
      {
        entityId: 41,
        cell: [4, 4],
        name: "测试柜台门下",
        objectType: 5,
        scriptId: 0,
        file: "entity_default.json",
        layer: "entity_default",
      },
    ],
    chests: [
      {
        cell: [6, 1],
        name: "测试宝箱",
        file: "entity_default.json",
        entityId: 60,
        flagId: 50,
        content: "测试药水",
        contentId: 1,
        count: 1,
        hidden: false,
      },
    ],
  });
  return buildIndexes(
    "ff5",
    { maps: [map], items: [], summary: { game: "ff5", maps: 1 } },
    EMPTY_STATIC,
    new Map(),
    new Map(),
    undefined,
    openers,
  );
}

function makeOpener(
  doorEntityId: number,
  doorCell: readonly [number, number],
  doorName: string,
  choiceIndex: number | null,
  choiceCount: number | null,
): NpcDoorOpener {
  return {
    mapId: 200,
    door: { entityId: doorEntityId, cell: doorCell, name: doorName },
    npc: {
      entityId: 8,
      cell: [2, 1],
      name: "测试柜台员",
      file: "entity_default.json",
      acceptActionDirection: 15,
    },
    scriptId: 901,
    scriptName: "sc_npc_test_gate",
    choiceIndex,
    choiceCount,
    setsFlags: [{ flag: "ScenarioFlag3", index: 1 }],
  };
}

function setupAlcoveIO(): NpcDoorFakeIO {
  const io = new NpcDoorFakeIO();
  io.mapId = 200;
  io.cell = [2, 4];
  io.layers = [{ name: "GroundCollision", rows: [...ALCOVE_ROWS] }];
  io.entities = [
    { id: 8, active: true, kind: "Npc", name: "测试柜台员", cell: [2, 1] },
    { id: 9, active: true, kind: "RelayInteraction", name: "RelayInteraction", cell: [2, 2] },
    { id: 40, active: true, kind: "DefaultEntity", name: "测试柜台门上", cell: [4, 3] },
    { id: 41, active: true, kind: "DefaultEntity", name: "测试柜台门下", cell: [4, 4] },
    { id: 60, active: true, kind: "TreasureBox", name: "测试宝箱", cell: [6, 1], opened: false },
  ];
  return io;
}

void test("被 NPC 脚本门挡住时，隔柜台找 NPC 对话并按数据选选项，然后重新规划到达目标", async () => {
  const data = alcoveGameData([
    makeOpener(40, [4, 3], "测试柜台门上", 0, 2),
    makeOpener(41, [4, 4], "测试柜台门下", 0, 2),
  ]);
  const io = setupAlcoveIO();
  const confirms: { cell: readonly [number, number]; dir: string }[] = [];
  const chosenIndices: number[] = [];
  io.onConfirmAt = (cell, dir, fake) => {
    confirms.push({ cell, dir });
    if (cell[0] === 2 && cell[1] === 3 && dir === "Up") {
      fake.state = "Message";
      fake.dialog = true;
      fake.dialogLines = ["请问要进去吗？"];
      fake.choiceOpen = true;
      fake.choiceOptions = ["继续", "离开"];
      fake.choiceCursor = 0;
    }
  };
  io.onChoiceConfirm = (index, fake) => {
    chosenIndices.push(index);
    if (index === 0) {
      fake.entities = fake.entities.map((entity) =>
        entity.id === 40 || entity.id === 41 ? { ...entity, active: false } : entity,
      );
      fake.dialog = true;
      fake.dialogLines = ["请进。"];
    }
  };

  const logs: string[] = [];
  const result = await navigate(io, [6, 1], {
    data,
    say: (line) => {
      logs.push(line);
    },
  });

  assert.equal(result.kind, "arrived");
  assert.deepEqual(result.cell, [6, 1]);
  // Stood across RelayInteraction at (2,3) facing Up; never pressed (4,3)/(4,4) first.
  assert.deepEqual(confirms, [{ cell: [2, 3], dir: "Up" }]);
  assert.deepEqual(chosenIndices, [0]);
  const openedEvent = result.events.find((event) => event.kind === "npc-door-opened");
  assert.ok(openedEvent !== undefined);
  assert.equal(openedEvent.npc.entityId, 8);
  assert.equal(openedEvent.choiceIndex, 0);
  assert.equal(openedEvent.choiceText, "继续");
  assert.match(openedEvent.detail, /测试柜台门.*测试柜台员.*第 0 项「继续」/u);
  assert.ok(
    logs.some((line) => /测试柜台门.*测试柜台员.*第 0 项「继续」/u.test(line)),
    "say 日志应写清门、NPC、选项号和选项文字",
  );
});

void test("数据选项号为 null 且对话无选项时，对话开门后重新规划到达", async () => {
  const data = alcoveGameData([
    makeOpener(40, [4, 3], "测试柜台门上", null, null),
    makeOpener(41, [4, 4], "测试柜台门下", null, null),
  ]);
  const io = setupAlcoveIO();
  io.onConfirmAt = (cell, dir, fake) => {
    if (cell[0] === 2 && cell[1] === 3 && dir === "Up") {
      fake.state = "Message";
      fake.dialog = true;
      fake.dialogLines = ["这就开门。"];
      fake.entities = fake.entities.map((entity) =>
        entity.id === 40 || entity.id === 41 ? { ...entity, active: false } : entity,
      );
    }
  };

  const result = await navigate(io, [6, 1], { data });

  assert.equal(result.kind, "arrived");
  assert.deepEqual(result.cell, [6, 1]);
  const openedEvent = result.events.find((event) => event.kind === "npc-door-opened");
  assert.ok(openedEvent !== undefined);
  assert.equal(openedEvent.choiceIndex, null);
});

void test("选项号是 null 却出现选项时，不选并停下报 choice", async () => {
  const data = alcoveGameData([
    makeOpener(40, [4, 3], "测试柜台门上", null, null),
    makeOpener(41, [4, 4], "测试柜台门下", null, null),
  ]);
  const io = setupAlcoveIO();
  let picked = false;
  io.onConfirmAt = (cell, dir, fake) => {
    if (cell[0] === 2 && cell[1] === 3 && dir === "Up") {
      fake.state = "Message";
      fake.dialog = true;
      fake.choiceOpen = true;
      fake.choiceOptions = ["是", "否"];
      fake.choiceCursor = 0;
    }
  };
  io.onChoiceConfirm = () => {
    picked = true;
  };

  const result = await navigate(io, [6, 1], { data });

  assert.equal(result.kind, "interrupted");
  assert.equal(result.stop, "choice");
  assert.deepEqual(result.choice?.options, ["是", "否"]);
  assert.equal(picked, false, "不得擅自选择");
  assert.equal(io.choiceOpen, true, "选项窗口应保持打开");
});

void test("脚本选项个数和实际选项个数对不上时，不选并停下", async () => {
  const data = alcoveGameData([
    makeOpener(40, [4, 3], "测试柜台门上", 0, 2),
    makeOpener(41, [4, 4], "测试柜台门下", 0, 2),
  ]);
  const io = setupAlcoveIO();
  let picked = false;
  io.onConfirmAt = (cell, dir, fake) => {
    if (cell[0] === 2 && cell[1] === 3 && dir === "Up") {
      fake.state = "Message";
      fake.dialog = true;
      fake.choiceOpen = true;
      fake.choiceOptions = ["甲", "乙", "丙"];
      fake.choiceCursor = 0;
    }
  };
  io.onChoiceConfirm = () => {
    picked = true;
  };

  const result = await navigate(io, [6, 1], { data });

  assert.equal(result.kind, "interrupted");
  assert.equal(result.stop, "choice");
  assert.match(result.detail, /对不上/);
  assert.equal(picked, false);
  assert.equal(io.choiceOpen, true);
});

void test("每个门在一次移动里只试一次，没开也不会退回盲按柜台", async () => {
  const data = alcoveGameData([
    makeOpener(40, [4, 3], "测试柜台门上", 0, 2),
    makeOpener(41, [4, 4], "测试柜台门下", 0, 2),
  ]);
  const io = setupAlcoveIO();
  // Even if live entity names match counterCells, they must not be pressed as legacy counters.
  io.entities = io.entities.map((entity) =>
    entity.id === 40 || entity.id === 41
      ? { ...entity, kind: "Collider", name: "カウンター開閉" }
      : entity,
  );
  const confirms: { cell: readonly [number, number]; dir: string }[] = [];
  io.onConfirmAt = (cell, dir, fake) => {
    confirms.push({ cell, dir });
    if (cell[0] === 2 && cell[1] === 3 && dir === "Up") {
      fake.state = "Message";
      fake.dialog = true;
      fake.choiceOpen = true;
      fake.choiceOptions = ["继续", "离开"];
      fake.choiceCursor = 0;
    }
  };
  // Door intentionally stays active after picking choice 0.
  io.onChoiceConfirm = (_index, fake) => {
    fake.dialog = true;
  };

  const result = await navigate(io, [6, 1], { data });

  assert.equal(result.kind, "blocked");
  assert.equal(confirms.length, 1, "只对话一次，不再重复对话也不盲按柜台");
  assert.deepEqual(confirms[0], { cell: [2, 3], dir: "Up" });
});

void test("数据里没有开门 NPC 的柜台，仍走旧的站旁按柜台办法", async () => {
  const io = new FakeWalkIO();
  io.layers = [{ name: "GroundCollision", rows: ["010", "010", "010"] }];
  io.entities = [{ active: true, kind: "Collider", name: "カウンター開閉", cell: [1, 0] }];
  io.onKeys = (keys) => {
    if (keys.includes("Enter")) {
      io.layers = [{ name: "GroundCollision", rows: ["000", "010", "010"] }];
    }
  };

  const result = await navigate(io, [2, 0], { data: moveGameData() });

  assert.equal(result.kind, "arrived");
  assert.deepEqual(io.keys()[0], ["Right:60", "Enter"]);
});

void test("interactAt 开门后的宝箱动作同时保留开门选项证据和宝箱证据", async () => {
  const data = alcoveGameData([
    makeOpener(40, [4, 3], "测试柜台门上", 0, 2),
    makeOpener(41, [4, 4], "测试柜台门下", 0, 2),
  ]);
  const io = setupAlcoveIO();
  io.onConfirmAt = (cell, dir, fake) => {
    if (cell[0] === 2 && cell[1] === 3 && dir === "Up") {
      fake.state = "Message";
      fake.dialog = true;
      fake.choiceOpen = true;
      fake.choiceOptions = ["继续", "离开"];
      fake.choiceCursor = 0;
      return;
    }
    if (
      ((cell[0] === 5 && cell[1] === 1 && dir === "Right") ||
        (cell[0] === 6 && cell[1] === 2 && dir === "Up")) &&
      !fake.chestOpened
    ) {
      fake.chestOpened = true;
      fake.entities = fake.entities.map((entity) =>
        entity.id === 60 ? { ...entity, opened: true } : entity,
      );
      fake.dialog = true;
      fake.dialogLines = ["获得了测试药水。"];
    }
  };
  io.onChoiceConfirm = (index, fake) => {
    if (index === 0) {
      fake.entities = fake.entities.map((entity) =>
        entity.id === 40 || entity.id === 41 ? { ...entity, active: false } : entity,
      );
      fake.dialog = true;
    }
  };

  const acted = await interactAt(
    io,
    { kind: "chest", mapId: 200, cell: [6, 1], entityId: 60, flagId: 50, name: "测试宝箱" },
    { data },
  );

  assert.equal(acted.kind, "done");
  assert.ok(
    acted.effects.some(
      (effect) =>
        effect.kind === "choice" && /测试柜台门.*测试柜台员.*第 0 项「继续」/u.test(effect.detail),
    ),
    "交互证据应包含开门对话与选项记录",
  );
  assert.ok(
    acted.effects.some((effect) => effect.kind === "chest-flag" && effect.after === true),
    "宝箱本身证据必须来自宝箱动作",
  );
});

void test("interactAt 途中选项号为 null 却出现选项时，按 handoff choice 交给上层", async () => {
  const data = alcoveGameData([
    makeOpener(40, [4, 3], "测试柜台门上", null, null),
    makeOpener(41, [4, 4], "测试柜台门下", null, null),
  ]);
  const io = setupAlcoveIO();
  io.onConfirmAt = (cell, dir, fake) => {
    if (cell[0] === 2 && cell[1] === 3 && dir === "Up") {
      fake.state = "Message";
      fake.dialog = true;
      fake.choiceOpen = true;
      fake.choiceOptions = ["是", "否"];
      fake.choiceCursor = 0;
    }
  };

  const acted = await interactAt(
    io,
    { kind: "chest", mapId: 200, cell: [6, 1], entityId: 60, flagId: 50, name: "测试宝箱" },
    { data },
  );

  assert.equal(acted.kind, "handoff");
  assert.equal(acted.reason, "choice");
  assert.equal(acted.scene.kind, "choice");
  assert.deepEqual(acted.scene.choice.options, ["是", "否"]);
});
