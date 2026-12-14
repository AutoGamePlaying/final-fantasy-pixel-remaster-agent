/**
 * Chinese text view of a chapter fact sheet, capped at the old 32,000-character prompt budget.
 * The opening tells the model to copy the reference objects instead of writing cells or names;
 * the structured data beside this text keeps every row when the tail has to be cut.
 * 11-11 live lesson kept from the old chapter sheet: useful parts (story, bosses, monsters) come
 * before the long per-map list, so a truncation drops map tails rather than the boss list.
 * Corresponds to docs/migration-plan.md §2 principles 2–4 and M7.
 */

import type { PathCondition } from "../../data/index.ts";
import { formatPathShort, simplifyPath } from "./conditions.ts";
import type {
  BossFact,
  ChapterFacts,
  ChapterMapFacts,
  ChoiceEventFact,
  ChoiceQuestionFact,
  MonsterFact,
  ShopFact,
  StoryEventFact,
} from "./types.ts";

export const CHAPTER_FACTS_TEXT_LIMIT = 32_000;

function ref(value: object): string {
  return JSON.stringify(value);
}

function pathText(paths: readonly PathCondition[]): string {
  const texts = [
    ...new Set(
      paths.map((path) => formatPathShort(simplifyPath(path))).filter((text) => text !== "无条件"),
    ),
  ];
  return texts.length === 0 ? "无" : texts.join("；");
}

function missableText(missable: boolean | null): string {
  return missable === null ? "未知" : missable ? "会" : "不会";
}

function openedText(opened: boolean | null): string {
  return opened === null ? "开没开未知" : opened ? "已开" : "未开";
}

function mapLine(map: ChapterMapFacts): string[] {
  const lines = [`- 地图引用 ${ref(map.reference)} ${map.name}`];
  for (const chest of map.chests) {
    lines.push(
      `  - 宝箱引用 ${ref(chest.reference)} 内容 ${chest.contentName ?? "未知"}` +
        `${chest.count === null ? "" : ` x${chest.count}`}；${openedText(chest.opened)}；` +
        `错过：${missableText(chest.missable)}`,
    );
  }
  for (const item of map.hiddenItems) {
    lines.push(
      `  - 隐藏道具引用 ${ref(item.reference)} 内容 ${item.contentName ?? "未知"}` +
        `${item.count === null ? "" : ` x${item.count}`}；${openedText(item.opened)}` +
        (item.script === null ? "" : `；脚本 ${item.script}`),
    );
  }
  for (const shop of map.shops) {
    lines.push(shopLine(shop));
  }
  for (const point of map.savePoints) {
    lines.push(`  - 存档点引用 ${ref(point.reference)} ${point.name}`);
  }
  for (const point of map.restorePoints) {
    lines.push(`  - 回复点引用 ${ref(point.reference)} ${point.name}`);
  }
  for (const door of map.doors) {
    const at = `(${door.door.cell[0]},${door.door.cell[1]})`;
    if (door.npcOpener !== undefined) {
      const opener = door.npcOpener;
      const npcAt = `(${opener.npcCell[0]},${opener.npcCell[1]})`;
      const choiceLabel = opener.choiceText === null ? "" : `「${opener.choiceText}」`;
      const how =
        opener.choiceIndex === null
          ? "对话即可打开"
          : `对话，选第 ${opener.choiceIndex + 1} 项${choiceLabel}（choose: ${opener.choiceIndex}）才打开`;
      lines.push(
        `  - 机关门 ${at}「${door.door.name}」：先和 NPC ${ref(opener.npc)}「${opener.npcName}」${npcAt} ${how}（脚本 ${opener.scriptName}）`,
      );
      continue;
    }
    const switchText =
      door.switch === null
        ? `开关未知（脚本 ${door.scripts.join("、") || "未知"}）`
        : `开关 ${ref(door.switch)}${door.switchName === null ? "" : `「${door.switchName}」`}` +
          (door.switchCell === null ? "" : `@(${door.switchCell[0]},${door.switchCell[1]})`);
    const label = door.switch === null ? "脚本隐藏的实心物件" : "机关门";
    lines.push(
      `  - ${label} ${at}「${door.door.name}」${door.self ? "（门自身脚本）" : ""}；` +
        `${switchText}；脚本 ${door.scripts.join("、") || "未知"}`,
    );
  }
  return lines;
}

function shopLine(shop: ShopFact): string {
  const clerks =
    shop.clerks.length === 0
      ? "店员位置未知"
      : shop.clerks
          .map(
            (clerk) =>
              `${clerk.name}@(${clerk.cell[0]},${clerk.cell[1]})` +
              (clerk.reference === null ? "" : ` 店员引用 ${ref(clerk.reference)}`),
          )
          .join("；");
  const goods =
    shop.products.length === 0
      ? "没有货品记录"
      : shop.products
          .map(
            (product) =>
              `${product.name}${product.price === null ? " 价格未知" : ` ${product.price}`}`,
          )
          .join("、");
  return (
    `  - 商店引用 ${ref(shop.reference)} ${shop.kind}${shop.inn ? "（旅店）" : ""}；` +
    `${clerks}；商品：${goods}`
  );
}

function triggerText(trigger: StoryEventFact["trigger"]): string {
  switch (trigger) {
    case "confirm":
      return "调查（talk/story 站）";
    case "step":
      return "踩上（story 站）";
    case "auto":
      return "自动";
    case "unknown":
      return "未知";
  }
}

function storyLine(fact: StoryEventFact): string[] {
  const flags = fact.flags.map((write) => `${write.flag}[${write.index}]`).join("、");
  const target =
    fact.reference === null
      ? `${fact.eventName}（这条没有可直接引用的实体）`
      : `${ref(fact.reference)} ${fact.eventName}`;
  return [
    `- 旗标 ${flags} 事件 ${target}；地图 ${fact.mapId}`,
    `  触发：${triggerText(fact.trigger)}`,
    `  前置：${pathText(fact.prerequisites)}`,
    `  效果：${fact.effects.length === 0 ? "无" : fact.effects.join("；")}`,
  ];
}

function questionTextOf(question: ChoiceQuestionFact): string {
  const raw =
    question.question ??
    (question.questionKey === null ? "没有前置消息" : `消息 ${question.questionKey} 未读`);
  return raw.replaceAll("\\n", " / ").replace(/\r?\n/gu, " / ");
}

function optionsTextOf(question: ChoiceQuestionFact): string {
  if (question.options.length > 0) {
    return question.options.map((label, index) => `${index}「${label}」`).join("、");
  }
  return `${question.optionCount} 项（文字未读）`;
}

function choiceLines(fact: ChoiceEventFact): string[] {
  const target = fact.reference === null ? "（没有可直接引用的实体）" : ref(fact.reference);
  const trigger = fact.trigger === "step" ? "踩上" : "调查";
  const first = fact.questions[0];
  if (fact.questions.length === 1 && first !== undefined) {
    const options = first.options.length > 0 ? `；选项：${optionsTextOf(first)}` : "";
    return [
      `- 选项事件 ${target} ${fact.eventName}；触发：${trigger}；问题：${questionTextOf(first)}${options}`,
    ];
  }
  const maxRound = fact.questions.reduce((best, question) => Math.max(best, question.round), 0);
  if (maxRound === 0) {
    const header =
      `- 选项事件 ${target} ${fact.eventName}；触发：${trigger}；` +
      `共 ${fact.questions.length} 个问题，按剧情进度只会问其中一个（写一个 choose 站）`;
    const items = fact.questions.map(
      (question) => `  - ${questionTextOf(question)}；选项：${optionsTextOf(question)}`,
    );
    return [header, ...items];
  }
  const roundCounts = new Map<number, number>();
  for (const question of fact.questions) {
    roundCounts.set(question.round, (roundCounts.get(question.round) ?? 0) + 1);
  }
  const header =
    `- 选项事件 ${target} ${fact.eventName}；触发：${trigger}；` +
    `最多连问 ${maxRound + 1} 个问题：后一问在答完前一问后、条件满足时才出现；每个出现的问题一个 choose 站，同一事件按顺序连着写`;
  const items = fact.questions.map((question) => {
    const multipleInRound = (roundCounts.get(question.round) ?? 0) > 1;
    const label = multipleInRound
      ? `第 ${question.round + 1} 问（按条件其一）`
      : `第 ${question.round + 1} 问`;
    return `  - ${label}：${questionTextOf(question)}；选项：${optionsTextOf(question)}`;
  });
  return [header, ...items];
}

function bossLine(boss: BossFact): string[] {
  const event =
    boss.event === null
      ? `${boss.eventName}（无实体引用）`
      : `${ref(boss.event)} ${boss.eventName}`;
  const names =
    boss.monsterNames.length === 0
      ? `怪物未知（遇敌组 ${boss.reference.groupId} 没有编组数据）`
      : boss.monsterNames.join("、");
  const lines = [
    `- 首领引用 ${ref(boss.reference)} ${names}；地图 ${boss.mapId}`,
    `  事件：${event}`,
    `  触发：可触发 ${formatPathShort(simplifyPath(boss.availability))}；战斗 ${formatPathShort(simplifyPath(boss.trigger))}`,
    `  首领前存档点引用：${
      boss.nearbySavePoints.length === 0
        ? "附近没有存档点"
        : boss.nearbySavePoints.map((point) => ref(point.reference)).join("、")
    }`,
  ];
  if (boss.guideNote !== null) {
    lines.push(`  攻略：${boss.guideNote}（来源：${boss.guideSource ?? "攻略"}）`);
  }
  return lines;
}

function monsterLine(monster: MonsterFact): string {
  const blue =
    monster.blueMagic === null
      ? "青魔法未知"
      : monster.blueMagic.names.length === 0
        ? "没有青魔法"
        : `青魔法 ${monster.blueMagic.names.join("、")}（来源：${monster.blueMagic.source === "data" ? "游戏数据" : "攻略"}）`;
  const book = monster.bookId === null ? "图鉴未知" : `图鉴 #${monster.bookId}`;
  const world =
    monster.worldEncounters.length === 0
      ? ""
      : `；世界地图遇敌区 ${monster.worldEncounters
          .map((site) => `${site.areaId}（代表格 ${site.cell[0]},${site.cell[1]}）`)
          .join("、")}`;
  return (
    `- ${book} ${monster.name}；地图 ${monster.maps.join("、") || "未知"}；` +
    `遇敌组 ${monster.groupIds.join("、") || "未知"}；${blue}；` +
    `错过：${missableText(monster.missable)}${world}`
  );
}

/** The Chinese sheet; `limit` exists so tests can prove the truncation rule without 32k rows. */
export function chapterFactsText(
  facts: ChapterFacts,
  limit: number = CHAPTER_FACTS_TEXT_LIMIT,
): string {
  const shopIds = new Set<number>();
  for (const map of facts.maps) for (const shop of map.shops) shopIds.add(shop.reference.shopId);
  const lines: string[] = [
    `第 ${facts.chapter} 章事实单：${facts.title}（攻略第 ${facts.from}–${facts.to} 节）`,
    "计划里用下面的引用键（JSON 里的 kind 和编号）；不要自己写格子或名字，格子由执行器按引用查。",
    `数据：地图 ${facts.maps.length} 张；剧情事件 ${facts.story.length} 条；` +
      `选项事件 ${facts.choices.length} 条；首领 ${facts.bosses.length} 个；` +
      `商店 ${shopIds.size} 家；怪物 ${facts.monsters.length} 种。`,
    "### 剧情事件（按故事旗标先后）",
  ];
  if (facts.story.length === 0) lines.push("- 没有可以按旗标排序的剧情事件。");
  for (const fact of facts.story) lines.push(...storyLine(fact));

  lines.push(`### 本章收尾事件候选（${facts.completionCandidates.length} 个）`);
  lines.push("- 从下面选一个最靠后的主线事件，把它的引用原样写进章计划的 endEvent。");
  if (facts.completionCandidates.length === 0) lines.push("- 没有可作 endEvent 的实体事件。");
  for (const fact of facts.completionCandidates) {
    if (fact.reference !== null) {
      lines.push(`- endEvent ${ref(fact.reference)} ${fact.eventName}`);
      lines.push(`  前置：${pathText(fact.prerequisites)}`);
    }
  }

  lines.push(`### 选项事件（${facts.choices.length} 个，含非主线）`);
  if (facts.choices.length === 0) lines.push("- 本章地图没有识别到踩格或调查选项事件。");
  for (const fact of facts.choices) lines.push(...choiceLines(fact));

  lines.push(`### 首领（${facts.bosses.length} 个）`);
  if (facts.bosses.length === 0) lines.push("- 本章没有识别到首领战。");
  for (const boss of facts.bosses) lines.push(...bossLine(boss));

  lines.push(`### 怪物（${facts.monsters.length} 种）`);
  if (facts.monsters.length === 0) lines.push("- 本章地图没有遇敌记录。");
  for (const monster of facts.monsters) lines.push(monsterLine(monster));

  lines.push(`### 地图（${facts.maps.length} 张）`);
  if (facts.maps.length === 0) lines.push("- 没有可选地图。");
  for (const map of facts.maps) lines.push(...mapLine(map));

  if (facts.notes.length > 0) {
    lines.push("### 数据缺口与说明");
    for (const note of facts.notes) lines.push(`- ${note}`);
  }

  const text = lines.join("\n");
  const characters = Array.from(text);
  if (characters.length <= limit) return text;
  const suffix = "\n…(事实单太长，后面省略；完整内容见结构化数据)";
  const suffixCharacters = Array.from(suffix);
  if (limit <= suffixCharacters.length) return suffixCharacters.slice(0, limit).join("");
  return characters.slice(0, limit - suffixCharacters.length).join("") + suffix;
}
