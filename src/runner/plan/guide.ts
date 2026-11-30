/**
 * Model-facing chapter-plan structure guide. The station action and enum values are the single
 * source used by both this text and structural validation, so adding an action cannot silently
 * leave the submit tool undocumented. The example is structural only; references come from facts.
 */

import type {
  ChapterPlan,
  ChapterSkipped,
  PlanPrep,
  PlanStationAction,
  PlanTurnBack,
  StationTarget,
} from "./types.ts";

export interface PlanStationActionGuide {
  readonly action: PlanStationAction;
  readonly targets: readonly StationTarget["kind"][];
  readonly meaning: string;
  readonly fields: string;
}

export const PLAN_STATION_ACTIONS = [
  { action: "story", targets: ["event"], meaning: "触发剧情事件", fields: "无额外必填字段" },
  {
    action: "open",
    targets: ["chest", "hiddenItem", "event"],
    meaning: "开宝箱、取隐藏道具或开事件",
    fields: "无额外必填字段",
  },
  {
    action: "move",
    targets: ["map", "exit"],
    meaning: "移动到地图或出口",
    fields: "无额外必填字段",
  },
  {
    action: "grind",
    targets: ["map"],
    meaning: "在地图刷怪",
    fields:
      "until 必填；至少写 bestiary、blueMagic、battles、minutes 一项；bestiary 写图鉴号 bookId",
  },
  {
    action: "heal",
    targets: ["restorePoint", "shop", "event"],
    meaning: "在回复点、旅店或事件回复",
    fields: "无额外必填字段",
  },
  {
    action: "save",
    targets: ["savePoint", "map"],
    meaning: "在存档点或地图存档",
    fields: "无额外必填字段",
  },
  {
    action: "talk",
    targets: ["npc", "event"],
    meaning: "与 NPC 或事件交互",
    fields: "无额外必填字段",
  },
  {
    action: "buy",
    targets: ["shop"],
    meaning: "在商店购买",
    fields: "items 必填且非空：[{item:非空字符串,count:正整数}]",
  },
  {
    action: "choose",
    targets: ["npc", "event"],
    meaning: "回答剧情选项",
    fields: "choose 必填：0 开始的选项序号或非空选项文字",
  },
  {
    action: "boss",
    targets: ["boss"],
    meaning: "进入指定遇敌组的首领战",
    fields: "无额外必填字段",
  },
] as const satisfies readonly PlanStationActionGuide[];

export const PLAN_STATION_ACTION_NAMES: readonly PlanStationAction[] = PLAN_STATION_ACTIONS.map(
  (entry) => entry.action,
);

export const PLAN_REFERENCE_KINDS = [
  "map",
  "event",
  "npc",
  "chest",
  "hiddenItem",
  "shop",
  "boss",
  "exit",
  "savePoint",
  "restorePoint",
] as const satisfies readonly StationTarget["kind"][];

export const PLAN_EQUIP_MODES = [
  "optimize",
  "keep",
] as const satisfies readonly PlanPrep["equip"][];
export const PLAN_ROW_MODES = [
  "front",
  "back",
] as const satisfies readonly PlanPrep["rows"][number]["row"][];
export const PLAN_TURN_BACK_THENS = [
  "heal-and-continue",
] as const satisfies readonly PlanTurnBack["then"][];
export const PLAN_SKIPPED_KINDS = [
  "bestiary",
  "blueMagic",
  "hidden",
  "chest",
  "shop",
  "boss",
] as const satisfies readonly ChapterSkipped["kind"][];

export const MINIMAL_CHAPTER_PLAN_EXAMPLE: ChapterPlan = {
  version: 2,
  chapter: 1,
  goal: "完成示例剧情并取得示例宝箱",
  endEvent: { kind: "event", mapId: 101, file: "ev_example.json", entityId: 1 },
  segments: [
    {
      version: 2,
      index: 0,
      section: "示例段",
      goal: "触发示例剧情，再打开示例宝箱",
      prep: { jobs: [], equip: "keep", buy: [], rows: [] },
      stations: [
        {
          index: 0,
          target: { kind: "event", mapId: 101, file: "ev_example.json", entityId: 1 },
          do: "story",
        },
        { index: 1, target: { kind: "chest", mapId: 101, flagId: 10 }, do: "open" },
      ],
      battle: [],
      bosses: [],
      turnBack: [],
    },
  ],
  growth: [],
  fallback: {
    retries: 1,
    bossLost: { levels: 1, where: null, tries: 1 },
    skipOptional: true,
    healBelowPct: 30,
  },
};

const ACTION_TEXT = PLAN_STATION_ACTIONS.map(
  (entry) =>
    `- ${entry.action}：${entry.meaning}；target.kind 只能是 ${entry.targets.join("、")}；${entry.fields}。`,
).join("\n");

const EXAMPLE_TEXT = JSON.stringify(MINIMAL_CHAPTER_PLAN_EXAMPLE, null, 2);

/** Kept in the submit tool itself so structural errors can point to an always-visible contract. */
export const CHAPTER_PLAN_STRUCTURE_GUIDE = `ChapterPlan v2 结构（? 表示可选；可空数组没有内容就写 []，不要省略或写 null）：
- 章：必填 version:2、chapter:正整数、goal:非空字符串、endEvent:event 引用、segments:非空数组、growth:数组、fallback:对象；可选 notes:字符串、skipped:数组。
- 每段：必填 version:2、index:从 0 连续编号、section/goal:非空字符串、prep:对象、stations/battle/bosses/turnBack:数组；可选 notes:字符串、dropped:数组（每项必填 target、do、why）。
- 每站：必填 index:从 0 连续编号、target:引用对象、do:下表动作；可选 why:字符串、optional:布尔值、book:{section:非空字符串,index:0 以上整数}。choose/until/items 只供对应动作使用。
- prep：必填 jobs/equip/buy/rows。equip=${PLAN_EQUIP_MODES.join(" 或 ")}；jobs 每项必填 member/job:非空字符串，可选 abilities:非空字符串数组；buy 每项必填 item:非空字符串、count:正整数、shop:shop 引用，可选 clerk:npc 引用；rows 每项必填 member:非空字符串、row=${PLAN_ROW_MODES.join(" 或 ")}。
- battle 每项：必填 maps:地图号数组（[] 表示全段）、tables:1–3 套规则表。bosses 每项：必填 target:boss 引用、healFirst:布尔值、saveFirst:savePoint 引用或 null、tables:1–3 套规则表；可选 notes:字符串。
- 规则表 Strategy：必填 version:2、roles:对象、reactions/phases/rules:数组；可选 summary:字符串。普通规则必填 who/do:非空字符串，可选 if/to/once/note/itemId/magicId；reaction 另需 on；phase 必填 name/rules，可选 when/note。phases 和 rules 不能同时非空。最小普攻表：{version:2,roles:{},reactions:[],phases:[],rules:[{who:"all",do:"攻击"}]}。
- turnBack 每项：必填 when、then=${PLAN_TURN_BACK_THENS.join("、")}。when 写「左值 比较符 数字」；左值只能是 party.lowest_hp_pct、party.mp_pct、party.dead 或 item.道具名，比较符为 <=、>=、==、!=、<、>，例如 party.lowest_hp_pct < 30。它只用于回头治疗，不能写 station-error 或跳过失败站。
- growth 每项：必填 before:段下标、where:map 引用、why:非空字符串、maxMinutes:正数，另至少写 level/gil 一个正整数目标。fallback 必填 retries:0–3、skipOptional:布尔值、healBelowPct:10–60、bossLost:{levels:正整数,where:map 引用或 null,tries:0–3}。
- skipped 每项：必填 kind（${PLAN_SKIPPED_KINDS.join("、")}）、why；bestiary 另需 monsterId，blueMagic 另需 contentId，hidden/chest/shop/boss 另需对应 target；bestiary/blueMagic 可选 name。
- 引用都可带 name 供显示：map={kind,mapId}；event/npc={kind,mapId,file:不带路径的 .json 文件名,entityId}；chest={kind,mapId,flagId}；shop={kind,shopId}；boss={kind,groupId}；exit/savePoint/restorePoint={kind,mapId,cell:[x,y]}，exit 可选 toMap/toPoint；hiddenItem={kind,mapId,flagId} 或 {kind,mapId,cell:[x,y],contentId?}，flagId/cell 恰写一个。编号从事实单原样抄。

站.do 合法值、含义和 target 限制：
${ACTION_TEXT}

最小完整示例（一段两站；编号仅示意，实际引用必须换成本章事实单里的值）：
${EXAMPLE_TEXT}`;
