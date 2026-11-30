/**
 * A scripted field item menu shaped like the bridge's `menu.item` reply: command → item list
 * → target. It implements GameIO, so a test presses through the real skill flow and the typed
 * client parses the same replies the real bridge sends. 11-10's grid movement is simulated:
 * Down/Up move a whole row and wrap, Right/Left move one cell.
 */

import type { Fields, Reply } from "../../../../src/io/types.ts";
import { expandKeys, FakeMenuIO } from "./fake-menu-io.ts";

export interface FakeItem {
  readonly name: string;
  count: number;
}

export interface FakeMember {
  readonly name: string;
  hp: number;
  readonly maxHp: number;
  mp?: number;
  maxMp?: number;
  status?: string[];
  readonly jobName?: string;
}

export interface FakeItemMenuOptions {
  readonly items: readonly FakeItem[];
  readonly members: readonly FakeMember[];
  readonly target: string;
  readonly targetStatus?: string;
  readonly targetMode?: string;
  /** Cells per row (11-10: the field item list is two columns). */
  readonly columns?: number;
  /** Where the cursor starts; the end, to test steering back and wrapping. */
  readonly cursor?: number;
  /** Keep the list cursor where it is, to test the failure diagnostic. */
  readonly stuck?: boolean;
  /** HP restored to the target when the item is used. */
  readonly heal?: number;
}

type Stage = "closed" | "top" | "command" | "list" | "target" | "done";

/**
 * 11-10's real-machine rules: Down/Up move a whole row (+/- columns) and wrap at the bottom,
 * Right/Left move one cell and change row when they cross an edge. The last row may be short,
 * so a vertical move skips past rows that have no cell in that column.
 */
export function moveGridCursor(index: number, key: string, count: number, columns: number): number {
  if (count === 0) return index;
  if (key === "Right") return (index + 1) % count;
  if (key === "Left") return (index - 1 + count) % count;
  if (key !== "Down" && key !== "Up") return index;
  const rows = Math.ceil(count / columns);
  const col = index % columns;
  const step = key === "Down" ? 1 : -1;
  let row = Math.floor(index / columns) + step;
  if (row < 0) row = rows - 1;
  if (row >= rows) row = 0;
  for (let guard = 0; guard < rows; guard++) {
    const width = Math.min(columns, count - row * columns);
    if (col < width) return row * columns + col;
    row += step;
    if (row < 0) row = rows - 1;
    if (row >= rows) row = 0;
  }
  return index;
}

export class FakeItemMenu extends FakeMenuIO {
  readonly items: FakeItem[];
  readonly members: FakeMember[];
  readonly target: string;
  readonly targetStatus: string | undefined;
  readonly targetMode: string;
  readonly columns: number;
  readonly stuck: boolean;
  readonly heal: number | undefined;
  stage: Stage = "closed";
  topCursor = 0;
  commandCursor = 0;
  listCursor: number;
  targetCursor = 0;

  constructor(options: FakeItemMenuOptions) {
    super();
    this.items = options.items.map((item) => ({ ...item }));
    this.members = options.members.map((member) => ({
      ...member,
      status: [...(member.status ?? [])],
    }));
    this.target = options.target;
    this.targetStatus = options.targetStatus;
    this.targetMode = options.targetMode ?? "Single";
    this.columns = options.columns ?? 2;
    this.stuck = options.stuck === true;
    this.heal = options.heal;
    this.listCursor = options.cursor ?? 0;
  }

  protected answerSend(op: string, fields: Fields): Reply {
    if (op === "leave") {
      this.stage = "closed";
      return { ok: true, presses: 1, pos: { state: "Player" } };
    }
    if (op === "pos") {
      return { pos: { state: this.stage === "closed" ? "Player" : "Menu" } };
    }
    if (op === "keys") {
      for (const key of expandKeys(fields)) this.step(key);
      return { ok: true };
    }
    throw new Error(`假道具菜单没有 op「${op}」`);
  }

  protected answerQuery(q: string): Reply {
    if (q === "menu") return { menu: this.menu() };
    if (q === "sample") {
      return {
        sample: {
          party: this.members.map((member) => ({
            name: member.name,
            jobName: member.jobName,
            hp: member.hp,
            maxHp: member.maxHp,
            mp: member.mp ?? 0,
            maxMp: member.maxMp ?? 0,
            status: member.status ?? [],
          })),
        },
      };
    }
    if (q === "items") {
      return {
        items: {
          normal: this.items.map((item) => ({
            name: `<IC_ITEM>${item.name}`,
            count: item.count,
          })),
          important: [],
        },
      };
    }
    if (q === "textinput") return { textinput: { open: false, fields: [] } };
    throw new Error(`假道具菜单没有 query「${q}」`);
  }

  private step(key: string): void {
    if (key === "Tab") {
      this.stage = "top";
      return;
    }
    if (key === "Backspace") {
      this.stage =
        this.stage === "target" || this.stage === "done"
          ? "list"
          : this.stage === "list"
            ? "command"
            : this.stage === "command"
              ? "top"
              : "closed";
      return;
    }
    if (this.stage === "top") {
      if (key === "Down") this.topCursor = Math.min(1, this.topCursor + 1);
      if (key === "Up") this.topCursor = Math.max(0, this.topCursor - 1);
      if (key === "Enter" && this.topCursor === 1) this.stage = "command";
    } else if (this.stage === "command") {
      if (key === "Down") this.commandCursor = Math.min(2, this.commandCursor + 1);
      if (key === "Up") this.commandCursor = Math.max(0, this.commandCursor - 1);
      if (key === "Enter" && this.commandCursor === 0) this.stage = "list";
    } else if (this.stage === "list") {
      if (!this.stuck) this.moveList(key);
      if (key === "Enter") this.stage = "target";
    } else if (this.stage === "target") {
      if (key === "Down")
        this.targetCursor = Math.min(this.members.length - 1, this.targetCursor + 1);
      if (key === "Up") this.targetCursor = Math.max(0, this.targetCursor - 1);
      if (key === "Enter") this.consume();
    }
  }

  private moveList(key: string): void {
    this.listCursor = moveGridCursor(this.listCursor, key, this.items.length, this.columns);
  }

  private selectedName(): string {
    return this.items[this.listCursor]?.name ?? "";
  }

  private consume(): void {
    const item = this.items[this.listCursor];
    if (item !== undefined && item.count > 0) item.count -= 1;
    const targets =
      this.targetMode === "All"
        ? this.members
        : this.members.filter((member) => member.name === this.target);
    for (const member of targets) {
      if (this.targetStatus !== undefined) {
        member.status = (member.status ?? []).filter((status) => status !== this.targetStatus);
      }
      if (this.heal !== undefined) member.hp = Math.min(member.maxHp, member.hp + this.heal);
    }
    this.stage = "done";
  }

  private itemRows(): Reply[] {
    return this.items.map((item) => ({
      name: `<IC_ITEM>${item.name}`,
      count: item.count,
    }));
  }

  private menu(): Reply {
    const commands = [
      { id: "Magic", name: "魔法" },
      { id: "Item", name: "道具" },
    ];
    switch (this.stage) {
      case "closed":
        return { open: false };
      case "top":
        return { open: true, state: "Command", commands, cursor: this.topCursor };
      case "command":
        return {
          open: true,
          state: "Command",
          commands,
          cursor: this.topCursor,
          item: { state: "CommandSelect", commandCursor: this.commandCursor, rows: [] },
        };
      case "list":
        return {
          open: true,
          state: "Item",
          item: {
            state: "UseSelect",
            commandCursor: this.commandCursor,
            rows: this.itemRows(),
            listCursor: this.listCursor,
            selected: this.selectedName(),
          },
        };
      case "target":
      case "done": {
        return {
          open: true,
          state: "Item",
          item: {
            state: "TargetSelect",
            commandCursor: this.commandCursor,
            rows: this.itemRows(),
            listCursor: this.listCursor,
            selected: this.selectedName(),
            targets: this.members.map((member) => ({
              name: member.name,
              hp: member.hp,
              maxHp: member.maxHp,
              mp: member.mp ?? 0,
            })),
            targetCursor: this.targetCursor,
            targetMode: this.targetMode,
          },
        };
      }
    }
  }
}
