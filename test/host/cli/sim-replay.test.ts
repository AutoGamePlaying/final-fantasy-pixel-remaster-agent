import assert from "node:assert/strict";
import test from "node:test";
import type { GameIO } from "../../../src/io/index.ts";
import { recordGameIO } from "../../../src/host/cli/parity/sim-recording.ts";
import { replayGameIO } from "../../../src/host/cli/parity/sim-replay.ts";
import { parseParityDumpArguments } from "../../../src/host/cli/parity-dump.ts";

function fixtureGameIO(): GameIO {
  let clockMs = 40;
  let sendCount = 0;
  return {
    send: (op, fields = {}, waitMs) => {
      sendCount += 1;
      return Promise.resolve({
        ok: true,
        op,
        fields,
        waitMs: waitMs ?? null,
        sendCount,
      });
    },
    query: (query, fields = {}) => Promise.resolve({ ok: true, query, fields }),
    runPs: (script) => Promise.resolve(`fixture:${script}`),
    sleep: (ms) => {
      clockMs += ms;
      return Promise.resolve();
    },
    now: () => clockMs,
  };
}

async function recordFiveCalls(): Promise<ReturnType<typeof recordGameIO>> {
  const recorded = recordGameIO(fixtureGameIO());
  await recorded.io.send("walk", { x: 2, y: 3 }, 500);
  await recorded.io.query("sample", { detail: true });
  await recorded.io.sleep(25);
  assert.equal(recorded.io.now(), 65);
  await recorded.io.send("pos");
  assert.equal(recorded.calls.length, 5);
  return recorded;
}

void test("录像器依次保存五步参数和原样回复，重放跳过 now 且其余回复一致", async () => {
  const recorded = await recordFiveCalls();
  assert.deepEqual(recorded.calls[0], {
    call: { method: "send", op: "walk", fields: { x: 2, y: 3 }, waitMs: 500 },
    reply: {
      ok: true,
      op: "walk",
      fields: { x: 2, y: 3 },
      waitMs: 500,
      sendCount: 1,
    },
  });
  assert.deepEqual(recorded.calls[3], { call: { method: "now" }, reply: 65 });

  const replayed = await replayGameIO(fixtureGameIO(), recorded.calls);
  assert.deepEqual(
    replayed.map((entry) => entry.step),
    [1, 2, 3, 5],
  );
  assert.deepEqual(
    replayed.map((entry) => entry.reply),
    recorded.calls.flatMap((entry, index) => (index === 3 ? [] : [entry.reply])),
  );
  assert.deepEqual(replayed[3]?.call, { method: "send", op: "pos" });
});

void test("录像中的一个回复被改掉后重放在该步报错", async () => {
  const recorded = await recordFiveCalls();
  const changed = structuredClone(recorded.calls);
  const first = changed[0];
  assert.ok(first?.call.method === "send");
  assert.ok(typeof first.reply === "object" && first.reply !== null);
  first.reply.ok = false;

  await assert.rejects(
    replayGameIO(fixtureGameIO(), changed),
    /假游戏重放第 1 步（send）回复不一致/u,
  );
});

void test("parity-dump 将 sim-replay 的文件参数与游戏层参数分开解析", () => {
  assert.deepEqual(parseParityDumpArguments(["sim-replay", ".deps/parity/sim/ch1.json"]), {
    layer: "sim-replay",
    recording: ".deps/parity/sim/ch1.json",
    help: false,
  });
  assert.throws(() => parseParityDumpArguments(["sim-replay"]), /用法：/u);
});
