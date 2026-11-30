import assert from "node:assert/strict";
import test from "node:test";
import {
  ALWAYS,
  restoreBehaviorOfEffects,
  restoreBehaviorOfPoint,
  triggerBasisOf,
  triggerBasisOfPoint,
  triggerModeOf,
  triggerModeOfPoint,
  type EventEffect,
  type EventTrigger,
  type FlagGraph,
  type PathCondition,
  type ScriptEffect,
  type TriggerMode,
} from "../../../src/data/index.ts";

function event(
  objectType: number | null,
  options: {
    readonly scriptId?: number | null;
    readonly solid?: boolean | null;
    readonly inline?: boolean;
  } = {},
): EventTrigger {
  const scriptId = options.scriptId === undefined ? 1 : options.scriptId;
  return {
    file: "ev_test.json",
    name: "测试对象",
    cell: [2, 3],
    rect: { x1: 2, y1: 3, x2: 2, y2: 3 },
    scriptId,
    objectType,
    entityId: 1,
    encounterGroupId: null,
    monsterIds: null,
    layer: "ev_test",
    condition: null,
    inline: options.inline ?? false,
    ...(options.solid === undefined ? {} : { solid: options.solid }),
  };
}

function modeOf(value: EventTrigger): TriggerMode {
  return triggerModeOf(value);
}

void test("踩上的事件区域是 step", () => {
  const stepped = event(2);
  assert.equal(modeOf(stepped), "step");
  assert.match(triggerBasisOf(stepped), /踩上触发/);
  assert.equal(modeOf(event(28)), "step", "percentage encounter regions are stepped on");
});

void test("实心物件、NPC 和绑定脚本的 type 10 是 confirm", () => {
  assert.equal(modeOf(event(5, { solid: true })), "confirm");
  assert.equal(modeOf(event(5, { solid: false })), "confirm", "type 5 stays investigable");
  assert.equal(modeOf(event(6)), "confirm");
  assert.equal(modeOf(event(10, { solid: true })), "confirm");
  assert.equal(modeOf(event(10, { solid: false })), "confirm");
  assert.match(triggerBasisOf(event(5, { solid: true })), /collision=true/);
});

void test("solid wins over a stepped object type", () => {
  assert.equal(modeOf(event(2, { solid: true })), "confirm");
});

void test("没有脚本的事件层标记是 auto", () => {
  const marker = event(0, { scriptId: null });
  assert.equal(modeOf(marker), "auto");
  assert.match(triggerBasisOf(marker), /换图后/);
  assert.equal(modeOf(event(0, { scriptId: 9 })), "unknown");
});

void test("无脚本占位、装饰和未知对象类型是 unknown", () => {
  assert.equal(modeOf(event(5, { scriptId: null })), "unknown");
  assert.equal(modeOf(event(10, { scriptId: 0 })), "unknown");
  assert.equal(modeOf(event(11)), "unknown");
  assert.equal(modeOf(event(21, { inline: true })), "unknown");
  assert.equal(modeOf(event(null)), "unknown");
  assert.match(triggerBasisOf(event(null)), /没有 object_type/);
});

void test("inline 事件算有脚本", () => {
  assert.equal(modeOf(event(2, { scriptId: null, inline: true })), "step");
});

void test("存档/回复点的触发方式由同格同类型的事件对象决定", () => {
  const spring = event(2, { scriptId: 2002, solid: null });
  assert.equal(triggerModeOfPoint({ cell: [2, 3], objectType: 2 }, [spring]), "step");
  assert.match(triggerBasisOfPoint({ cell: [2, 3], objectType: 2 }, [spring]), /踩上触发/);

  const pot = event(5, { scriptId: 1087, solid: true });
  assert.equal(triggerModeOfPoint({ cell: [2, 3], objectType: 5 }, [pot]), "confirm");
  assert.match(triggerBasisOfPoint({ cell: [2, 3], objectType: 5 }, [pot]), /collision=true/);

  assert.equal(
    triggerModeOfPoint({ cell: [2, 3], objectType: 2 }, [event(5, { solid: true })]),
    "unknown",
    "a marker whose object_type has no same-cell event stays unknown",
  );
  assert.equal(
    triggerModeOfPoint({ cell: [2, 3], objectType: 2 }, [spring, event(2)]),
    "unknown",
    "two candidate events are not narrowed by first row",
  );
  assert.match(
    triggerBasisOfPoint({ cell: [2, 3], objectType: 2 }, []),
    /没有与 object_type 2 的存档\/回复点同格/u,
  );
  assert.equal(triggerModeOfPoint({ cell: [2, 3], objectType: 10 }, []), "unknown");
  assert.match(
    triggerBasisOfPoint({ cell: [2, 3], objectType: 10 }, []),
    /AnimEntity.*装飾|AnimEntity.*装饰/u,
  );
});

function effectEntry(
  instructionIndex: number,
  effect: ScriptEffect,
  path: PathCondition = ALWAYS,
): EventEffect {
  return {
    scriptName: "sc_test_bed",
    scriptLocation: "test/sc_test_bed.json",
    instructionIndex,
    path,
    afterBattle: false,
    effect,
  };
}

function selectionEquals(value: number): PathCondition {
  return {
    kind: "atom",
    condition: {
      kind: "comparison",
      left: { kind: "state", stateKind: "selection", name: "MessageSelection", index: 0 },
      operator: "＝",
      right: { kind: "immediate", value },
    },
  };
}

void test("restoreBehaviorOfEffects derives choice index, recovery bars and gil cost from script data", () => {
  const base = {
    entryPoint: 0,
    segment: "Main",
    occurrence: "conditional" as const,
  };
  const yesPath = selectionEquals(0);
  const bedEffects: EventEffect[] = [
    effectEntry(1, {
      ...base,
      instructionIndex: 1,
      path: ALWAYS,
      occurrence: "unconditional",
      kind: "choice",
      mode: 2,
      defaultChoice: 1,
    }),
    effectEntry(
      2,
      {
        ...base,
        instructionIndex: 2,
        path: yesPath,
        kind: "state-change",
        operation: "RemoveCondition",
        operands: { iValues: [0], rValues: [], sValues: [] },
      },
      yesPath,
    ),
    effectEntry(
      3,
      {
        ...base,
        instructionIndex: 3,
        path: yesPath,
        kind: "state-change",
        operation: "RecoveryHP",
        operands: { iValues: [0, 1, 1], rValues: [], sValues: [] },
      },
      yesPath,
    ),
    effectEntry(
      4,
      {
        ...base,
        instructionIndex: 4,
        path: yesPath,
        kind: "state-change",
        operation: "RecoveryMP",
        operands: { iValues: [0, 1, 1, 1], rValues: [], sValues: [] },
      },
      yesPath,
    ),
  ];

  const freeBed = restoreBehaviorOfEffects(bedEffects);
  assert.equal(freeBed.restoresHp, true);
  assert.equal(freeBed.restoresMp, true);
  assert.equal(freeBed.clearsConditions, true);
  assert.equal(freeBed.hasChoice, true);
  assert.equal(freeBed.choiceIndex, 0);
  assert.equal(freeBed.costGil, 0);
  assert.match(freeBed.basis, /MessageSelection=0.*免费/u);

  const paidBed = restoreBehaviorOfEffects([
    ...bedEffects,
    effectEntry(
      5,
      {
        ...base,
        instructionIndex: 5,
        path: yesPath,
        kind: "state-change",
        operation: "RemoveGil",
        operands: { iValues: [20], rValues: [], sValues: [] },
      },
      yesPath,
    ),
  ]);
  assert.equal(paidBed.costGil, 20);
  assert.match(paidBed.basis, /收费 20 吉尔/u);

  const choiceEntry = bedEffects[0];
  assert.ok(choiceEntry !== undefined);
  const ambiguous = restoreBehaviorOfEffects([
    choiceEntry,
    effectEntry(
      2,
      {
        ...base,
        instructionIndex: 2,
        path: ALWAYS,
        occurrence: "unconditional",
        kind: "state-change",
        operation: "RecoveryHP",
        operands: { iValues: [0, 1, 1], rValues: [], sValues: [] },
      },
      ALWAYS,
    ),
  ]);
  assert.equal(ambiguous.choiceIndex, null);

  const bedObject = event(5, { scriptId: 713, solid: true });
  const graph: FlagGraph = {
    nodes: [
      {
        id: "10:bed",
        mapId: 10,
        mapName: "测试船舱",
        objectKind: "event",
        objectName: "测试床",
        cell: [2, 3],
        entityId: 1,
        scriptId: 713,
        scriptName: "sc_test_bed",
        scriptLocation: "test/sc_test_bed.json",
        layer: "ev_test",
        availability: ALWAYS,
        effects: bedEffects,
        writes: [],
        reads: [],
      },
    ],
    edges: [],
    bindings: [],
    issues: [],
    layerStats: [],
  };
  const pointBehavior = restoreBehaviorOfPoint(
    10,
    { cell: [2, 3], objectType: 5 },
    [bedObject],
    graph,
  );
  assert.ok(pointBehavior !== null);
  assert.equal(pointBehavior.choiceIndex, 0);
  assert.equal(pointBehavior.costGil, 0);
});
