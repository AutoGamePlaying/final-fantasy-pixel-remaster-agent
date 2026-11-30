import assert from "node:assert/strict";
import test from "node:test";
import { navigate } from "../../../src/skills/move/index.ts";
import { FakeWalkIO } from "../../fixtures/skills/move/fake-walk-io.ts";
import { moveGameData } from "../../fixtures/skills/move/maps.ts";

void test("一场战斗耗时 100 秒而走路只用 30 秒时不因 120 秒上限停下", async () => {
  const io = new FakeWalkIO();
  io.layers = [{ name: "GroundCollision", rows: ["0000"] }];
  let walks = 0;
  io.onWalk = (path) => {
    walks += 1;
    if (walks === 1) {
      io.advance(30_000);
      io.state = "Battle";
      io.battle = true;
      return { ok: false, reason: "battle", index: 0 };
    }
    const last = path[path.length - 1];
    if (last !== undefined) io.cell = [last[0], last[1]];
    return { ok: true, reason: "arrived", index: path.length - 1 };
  };

  const result = await navigate(io, [3, 0], {
    data: moveGameData(),
    fight: () => {
      io.advance(100_000);
      io.state = "Player";
      io.battle = false;
      return Promise.resolve({ ok: true, detail: "测试长战斗结束" });
    },
  });

  assert.equal(result.kind, "arrived");
  assert.equal(walks, 2);
  assert.ok(io.now() >= 130_000);
  assert.equal(result.tally.elapsedMs, io.now());
});

void test("途中一次剧情用 100 秒而真走路 30 秒时不因 120 秒上限停下", async () => {
  const io = new FakeWalkIO();
  io.layers = [{ name: "GroundCollision", rows: ["0000"] }];
  let walks = 0;
  io.onWalk = (path) => {
    walks += 1;
    if (walks === 1) {
      io.advance(30_000);
      io.state = "Message";
      io.dialog = true;
      return { ok: false, reason: "dialog", index: 0 };
    }
    const last = path[path.length - 1];
    if (last !== undefined) io.cell = [last[0], last[1]];
    return { ok: true, reason: "arrived", index: path.length - 1 };
  };

  const result = await navigate(io, [3, 0], {
    data: moveGameData(),
    walk: { eventWaitMs: 0 },
    story: () => {
      io.advance(100_000);
      io.state = "Player";
      io.dialog = false;
      return Promise.resolve({
        pages: 1,
        notes: [],
        stop: "free" as const,
        scene: { kind: "free" as const, state: "Player", map: 100, cell: io.cell },
      });
    },
  });

  assert.equal(result.kind, "arrived");
  assert.equal(walks, 2);
  assert.ok(io.now() >= 130_000);
});

void test("真走路超过 120 秒时仍然超限,提示分开报走路、战斗和剧情时间", async () => {
  const io = new FakeWalkIO();
  io.layers = [{ name: "GroundCollision", rows: ["0000"] }];
  let walks = 0;
  io.onWalk = () => {
    walks += 1;
    if (walks === 1) {
      io.advance(110_000);
      io.state = "Message";
      io.dialog = true;
      return { ok: false, reason: "dialog", index: 0 };
    }
    io.advance(20_000);
    io.state = "Battle";
    io.battle = true;
    return { ok: false, reason: "battle", index: 0 };
  };

  const result = await navigate(io, [3, 0], {
    data: moveGameData(),
    walk: { eventWaitMs: 0 },
    story: () => {
      io.advance(5_000);
      io.state = "Player";
      io.dialog = false;
      return Promise.resolve({
        pages: 1,
        notes: [],
        stop: "free" as const,
        scene: { kind: "free" as const, state: "Player", map: 100, cell: io.cell },
      });
    },
    fight: () => {
      io.advance(10_000);
      io.state = "Player";
      io.battle = false;
      return Promise.resolve({ ok: true, detail: "测试战斗结束" });
    },
  });

  assert.equal(result.kind, "budget-exhausted");
  assert.equal(result.budget, "time");
  const times = /走了 ([\d.]+) 秒（不含战斗 ([\d.]+) 秒、剧情 ([\d.]+) 秒）/u.exec(result.detail);
  assert.ok(times !== null, result.detail);
  // Position reads before each plan add a little time; the walk is still what is left after both
  // pauses, and the split itself must be exact.
  assert.equal(Number(times[2]), 10);
  assert.equal(Number(times[3]), 5);
  const walkedMs = result.tally.elapsedMs - 15_000;
  assert.equal(Number(times[1]), Math.round(walkedMs / 100) / 10);
  assert.match(result.detail, /这张地图的 120 秒上限/);
  assert.equal(walks, 2);
});

void test("剧情里的战斗和剩余剧情都不算走路时间", async () => {
  const io = new FakeWalkIO();
  io.layers = [{ name: "GroundCollision", rows: ["0000"] }];
  let walks = 0;
  io.onWalk = (path) => {
    walks += 1;
    if (walks === 1) {
      io.advance(30_000);
      io.state = "Message";
      io.dialog = true;
      return { ok: false, reason: "dialog", index: 0 };
    }
    const last = path[path.length - 1];
    if (last !== undefined) io.cell = [last[0], last[1]];
    return { ok: true, reason: "arrived", index: path.length - 1 };
  };
  let stories = 0;
  let fights = 0;

  const result = await navigate(io, [3, 0], {
    data: moveGameData(),
    walk: { eventWaitMs: 0 },
    story: () => {
      stories += 1;
      if (stories === 1) {
        io.advance(100_000);
        io.state = "Battle";
        io.battle = true;
        return Promise.resolve({
          pages: 1,
          notes: [],
          stop: "battle" as const,
          scene: {
            kind: "battle" as const,
            state: "Battle",
            map: 100,
            boss: false,
            notEscape: true,
            enemies: [],
          },
        });
      }
      io.advance(10_000);
      io.state = "Player";
      io.dialog = false;
      return Promise.resolve({
        pages: 1,
        notes: [],
        stop: "free" as const,
        scene: { kind: "free" as const, state: "Player", map: 100, cell: io.cell },
      });
    },
    fight: () => {
      fights += 1;
      io.advance(100_000);
      io.state = "Player";
      io.battle = false;
      return Promise.resolve({ ok: true, detail: "测试剧情战斗结束" });
    },
  });

  assert.equal(result.kind, "arrived");
  assert.equal(stories, 2);
  assert.equal(fights, 1);
  assert.equal(walks, 2);
});
