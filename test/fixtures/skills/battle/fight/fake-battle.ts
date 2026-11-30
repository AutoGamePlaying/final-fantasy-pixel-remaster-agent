/**
 * A battle the tests can fight with keys (task 14). It is a small state machine shaped like
 * the bridge's `battlemenu` (command list → magic/item list → target cursor), with party HP,
 * MP, statuses, the bag and the battle's item list. It implements GameIO, so the tests drive
 * the real typed client and the real fight loop; data is self-authored.
 *
 * The menu keeps `menuState` at CommandSelecting while a magic/item list is open, exactly as
 * the bridge does; `commandReady` in the fight loop is what notices the open list.
 * Migrated from the old repository's test/fake-battle.ts.
 */

import type { Fields, GameIO, Reply } from "../../../../../src/io/index.ts";
import { battleUnits } from "../../../../../src/skills/battle/record/index.ts";
import { elementOf } from "../../../../../src/skills/battle/rules/index.ts";

export interface FakeAbility {
  readonly name: string;
  readonly mp?: number;
  readonly type?: number;
}

export interface FakeMember {
  readonly name: string;
  hp: number;
  readonly maxHp: number;
  mp: number;
  readonly maxMp?: number;
  status: string[];
  readonly jobName?: string;
  readonly abilities?: readonly FakeAbility[];
  /** The spells the battle magic list draws, in slot order. */
  readonly spells?: readonly string[];
  /** The command that opens the magic list (`白魔法`, `黑魔法`, `召唤`, ...). */
  readonly magicCommand?: string;
}

export interface FakeEnemy {
  readonly name: string;
  readonly id: number;
  hp: number;
  readonly maxHp: number;
  readonly book?: number;
  readonly boss?: boolean;
  /** Elements whose hit raises this enemy's HP instead of lowering it. */
  readonly absorb?: readonly string[];
}

export interface FakeAction {
  readonly actor: string;
  readonly command: string;
  readonly ability: string;
  readonly target: string;
  readonly item: string;
}

export interface FakeBattleOptions {
  readonly party: readonly FakeMember[];
  readonly enemies: readonly FakeEnemy[];
  readonly items?: readonly { readonly name: string; readonly count: number }[];
  readonly maxTurns?: number;
  /** The first N item commands lose their Enter, as the game's list inputWait can (task 41). */
  readonly itemOpenFailures?: number;
  /** Keep the target down after a phoenix down, to model a command still queued in the ATB. */
  readonly reviveOnUse?: boolean;
  /** 11-05: MonsterParty.NotEscape, visible as `notEscape` in the battle menu. */
  readonly notEscape?: boolean;
  /** 11-05: L1+R1 ends the battle after this many fake milliseconds; 0 never escapes. */
  readonly fleeAfterMs?: number;
  /** Task 104: sample.timer.active; absent models a sample that does not report a timer. */
  readonly timerActive?: boolean;
  readonly timerSeconds?: number;
  /** True when the battle magic list is the EnemyAll target window. */
  readonly targetAll?: boolean;
}

type Phase = "command" | "items" | "ability" | "enemy" | "ally";

type Call =
  | { readonly kind: "send"; readonly op: string; readonly fields: Fields }
  | { readonly kind: "query"; readonly q: string; readonly fields: Fields };

export class FakeBattle implements GameIO {
  readonly calls: Call[] = [];
  readonly party: FakeMember[];
  readonly enemies: FakeEnemy[];
  readonly actions: FakeAction[] = [];
  readonly bag: { name: string; count: number }[];
  readonly holds: { readonly key: string; readonly down: boolean }[] = [];
  itemOpens = 0;
  private readonly maxTurns: number;
  private itemOpenFailures: number;
  private readonly reviveOnUse: boolean;
  readonly notEscape: boolean;
  private readonly fleeAfterMs: number;
  private readonly timerActive: boolean;
  private readonly timerSeconds: number;
  private readonly targetAll: boolean;
  private clock = 0;
  private fleeStartedAt: number | null = null;
  private readonly fleeHeld = new Set<string>();
  private phase: Phase = "command";
  private actorIndex = 0;
  private cursor = 0;
  private itemCursor = 0;
  private abilityCursor = 0;
  private targetCursor = 0;
  private waiting = false;
  private ended = false;
  private defence = false;
  private rowChange = false;
  private pending: "item" | "spell" | null = null;

  constructor(options: FakeBattleOptions) {
    this.party = options.party.map((member) => ({
      ...member,
      status: [...member.status],
      spells: [...(member.spells ?? [])],
    }));
    this.enemies = options.enemies.map((enemy) => ({ ...enemy }));
    this.bag = (options.items ?? []).map((item) => ({ ...item }));
    this.maxTurns = options.maxTurns ?? 6;
    this.itemOpenFailures = options.itemOpenFailures ?? 0;
    this.reviveOnUse = options.reviveOnUse ?? true;
    this.notEscape = options.notEscape ?? false;
    this.fleeAfterMs = options.fleeAfterMs ?? 0;
    this.timerActive = options.timerActive ?? false;
    this.timerSeconds = options.timerSeconds ?? 0;
    this.targetAll = options.targetAll ?? false;
  }

  send(op: string, fields: Fields = {}): Promise<Reply> {
    this.calls.push({ kind: "send", op, fields });
    switch (op) {
      case "keys":
        for (const key of expandKeys(fields)) this.press(key);
        return Promise.resolve({ ok: true });
      case "hold":
        this.hold(fields);
        return Promise.resolve({ ok: true });
      case "stop":
        this.fleeHeld.clear();
        return Promise.resolve({ ok: true });
      case "pos":
        return Promise.resolve({ pos: this.position() });
      case "wait":
        return Promise.resolve({ ok: true, pos: this.position() });
      case "leave":
        return Promise.resolve({ ok: true, presses: 1, pos: { state: "Player" } });
      default:
        return Promise.reject(new Error(`假战斗没有 op「${op}」`));
    }
  }

  query(q: string): Promise<Reply> {
    this.calls.push({ kind: "query", q, fields: {} });
    switch (q) {
      case "battlemenu":
        return Promise.resolve({ battlemenu: this.menu() });
      case "sample":
        return Promise.resolve({ sample: this.sample() });
      case "items":
        return Promise.resolve({
          items: {
            normal: this.bag.map((item) => ({ name: item.name, count: item.count })),
            important: [],
          },
        });
      default:
        return Promise.reject(new Error(`假战斗没有 query「${q}」`));
    }
  }

  runPs(): Promise<string> {
    return Promise.reject(new Error("离线不可用"));
  }

  sleep(ms: number): Promise<void> {
    this.clock += ms;
    return Promise.resolve();
  }

  now(): number {
    return this.clock;
  }

  /** Every key sequence sent, in order. */
  keys(): string[][] {
    const out: string[][] = [];
    for (const call of this.calls) {
      if (call.kind === "send" && call.op === "keys") out.push(keyList(call.fields));
    }
    return out;
  }

  /** Every key, flattened. */
  allKeys(): string[] {
    return this.keys().flat();
  }

  itemCount(name: string): number {
    return this.bag.find((item) => item.name === name)?.count ?? 0;
  }

  private endedNow(): boolean {
    return this.ended || this.actions.length >= this.maxTurns;
  }

  private current(): FakeMember | undefined {
    return this.party[this.actorIndex];
  }

  private nextActor(): void {
    for (let step = 1; step <= this.party.length; step++) {
      const index = (this.actorIndex + step) % this.party.length;
      const member = this.party[index];
      if (member !== undefined && member.hp > 0) {
        this.actorIndex = index;
        return;
      }
    }
    this.ended = true;
  }

  private position(): Reply {
    return this.ended
      ? { state: "Player", map: 1, cell: [1, 1], battle: false }
      : { state: "Battle", map: 1, cell: [1, 1], battle: true };
  }

  private sample(): Reply {
    return {
      scene: { name: "Field", state: this.ended ? "Player" : "Battle" },
      user: { mapId: 1, areaText: "测试原野", locationText: "" },
      party: this.party.map((member) => ({
        name: member.name,
        hp: member.hp,
        maxHp: member.maxHp,
        mp: member.mp,
        maxMp: member.maxMp ?? member.mp,
        jobName: member.jobName,
        status: member.status,
        ...(member.abilities === undefined ? {} : { abilities: member.abilities }),
      })),
      battle: {
        active: !this.ended,
        atb: null,
        enemies: this.enemies.map((enemy) => ({
          name: enemy.name,
          id: enemy.id,
          book: enemy.book ?? null,
          hp: enemy.hp,
          maxHp: enemy.maxHp,
          mp: 0,
          status: [],
          boss: enemy.boss === true,
        })),
        players: this.party.map((member) => ({
          name: member.name,
          hp: member.hp,
          maxHp: member.maxHp,
          mp: member.mp,
          status: member.status,
        })),
        notEscape: this.notEscape,
        boss: this.enemies.some((enemy) => enemy.boss === true),
      },
      ...(this.timerActive ? { timer: { active: true, seconds: this.timerSeconds } } : {}),
    };
  }

  private menu(): Reply {
    if (this.endedNow()) return { battle: false };
    if (
      this.fleeAfterMs > 0 &&
      !this.notEscape &&
      !this.enemies.some((enemy) => enemy.boss === true) &&
      this.fleeStartedAt !== null &&
      this.now() - this.fleeStartedAt >= this.fleeAfterMs
    ) {
      this.ended = true;
      return { battle: false };
    }
    const common: Record<string, unknown> = {
      battle: true,
      actor: this.current()?.name ?? "",
      commands: this.commands(),
      cursor: this.cursor,
      players: this.party.map((member) => ({
        name: member.name,
        hp: member.hp,
        maxHp: member.maxHp,
        mp: member.mp,
        status: member.status,
      })),
      enemies: this.enemies.map((enemy) => ({
        name: enemy.name,
        id: enemy.id,
        book: enemy.book ?? null,
        hp: enemy.hp,
        maxHp: enemy.maxHp,
        boss: enemy.boss === true,
      })),
      boss: this.enemies.some((enemy) => enemy.boss === true),
      notEscape: this.notEscape,
    };
    common.menuState = "CommandSelecting";
    common.commandState = this.defence ? "Defence" : this.rowChange ? "Change" : "CommandSelecting";
    if (this.waiting) {
      // One reading without the command list: the game is between turns / animating.
      this.waiting = false;
      return {
        battle: true,
        menuState: "Waiting",
        actor: null,
        players: common.players,
        enemies: common.enemies,
      };
    }
    if (this.phase === "items") {
      common.itemState = "UseSelect";
      common.items = this.bag.map((item) => ({ name: item.name, count: item.count }));
      common.itemCursor = this.itemCursor;
    }
    if (this.phase === "ability") {
      const spells = this.current()?.spells ?? [];
      common.abilityState = "AbilitySelecting";
      common.abilities = spells.map((name, index) => ({
        id: index + 1,
        name,
        mp: this.spellCost(name),
      }));
      common.shown = common.abilities;
      common.abilityCursor = this.abilityCursor;
    }
    if (this.phase === "enemy") {
      common.target = {
        state: this.targetAll && this.pending === "spell" ? "EnemyAll" : "Enemys",
        cursor: this.targetCursor,
      };
    }
    if (this.phase === "ally") common.target = { state: "Players", cursor: this.targetCursor };
    return common;
  }

  private commands(): Reply[] {
    if (this.defence) return [{ name: "防御", enabled: true }];
    if (this.rowChange) return [{ name: "换列", enabled: true }];
    const spells = this.current()?.spells ?? [];
    const list: Reply[] = [
      { name: "攻击", enabled: true },
      { name: "道具", enabled: true },
    ];
    if (spells.length > 0) list.push({ name: this.magicCommand(), enabled: true });
    return list;
  }

  private magicCommand(): string {
    return this.current()?.magicCommand ?? "白魔法";
  }

  private spellCost(name: string): number {
    const ability = this.current()?.abilities?.find((entry) => entry.name === name);
    return ability?.mp ?? 0;
  }

  private hold(fields: Fields): void {
    const key = typeof fields.key === "string" ? fields.key : "";
    if (key === "") return;
    const down = fields.down !== false;
    this.holds.push({ key, down });
    if (!down) {
      this.fleeHeld.delete(key);
      return;
    }
    this.fleeHeld.add(key);
    if (this.fleeHeld.has("PadL1") && this.fleeHeld.has("PadR1")) {
      this.fleeStartedAt ??= this.now();
    }
  }

  private press(key: string): void {
    if (this.endedNow()) return;
    if (this.phase === "command") {
      this.pressCommand(key);
      return;
    }
    if (key === "Backspace") {
      this.phase = "command";
      this.targetCursor = 0;
      this.pending = null;
      return;
    }
    if (this.phase === "items") {
      this.pressItems(key);
      return;
    }
    if (this.phase === "ability") {
      this.pressAbility(key);
      return;
    }
    this.pressTarget(key);
  }

  private pressCommand(key: string): void {
    const commands = this.commands();
    // `防御` (Defend) sits behind Right on the command list (bridge commandState Defence), 10-20.
    if (key === "Right" && !this.defence) {
      this.defence = true;
      this.cursor = 0;
      return;
    }
    if (key === "Left" && !this.rowChange) {
      this.rowChange = true;
      this.cursor = 0;
      return;
    }
    if (key === "Down" || key === "Right") {
      this.cursor = Math.min(commands.length - 1, this.cursor + 1);
      return;
    }
    if (key === "Up" || key === "Left") {
      this.cursor = Math.max(0, this.cursor - 1);
      return;
    }
    if (key !== "Enter") return;
    const command = commands[this.cursor]?.name;
    if (command === "攻击") {
      this.phase = "enemy";
      this.targetCursor = 0;
    } else if (command === "道具") {
      this.itemOpens += 1;
      if (this.itemOpenFailures > 0) {
        this.itemOpenFailures -= 1;
        return;
      }
      this.phase = "items";
      this.itemCursor = 0;
    } else if (command === this.magicCommand()) {
      this.phase = "ability";
      this.abilityCursor = 0;
    } else if (command === "防御" || command === "换列") {
      this.finish(command, "", this.current()?.name ?? "");
    }
  }

  private pressItems(key: string): void {
    if (key === "Down" || key === "Right") {
      this.itemCursor = Math.min(this.bag.length - 1, this.itemCursor + 1);
      return;
    }
    if (key === "Up" || key === "Left") {
      this.itemCursor = Math.max(0, this.itemCursor - 1);
      return;
    }
    if (key !== "Enter") return;
    const item = this.bag[this.itemCursor];
    if (item === undefined || item.count <= 0) return;
    this.phase = "ally";
    this.pending = "item";
    this.targetCursor = this.actorIndex;
  }

  private pressAbility(key: string): void {
    const spells = this.current()?.spells ?? [];
    if (key === "Down" || key === "Right") {
      this.abilityCursor = Math.min(spells.length - 1, this.abilityCursor + 1);
      return;
    }
    if (key === "Up" || key === "Left") {
      this.abilityCursor = Math.max(0, this.abilityCursor - 1);
      return;
    }
    if (key !== "Enter") return;
    const spell = spells[this.abilityCursor] ?? "";
    this.phase = this.spellSide(spell) === "enemy" ? "enemy" : "ally";
    this.pending = "spell";
    this.targetCursor = 0;
  }

  private pressTarget(key: string): void {
    if (this.phase === "enemy" && this.targetAll && this.pending === "spell") {
      if (key !== "Enter") return;
      for (const enemy of this.enemies.filter((item) => item.hp > 0)) {
        this.damageEnemy(enemy, this.currentSpell());
      }
      this.finish(this.magicCommand(), this.currentSpell(), "全体敌人");
      return;
    }
    const count = this.phase === "enemy" ? this.enemies.length : this.party.length;
    if (key === "Down" || key === "Right") {
      this.targetCursor = Math.min(count - 1, this.targetCursor + 1);
      return;
    }
    if (key === "Up" || key === "Left") {
      this.targetCursor = Math.max(0, this.targetCursor - 1);
      return;
    }
    if (key !== "Enter") return;
    if (this.phase === "enemy") {
      const enemy = this.enemies[this.targetCursor];
      if (enemy !== undefined && this.pending === null) {
        enemy.hp = Math.max(0, enemy.hp - 10);
        this.finish("攻击", "", enemy.name);
        return;
      }
      if (enemy !== undefined) this.castEnemy(enemy);
      return;
    }
    if (this.pending === "item") {
      this.useItem();
      return;
    }
    this.castAlly();
  }

  private currentSpell(): string {
    const spells = this.current()?.spells ?? [];
    return spells[this.abilityCursor] ?? "";
  }

  private spellSide(spell: string): "ally" | "enemy" {
    return /治疗|救疗|回复|复活|护盾/u.test(spell) ? "ally" : "enemy";
  }

  private damageEnemy(enemy: FakeEnemy, spell: string): void {
    const element = elementOf(spell);
    if (element !== null && enemy.absorb?.includes(element) === true) {
      enemy.hp = Math.min(enemy.maxHp, enemy.hp + 10);
      return;
    }
    enemy.hp = Math.max(0, enemy.hp - 10);
  }

  private castEnemy(enemy: FakeEnemy): void {
    const spell = this.currentSpell();
    this.damageEnemy(enemy, spell);
    this.finish(this.magicCommand(), spell, enemy.name);
  }

  private castAlly(): void {
    const spell = this.currentSpell();
    const target = this.party[this.targetCursor];
    if (target === undefined) return;
    if (spell.includes("复活")) {
      target.hp = Math.max(1, Math.floor(target.maxHp / 4));
      target.status = target.status.filter((status) => !status.includes("战斗不能"));
    } else if (spell.includes("护盾")) {
      if (!target.status.includes("魔法护盾")) target.status.push("魔法护盾");
    } else {
      target.hp = Math.min(target.maxHp, target.hp + 30);
    }
    this.finish(this.magicCommand(), spell, target.name);
  }

  private useItem(): void {
    const item = this.bag[this.itemCursor];
    const target = this.party[this.targetCursor];
    if (item === undefined || target === undefined || item.count <= 0) return;
    item.count -= 1;
    if (item.name.includes("不死鸟") || item.name.includes("凤凰")) {
      if (target.hp <= 0 && this.reviveOnUse) {
        target.hp = Math.max(1, Math.floor(target.maxHp / 4));
        target.status = target.status.filter((status) => !status.includes("战斗不能"));
      }
    } else if (item.name.includes("恢复药")) {
      target.hp = Math.min(target.maxHp, target.hp + 50);
    } else {
      for (const [ailment, cure] of Object.entries(CURES)) {
        if (cure !== "" && (item.name.includes(cure) || cure.includes(item.name))) {
          target.status = target.status.filter((status) => !status.includes(ailment));
        }
      }
    }
    this.finish("道具", item.name, target.name);
  }

  private finish(command: string, ability: string, target: string): void {
    this.actions.push({
      actor: this.current()?.name ?? "",
      command,
      ability,
      target,
      item: command === "道具" ? ability : "",
    });
    this.phase = "command";
    this.cursor = 0;
    this.targetCursor = 0;
    this.pending = null;
    this.defence = false;
    this.rowChange = false;
    this.waiting = true;
    this.nextActor();
  }
}

function keyList(fields: Fields): string[] {
  const raw = fields.keys;
  if (!Array.isArray(raw)) return [];
  return raw.filter((key): key is string => typeof key === "string");
}

function expandKeys(fields: Fields): string[] {
  const out: string[] = [];
  for (const spec of keyList(fields)) {
    const [key = "", count] = spec.split("*");
    const times = count === undefined ? 1 : Number(count);
    for (let i = 0; i < times; i++) out.push(key);
  }
  return out;
}

const CURES: Readonly<Record<string, string>> = {
  毒: "解毒药",
  黑暗: "眼药",
  石化: "金针",
  青蛙: "少女之吻",
  迷你: "木槌",
  沉默: "回音草",
};

/** The rows battle-record expects, for building a session around a FakeBattle. */
export function startRows(battle: FakeBattle): {
  readonly party: readonly import("../../../../../src/skills/battle/record/index.ts").BattleUnit[];
  readonly enemies: readonly import("../../../../../src/skills/battle/record/index.ts").BattleUnit[];
} {
  const players = battle.party.map((member) => ({
    name: member.name,
    id: null,
    book: null,
    hp: member.hp,
    maxHp: member.maxHp,
    mp: member.mp,
    status: [...member.status],
    boss: false,
  }));
  const enemies = battle.enemies.map((enemy) => ({
    name: enemy.name,
    id: enemy.id,
    book: enemy.book ?? null,
    hp: enemy.hp,
    maxHp: enemy.maxHp,
    mp: 0,
    status: [],
    boss: enemy.boss === true,
  }));
  return {
    party: battleUnits(players),
    enemies: battleUnits(enemies),
  };
}
