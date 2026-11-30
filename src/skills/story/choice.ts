/**
 * Read and execute an already planned dialog choice. Matching by number or text is mechanical;
 * deciding which answer the plan wants belongs to runner, never to this skill or a model call.
 * Corresponds to docs/game-split.md §2.3 `planChoiceOptions`/`planChoose` and §7 item 9.
 */

import { createGameClient, type GameIO } from "../../io/index.ts";
import { choiceFromSample, type StoryChoice } from "./scene.ts";

const CHOICE_GAP_MS = 250;
const CHOICE_CLOSE_TIMEOUT_MS = 5_000;
const CHOICE_POLL_MS = 200;

export interface ChoiceResult {
  readonly choice: StoryChoice;
  /** Zero-based option index that was confirmed. */
  readonly index: number;
  readonly option: string;
}

export async function readChoice(io: GameIO): Promise<StoryChoice | null> {
  return choiceFromSample(await createGameClient(io).sample());
}

function questionText(choice: StoryChoice): string {
  const lines = choice.question?.lines.filter((line) => line.trim() !== "") ?? [];
  return lines.length === 0 ? "没有读到问题文字" : `问题「${lines.join(" / ")}」`;
}

function matchingIndex(choice: StoryChoice, option: number | string): number {
  if (typeof option === "number") {
    const index = Math.trunc(option);
    if (index !== option || index < 0 || index >= choice.options.length) {
      throw new Error(
        `选项号 ${option} 不在 0–${Math.max(0, choice.options.length - 1)} 之间;` +
          `${questionText(choice)};实际选项:${choice.options.join("、") || "(空)"}`,
      );
    }
    return index;
  }
  const wanted = option.trim();
  if (wanted === "") throw new Error("选项文字不能为空");
  const exact = choice.options.findIndex((label) => label.trim() === wanted);
  if (exact >= 0) return exact;
  const matches = choice.options
    .map((label, index) => ({ label: label.trim(), index }))
    .filter(({ label }) => label.includes(wanted) || wanted.includes(label));
  if (matches.length === 1) return matches[0]?.index ?? -1;
  const reason = matches.length === 0 ? "没有匹配项" : "匹配到多项，不能猜";
  throw new Error(
    `选项「${wanted}」${reason};${questionText(choice)};` +
      `实际选项:${choice.options.join("、") || "(空)"}`,
  );
}

async function waitUntilClosed(io: GameIO): Promise<void> {
  const client = createGameClient(io);
  const deadline = io.now() + CHOICE_CLOSE_TIMEOUT_MS;
  for (;;) {
    const current = choiceFromSample(await client.sample());
    if (current === null) return;
    if (io.now() >= deadline) {
      throw new Error(
        `选择后选项窗口没有关闭;${questionText(current)};` +
          `实际选项:${current.options.join("、") || "(空)"}`,
      );
    }
    await io.sleep(CHOICE_POLL_MS);
  }
}

/** Move from the reported cursor to the requested zero-based option, confirm, and verify closure. */
export async function chooseOption(io: GameIO, option: number | string): Promise<ChoiceResult> {
  const client = createGameClient(io);
  const choice = choiceFromSample(await client.sample());
  if (choice === null) throw new Error("现在没有打开的选项");
  const index = matchingIndex(choice, option);
  // 11-12: failures include the visible question and options, not only a generic interruption.
  const cursor = choice.defaultIndex ?? 0;
  const direction = index >= cursor ? "Down" : "Up";
  const keys = [...Array.from({ length: Math.abs(index - cursor) }, () => direction), "Enter"];
  const result = await client.keys(keys, { gap: CHOICE_GAP_MS, via: "game" });
  if (!result.ok) {
    throw new Error(
      `没选成:${result.error ?? "桥插件没有说明原因"};${questionText(choice)};` +
        `实际选项:${choice.options.join("、") || "(空)"}`,
    );
  }
  await waitUntilClosed(io);
  return { choice, index, option: choice.options[index] ?? String(index) };
}
