import assert from "node:assert/strict";
import test from "node:test";
import { FakeInteractIO } from "../../fixtures/skills/interact/fake-interact-io.ts";
import {
  diffActionSnapshots,
  findTargetEntity,
  hasMeaningfulEffect,
  nearbyInteractives,
  readChestState,
} from "../../../src/skills/interact/index.ts";
import type {
  ActionSnapshot,
  InteractionTarget,
  SnapshotEntity,
} from "../../../src/skills/interact/index.ts";

function snapshot(fields: Partial<ActionSnapshot> = {}): ActionSnapshot {
  return {
    position: null,
    entities: null,
    items: null,
    flags: null,
    scene: null,
    issues: [],
    ...fields,
  };
}

function entity(fields: Partial<SnapshotEntity> = {}): SnapshotEntity {
  return {
    key: "id:1",
    id: 1,
    kind: "TresureBox",
    name: "测试宝箱",
    cell: [2, 2],
    active: true,
    opened: false,
    script: null,
    isAlreadyHit: false,
    pos: [2, 2],
    ...fields,
  };
}

function target(fields: Partial<InteractionTarget> = {}): InteractionTarget {
  return { kind: "chest", mapId: 100, cell: [2, 2], entityId: 1, flagId: 12, ...fields };
}

void test("a snapshot diff separates flags, bag, entities, dialog and position", () => {
  const before = snapshot({
    flags: new Map([[12, false]]),
    items: new Map([["测试药", 1]]),
    entities: new Map([["id:1", entity()]]),
    scene: { kind: "free", state: "Player", map: 100, cell: [1, 2] },
  });
  const after = snapshot({
    flags: new Map([[12, true]]),
    items: new Map([["测试药", 3]]),
    entities: new Map([["id:1", entity({ opened: true })]]),
    scene: {
      kind: "dialog",
      state: "Event",
      map: 100,
      dialog: { speaker: "测试人物", lines: ["测试台词"], playing: false },
    },
  });

  const effects = diffActionSnapshots(before, after, { cell: [2, 2], pages: 1 });
  assert.ok(effects.some((effect) => effect.kind === "chest-flag"));
  assert.ok(effects.some((effect) => effect.kind === "item-gained" && effect.count === 2));
  assert.ok(effects.some((effect) => effect.kind === "entity-changed"));
  assert.ok(effects.some((effect) => effect.kind === "dialog"));
  assert.ok(effects.some((effect) => effect.kind === "dialog-pages" && effect.pages === 1));
  assert.equal(hasMeaningfulEffect(effects), true);
});

void test("a cell-only position change is reported but is not proof of success", () => {
  const before = snapshot({
    position: {
      map: 100,
      cell: [1, 2],
      state: "Player",
      dir: "Down",
      dialog: false,
      battle: false,
    },
  });
  const after = snapshot({
    position: {
      map: 100,
      cell: [2, 2],
      state: "Player",
      dir: "Down",
      dialog: false,
      battle: false,
    },
  });

  const effects = diffActionSnapshots(before, after, { cell: [2, 2] });

  assert.deepEqual(
    effects.map((effect) => effect.kind),
    ["position-changed"],
  );
  assert.equal(hasMeaningfulEffect(effects), false);
});

void test("an old bridge's entity opened flag is the chest fallback", async () => {
  const io = new FakeInteractIO();
  io.flagsUnsupported = true;
  io.entities = [{ id: 1, kind: "TresureBox", name: "测试宝箱", cell: [2, 2], opened: true }];

  const state = await readChestState(io, target());

  assert.equal(state.kind, "open");
  assert.equal(state.source, "entity");
});

void test("the target entity is found by game id, not by its display name", () => {
  const entities = new Map([
    ["id:1", entity({ id: 1, name: "同名", cell: [1, 1] })],
    ["id:2", entity({ key: "id:2", id: 2, name: "同名", cell: [3, 3] })],
  ]);

  const found = findTargetEntity(entities, target({ entityId: 2 }));

  assert.ok(found !== null);
  assert.equal(found.id, 2);
  assert.deepEqual(found.cell, [3, 3]);
});

void test("a nearby interactive is only a hint beside the pressed cell", () => {
  const state = snapshot({
    entities: new Map([
      ["id:1", entity({ cell: [2, 2] })],
      ["id:2", entity({ key: "id:2", id: 2, kind: "Npc", name: "旁边的人", cell: [2, 3] })],
      ["id:3", entity({ key: "id:3", id: 3, kind: "Npc", name: "远处的人", cell: [4, 4] })],
    ]),
  });

  const nearby = nearbyInteractives(state, [2, 2]);

  assert.deepEqual(
    nearby.map((item) => item.name),
    ["旁边的人"],
  );
});

void test("an unreadable entity active flag is unknown, not an opened chest", async () => {
  const io = new FakeInteractIO();
  io.flagsUnsupported = true;
  io.entities = [
    { id: 1, kind: "TresureBox", name: "测试宝箱", cell: [2, 2], active: null, opened: null },
  ];

  const state = await readChestState(io, target());

  assert.equal(state.kind, "unknown");
  assert.notEqual(state.detail, "实体标记为已开");
});
