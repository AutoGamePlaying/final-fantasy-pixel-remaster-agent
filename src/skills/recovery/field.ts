/**
 * Field recovery for the chapter executor (task 17): revive the fallen, heal HP with magic or
 * items, refill a healer's MP with Ether, spend an Elixir only as the emergency layer, use a
 * tent/cottage on a save circle, and cure ailments. This is the field part of the old
 * `Game.planHeal`; inns and restore points stay in `skills/recovery/points` and `inn`
 * (docs/game-split.md §2.2 `planHeal`, §4 `skills/recovery`, §5 task D).
 *
 * The result is a discriminated union. Each action carries the menu's display line as text and
 * the HP/MP/status/bag changes read back after it, so a caller can log evidence without parsing
 * Chinese. An unreadable party or bag is a different result from "nothing usable", and an
 * action whose effect cannot be seen is reported as unverified rather than as success
 * (docs/migration-plan.md §6 M5, docs/game-split.md §7 items 4 and 8).
 *
 * Dated field experience kept from the old `skills/battle.ts` `patchUp`:
 * - 10-27: Eye Drops sat unused while the party was blind; cures are not optional.
 * - 11-11: after the Siren fight two members were down and the bag had no healing item, and the
 *   old fallback did nothing. Missing means must be reported, not mistaken for success.
 * - 11-12: Ether refills a healer below 30% MP before the next healing pass; Elixir is used only
 *   while someone is under 35%, never on a healthy party.
 * - 11-12: a boss preparation heal uses the 95% line, not the chapter's 40% walking line (Bartz
 *   entered a boss at 49%); the caller passes that through `minimumHpPercent`.
 */

import type { GameIO, PartyMember } from "../../io/index.ts";
import { describeError } from "../../shared/index.ts";
import {
  CURES,
  FAMILIES,
  canHealMember,
  defaultCatalog,
  isReviveAction,
  statuses,
} from "../battle/rules/index.ts";
import { menuContext, type MenuContext } from "../menu/context.ts";
import { cast, useItem } from "../menu/menu.ts";

const DEFAULT_FULL_HP_PERCENT = 95;
const DEFAULT_MINIMUM_HP_PERCENT = 30;
const DEFAULT_MP_RESERVE_PERCENT = 0;
const DEFAULT_EMERGENCY_HP_PERCENT = 35;
const DEFAULT_ETHER_MP_PERCENT = 30;
const DEFAULT_TENT_MP_PERCENT = 30;
const DEFAULT_ATTEMPTS = 4;
const DEFAULT_ELIXIR_USES = 10;

/** Task 91: how much HP a healing spell is expected to restore per MP. */
const HEAL_PER_MP = 12;

// The old `planHeal` used battle.ts's narrower list, not the rule engine's ["…", "药"]:
// the bare "药" also matches `圣灵药` (Elixir) and `解毒药` (Antidote), which are not ordinary healing items.
const HEAL_ITEMS: readonly string[] = ["恢复药", "高级恢复药", "Potion", "Hi-Potion"];
const ETHER_ITEMS: readonly string[] = ["以太药", "エーテル", "Ether"];
const ELIXIR_ITEMS: readonly string[] = ["圣灵药", "エリクサー", "Elixir"];
const TENT_ITEMS: readonly string[] = ["帐篷", "小屋", "Tent", "Cottage"];
const WHITE_MAGE = "白魔法师";
const HEALER_JOBS: readonly string[] = ["白魔法师", "红魔法师", "赤魔法师"];

export interface HealPartyOptions {
  /** Every living member should reach this HP percentage (default 95, old `healFullPercent`). */
  readonly fullHpPercent?: number;
  /**
   * The chapter's walking floor: below this the party still needs a point (default 30, old
   * `planHeal` `belowPct`). A boss preparation passes 95 so items are spent up to that line.
   */
  readonly minimumHpPercent?: number;
  /** Keep this share of a caster's max MP after a healing cast (default 0, as `planHeal`). */
  readonly mpReservePercent?: number;
  /** A healing item is spent only below this HP percentage (default `minimumHpPercent`). */
  readonly itemHpPercent?: number;
  /** The emergency layer (Ether/Elixir) starts below this HP percentage (default 35). */
  readonly emergencyHpPercent?: number;
  /** Ether goes to a healer below this share of max MP (default 30). */
  readonly etherMpPercent?: number;
  /** A tent is also used when someone's MP is below this share (default 30). */
  readonly tentMpPercent?: number;
  /**
   * Allow a tent/cottage. The caller passes true only while standing on a save point or rest
   * circle; a tent cannot be used in the open (default false).
   */
  readonly allowTent?: boolean;
  /** Casts/items per healing pass (default 4, the old `patchUp` argument). */
  readonly attempts?: number;
  /**
   * Wait for the battle scene to end before reading the party (default true, old `healParty`).
   * `patchUp` waits with its own transport timeout instead, so it passes false.
   */
  readonly waitForBattleEnd?: boolean;
  /** Receives each action's display line as it happens (default no-op). */
  readonly say?: (line: string) => void;
  /** Passed to the item menu for its activity log (old `patchUp`'s `report`). */
  readonly report?: (message: string) => void;
}

/** A member as read before or after recovery; HP is never null here, unreadable is a result. */
export interface MemberSnapshot {
  readonly name: string;
  readonly hp: number;
  readonly maxHp: number;
  readonly mp: number | null;
  readonly maxMp: number | null;
  readonly jobName: string | null;
  readonly statuses: readonly string[];
  /** Null when an older bridge did not send the list at all; [] means nothing learned. */
  readonly abilities: readonly MemberAbility[] | null;
}

export interface MemberAbility {
  readonly name: string | null;
  readonly mp: number | null;
}

export interface PartySnapshot {
  readonly members: readonly MemberSnapshot[];
}

export type RecoveryEvidence =
  | {
      readonly kind: "hp";
      readonly member: string;
      readonly before: number;
      readonly after: number;
    }
  | {
      readonly kind: "mp";
      readonly member: string;
      readonly before: number | null;
      readonly after: number | null;
    }
  | {
      readonly kind: "status";
      readonly member: string;
      readonly before: readonly string[];
      readonly after: readonly string[];
    }
  | {
      readonly kind: "bag";
      readonly item: string;
      readonly before: number;
      readonly after: number;
    };

export type RecoveryActionKind = "revive" | "heal" | "cure" | "ether" | "elixir" | "tent";

export interface RecoveryAction {
  readonly purpose: RecoveryActionKind;
  readonly way: "item" | "spell";
  /** The item or spell name the game's menu used. */
  readonly name: string;
  readonly caster: string | null;
  readonly target: string;
  /** The menu primitive's Chinese line, or its error; display only. */
  readonly detail: string;
  /** Changes observed by reading the party and bag again after the action. */
  readonly evidence: readonly RecoveryEvidence[];
  /** False when the menu refused, or when the read-back showed none of the expected effect. */
  readonly verified: boolean;
}

/** What the party still lacks when no action could be taken at all. */
export type RecoveryNeed = "revive" | "heal" | "cure" | "tent";

export type RecoveryBlocker =
  | { readonly kind: "unverified"; readonly actions: readonly number[] }
  | { readonly kind: "fallen"; readonly names: readonly string[] }
  | {
      readonly kind: "below-floor";
      readonly names: readonly string[];
      readonly lowestPercent: number;
      readonly floorPercent: number;
    }
  | {
      readonly kind: "ailment";
      readonly names: readonly string[];
      readonly ailments: readonly string[];
    };

export type ReadStage = "party" | "bag" | "after";

interface ResultBase {
  readonly before: PartySnapshot | null;
  readonly after: PartySnapshot | null;
  readonly actions: readonly RecoveryAction[];
  readonly evidence: readonly RecoveryEvidence[];
  readonly detail: string;
}

export interface HealedResult extends ResultBase {
  readonly kind: "healed";
  readonly before: PartySnapshot;
  readonly after: PartySnapshot;
  /** True when every living member also reached `fullHpPercent`. */
  readonly fullyHealed: boolean;
}

export interface NotNeededResult extends ResultBase {
  readonly kind: "not-needed";
  readonly before: PartySnapshot;
  readonly after: PartySnapshot;
  readonly reason: "full" | "above-threshold";
  readonly fullyHealed: true;
}

export interface NoMeansResult extends ResultBase {
  readonly kind: "no-means";
  readonly before: PartySnapshot;
  readonly after: PartySnapshot;
  readonly missing: readonly RecoveryNeed[];
}

export interface IncompleteResult extends ResultBase {
  readonly kind: "incomplete";
  readonly before: PartySnapshot;
  readonly after: PartySnapshot;
  readonly blockers: readonly RecoveryBlocker[];
}

export interface UnreadableResult extends ResultBase {
  readonly kind: "unreadable";
  readonly stage: ReadStage;
  readonly error: string;
}

export type HealPartyResult =
  HealedResult | NotNeededResult | NoMeansResult | IncompleteResult | UnreadableResult;

interface Settings {
  readonly fullHpPercent: number;
  readonly minimumHpPercent: number;
  readonly mpReservePercent: number;
  readonly itemHpPercent: number;
  readonly emergencyHpPercent: number;
  readonly etherMpPercent: number;
  readonly tentMpPercent: number;
  readonly allowTent: boolean;
  readonly attempts: number;
  readonly waitForBattleEnd: boolean;
  readonly say: (line: string) => void;
  readonly report: ((message: string) => void) | undefined;
}

interface HealChoice {
  readonly caster: string;
  readonly spell: string;
  readonly cost: number;
}

interface NamedSpell {
  readonly name: string;
  readonly spell: string;
  readonly cost: number;
}

interface ActionRequest {
  readonly purpose: RecoveryActionKind;
  readonly way: "item" | "spell";
  readonly name: string;
  readonly caster: string | null;
  readonly target: string;
  readonly ailment: string | null;
}

interface ActionResult {
  readonly action: RecoveryAction;
  readonly party: PartySnapshot;
  readonly bag: Readonly<Record<string, number>>;
}

class ReadFailure extends Error {
  readonly stage: ReadStage;

  constructor(stage: ReadStage, message: string) {
    super(message);
    this.name = "ReadFailure";
    this.stage = stage;
  }
}

/**
 * Bring the field party back to the configured line. The caller decides whether the result is
 * acceptable: `healed` means no one is down, no curable ailment remains, and the lowest living
 * member is at or above `minimumHpPercent`; `no-means` means nothing usable was held; an
 * unreadable party/bag is `unreadable` and must not be treated as either.
 */
export async function healParty(
  io: GameIO,
  options: HealPartyOptions = {},
): Promise<HealPartyResult> {
  const settings = normalizeOptions(options);
  const context = menuContext(io);
  // Old patchUp waited for the battle scene to end before reading the party (task 91). patchUp
  // now does that wait with its own transport timeout and passes waitForBattleEnd: false.
  if (settings.waitForBattleEnd) await context.client.wait(30_000);
  let before: PartySnapshot;
  try {
    before = await readParty(context);
  } catch (error) {
    if (isAbortError(error)) throw error;
    if (error instanceof ReadFailure) {
      return unreadableResult("party", null, null, [], [], error.message);
    }
    throw error;
  }
  if (!needsAnything(before, settings)) {
    return notNeededResult(before, before, reasonsForNoNeed(before));
  }
  let bag: Readonly<Record<string, number>>;
  try {
    bag = await readBag(context);
  } catch (error) {
    if (isAbortError(error)) throw error;
    if (error instanceof ReadFailure) {
      return unreadableResult("bag", before, null, [], [], error.message);
    }
    throw error;
  }

  const actions: RecoveryAction[] = [];
  const missing = new Set<RecoveryNeed>();
  let party = before;
  let evidence: readonly RecoveryEvidence[] = [];

  const apply = async (request: ActionRequest): Promise<RecoveryAction> => {
    const result = await performAction(context, io, request, party, bag, settings.report);
    actions.push(result.action);
    party = result.party;
    bag = result.bag;
    evidence = actions.flatMap((action) => action.evidence);
    settings.say(result.action.detail);
    return result.action;
  };

  try {
    for (const fallen of fallenMembers(party)) {
      let revived = false;
      const item = findReviveItem(bag);
      if (item !== undefined) {
        const action = await apply({
          purpose: "revive",
          way: "item",
          name: item,
          caster: null,
          target: fallen.name,
          ailment: null,
        });
        revived = action.verified;
      }
      if (!revived) {
        const caster = findReviveCaster(party);
        if (caster !== null) {
          const action = await apply({
            purpose: "revive",
            way: "spell",
            name: caster.spell,
            caster: caster.name,
            target: fallen.name,
            ailment: null,
          });
          revived = action.verified;
        }
      }
      if (!revived) missing.add("revive");
    }

    for (let i = 0; i < settings.attempts; i++) {
      const patient = lowestLivingBelow(party, settings.fullHpPercent);
      if (patient === undefined) break;
      const choice = chooseHeal(party, patient, settings);
      if (choice === null) break;
      await apply({
        purpose: "heal",
        way: "spell",
        name: choice.spell,
        caster: choice.caster,
        target: patient.name,
        ailment: null,
      });
    }

    if (settings.allowTent && tentNeeded(party, settings)) {
      const tent = findHeld(bag, TENT_ITEMS);
      const patient = party.members[0];
      if (tent === undefined) {
        missing.add("tent");
      } else if (patient !== undefined) {
        await apply({
          purpose: "tent",
          way: "item",
          name: tent,
          caster: null,
          target: patient.name,
          ailment: null,
        });
      }
    }

    for (let i = 0; i < settings.attempts; i++) {
      const patient = lowestLivingBelow(party, settings.itemHpPercent);
      if (patient === undefined) break;
      const item = findHeld(bag, HEAL_ITEMS);
      if (item === undefined) {
        missing.add("heal");
        break;
      }
      await apply({
        purpose: "heal",
        way: "item",
        name: item,
        caster: null,
        target: patient.name,
        ailment: null,
      });
    }

    // 11-12: Ether refills a healer who cannot cast, then the normal healing pass runs again.
    // Only then Elixir is tried, and only while someone is still below the emergency line.
    if (lowestLivingBelow(party, settings.emergencyHpPercent) !== undefined) {
      const ether = findHeld(bag, ETHER_ITEMS);
      const healer = emergencyHealer(party, settings);
      if (ether !== undefined && healer !== undefined) {
        await apply({
          purpose: "ether",
          way: "item",
          name: ether,
          caster: null,
          target: healer.name,
          ailment: null,
        });
        for (let i = 0; i < settings.attempts; i++) {
          const patient = lowestLivingBelow(party, settings.emergencyHpPercent);
          if (patient === undefined) break;
          const choice = chooseHeal(party, patient, settings);
          if (choice === null) break;
          await apply({
            purpose: "heal",
            way: "spell",
            name: choice.spell,
            caster: choice.caster,
            target: patient.name,
            ailment: null,
          });
        }
      }
      for (let i = 0; i < DEFAULT_ELIXIR_USES; i++) {
        const patient = lowestLivingBelow(party, settings.emergencyHpPercent);
        if (patient === undefined) break;
        const elixir = findHeld(bag, ELIXIR_ITEMS);
        if (elixir === undefined) break;
        const action = await apply({
          purpose: "elixir",
          way: "item",
          name: elixir,
          caster: null,
          target: patient.name,
          ailment: null,
        });
        if (!action.verified) break;
      }
    }

    // 10-27: Eye Drops sat in the bag while the party was blind. White magic first, then the
    // item; a cure the party does not hold is reported, never silently skipped.
    for (const [ailment, [spell, item]] of Object.entries(CURES)) {
      for (let i = 0; i < settings.attempts; i++) {
        const patient = party.members.find(
          (member) => member.hp > 0 && hasAilment(member, ailment),
        );
        if (patient === undefined) break;
        let cured = false;
        if (spell !== null) {
          const caster = findCureCaster(party, spell);
          if (caster !== null) {
            const action = await apply({
              purpose: "cure",
              way: "spell",
              name: caster.spell,
              caster: caster.name,
              target: patient.name,
              ailment,
            });
            cured = action.verified;
          }
        }
        if (!cured && item !== "") {
          const held = findHeld(bag, [item]);
          if (held !== undefined) {
            const action = await apply({
              purpose: "cure",
              way: "item",
              name: held,
              caster: null,
              target: patient.name,
              ailment,
            });
            cured = action.verified;
          }
        }
        if (!cured) {
          missing.add("cure");
          break;
        }
      }
    }
  } catch (error) {
    if (isAbortError(error)) throw error;
    if (error instanceof ReadFailure) {
      return unreadableResult(error.stage, before, null, actions, evidence, error.message);
    }
    throw error;
  }

  const unverified = actions
    .map((action, index) => (action.verified ? 0 : index + 1))
    .filter((index) => index > 0);
  const fallen = fallenMembers(party);
  const belowFloor = party.members.filter(
    (member) => member.hp > 0 && hpPercent(member) < settings.minimumHpPercent,
  );
  const ailing = party.members.filter(
    (member) => member.hp > 0 && curableAilments(member).length > 0,
  );

  const blockers: RecoveryBlocker[] = [];
  if (unverified.length > 0) {
    blockers.push({ kind: "unverified", actions: unverified });
  }
  if (fallen.length > 0) {
    blockers.push({
      kind: "fallen",
      names: fallen.map((member) => member.name),
    });
  }
  if (belowFloor.length > 0) {
    const lowest = lowestLiving(party);
    blockers.push({
      kind: "below-floor",
      names: belowFloor.map((member) => member.name),
      lowestPercent: lowest === undefined ? 0 : Math.floor(hpPercent(lowest)),
      floorPercent: settings.minimumHpPercent,
    });
  }
  if (ailing.length > 0) {
    blockers.push({
      kind: "ailment",
      names: ailing.map((member) => member.name),
      ailments: [...new Set(ailing.flatMap((member) => curableAilments(member)))],
    });
  }

  if (actions.length === 0) {
    const needs = currentNeeds(party, settings);
    if (needs.size === 0) {
      return notNeededResult(before, party, reasonsForNoNeed(party));
    }
    const allMissing = [...new Set([...missing, ...needs])];
    return {
      kind: "no-means",
      before,
      after: party,
      actions,
      evidence,
      missing: allMissing,
      detail: `${missingText(allMissing)}；${stateText(party, settings)}`,
    };
  }
  if (blockers.length > 0) {
    return {
      kind: "incomplete",
      before,
      after: party,
      actions,
      evidence,
      blockers,
      detail: `${blockerText(blockers)}；${actionText(actions)}`,
    };
  }

  const fullyHealed = party.members.every(
    (member) => member.hp <= 0 || hpPercent(member) >= settings.fullHpPercent,
  );
  return {
    kind: "healed",
    before,
    after: party,
    actions,
    evidence,
    fullyHealed,
    detail: fullyHealed
      ? `野外回复完成：${actionText(actions)}`
      : `野外手段用完，最低 ${lowestText(party)}，仍低于 ${settings.fullHpPercent}%，` +
        `但高于 ${settings.minimumHpPercent}% 底线`,
  };
}

function normalizeOptions(options: HealPartyOptions): Settings {
  const minimumHpPercent = clampPercent(options.minimumHpPercent, DEFAULT_MINIMUM_HP_PERCENT);
  return {
    fullHpPercent: clampPercent(options.fullHpPercent, DEFAULT_FULL_HP_PERCENT),
    minimumHpPercent,
    mpReservePercent: clampReservePercent(options.mpReservePercent),
    itemHpPercent: clampPercent(options.itemHpPercent, minimumHpPercent),
    emergencyHpPercent: clampPercent(options.emergencyHpPercent, DEFAULT_EMERGENCY_HP_PERCENT),
    etherMpPercent: clampPercent(options.etherMpPercent, DEFAULT_ETHER_MP_PERCENT),
    tentMpPercent: clampPercent(options.tentMpPercent, DEFAULT_TENT_MP_PERCENT),
    allowTent: options.allowTent === true,
    attempts: Math.max(1, Math.trunc(options.attempts ?? DEFAULT_ATTEMPTS)),
    waitForBattleEnd: options.waitForBattleEnd !== false,
    say: options.say ?? (() => undefined),
    report: options.report,
  };
}

function clampPercent(value: number | undefined, fallback: number): number {
  if (value === undefined || !Number.isFinite(value)) return fallback;
  return Math.max(1, Math.min(100, Math.trunc(value)));
}

function clampReservePercent(value: number | undefined): number {
  if (value === undefined || !Number.isFinite(value)) return DEFAULT_MP_RESERVE_PERCENT;
  return Math.max(0, Math.min(100, Math.trunc(value)));
}

async function readParty(context: MenuContext): Promise<PartySnapshot> {
  try {
    const sample = await context.client.sample();
    return partyFromSample(sample.party);
  } catch (error) {
    if (isAbortError(error)) throw error;
    if (error instanceof ReadFailure) throw error;
    throw new ReadFailure("party", describeError(error));
  }
}

function partyFromSample(party: readonly PartyMember[]): PartySnapshot {
  if (party.length === 0) throw new ReadFailure("party", "队伍是空的，读不到任何队员");
  const members: MemberSnapshot[] = [];
  for (const member of party) {
    const name = member.name?.trim() || "?";
    if (member.hp === null || member.maxHp === null) {
      throw new ReadFailure("party", `读不到 ${name} 的 HP`);
    }
    members.push({
      name,
      hp: member.hp,
      maxHp: member.maxHp,
      mp: member.mp,
      maxMp: member.maxMp,
      jobName: member.jobName,
      statuses: statuses(member),
      abilities:
        member.abilities === null
          ? null
          : member.abilities.map((ability) => ({
              name: ability.name,
              mp: ability.mp,
            })),
    });
  }
  return { members };
}

async function readBag(context: MenuContext): Promise<Readonly<Record<string, number>>> {
  try {
    const held: Record<string, number> = {};
    for (const row of (await context.client.items()).normal) {
      const name = row.name?.trim() ?? "";
      if (name === "") continue;
      held[name] = (held[name] ?? 0) + (row.count ?? 0);
    }
    return held;
  } catch (error) {
    if (isAbortError(error)) throw error;
    if (error instanceof ReadFailure) throw error;
    throw new ReadFailure("bag", describeError(error));
  }
}

async function performAction(
  context: MenuContext,
  io: GameIO,
  request: ActionRequest,
  before: PartySnapshot,
  beforeBag: Readonly<Record<string, number>>,
  report: ((message: string) => void) | undefined,
): Promise<ActionResult> {
  let detail: string;
  let menuError: string | null = null;
  try {
    detail =
      request.way === "item"
        ? await useItem(io, request.name, request.target, report)
        : await cast(io, request.caster ?? "", request.name, request.target);
  } catch (error) {
    if (isAbortError(error)) throw error;
    menuError = describeError(error);
    detail = menuError;
  }
  let party: PartySnapshot;
  let bag: Readonly<Record<string, number>>;
  try {
    party = await readParty(context);
    bag = await readBag(context);
  } catch (error) {
    if (error instanceof ReadFailure) {
      throw new ReadFailure("after", `操作后${error.message}`);
    }
    throw error;
  }
  const evidence = diffEvidence(before, party, beforeBag, bag);
  const target = party.members.find((member) => member.name === request.target);
  const targetBefore = before.members.find((member) => member.name === request.target);
  const verified =
    menuError === null && verifyAction(request, before, targetBefore, party, target, evidence);
  return {
    action: {
      purpose: request.purpose,
      way: request.way,
      name: request.name,
      caster: request.caster,
      target: request.target,
      detail,
      evidence,
      verified,
    },
    party,
    bag,
  };
}

function verifyAction(
  request: ActionRequest,
  before: PartySnapshot,
  targetBefore: MemberSnapshot | undefined,
  after: PartySnapshot,
  target: MemberSnapshot | undefined,
  evidence: readonly RecoveryEvidence[],
): boolean {
  if (evidence.length === 0) return false;
  if (request.purpose === "tent") {
    return after.members.some((member, index) => {
      const old = before.members[index];
      return old !== undefined && (member.hp > old.hp || (member.mp ?? 0) > (old.mp ?? 0));
    });
  }
  if (target === undefined || targetBefore === undefined) return false;
  if (request.purpose === "revive") return target.hp > 0;
  if (request.purpose === "heal") return target.hp > targetBefore.hp;
  if (request.purpose === "elixir") {
    return target.hp > targetBefore.hp || (target.mp ?? 0) > (targetBefore.mp ?? 0);
  }
  if (request.purpose === "ether") return (target.mp ?? 0) > (targetBefore.mp ?? 0);
  // Every other purpose returned above; the only one left is a cure.
  return request.ailment !== null && !hasAilment(target, request.ailment);
}

function diffEvidence(
  before: PartySnapshot,
  after: PartySnapshot,
  beforeBag: Readonly<Record<string, number>>,
  afterBag: Readonly<Record<string, number>>,
): RecoveryEvidence[] {
  const evidence: RecoveryEvidence[] = [];
  const count = Math.min(before.members.length, after.members.length);
  for (let i = 0; i < count; i++) {
    const old = before.members[i];
    const now = after.members[i];
    if (old === undefined || now === undefined) continue;
    if (old.hp !== now.hp) {
      evidence.push({
        kind: "hp",
        member: now.name,
        before: old.hp,
        after: now.hp,
      });
    }
    if (old.mp !== now.mp) {
      evidence.push({
        kind: "mp",
        member: now.name,
        before: old.mp,
        after: now.mp,
      });
    }
    if (!sameStrings(old.statuses, now.statuses)) {
      evidence.push({
        kind: "status",
        member: now.name,
        before: old.statuses,
        after: now.statuses,
      });
    }
  }
  for (const name of [...new Set([...Object.keys(beforeBag), ...Object.keys(afterBag)])]) {
    const old = beforeBag[name] ?? 0;
    const now = afterBag[name] ?? 0;
    if (old !== now) evidence.push({ kind: "bag", item: name, before: old, after: now });
  }
  return evidence;
}

function sameStrings(left: readonly string[], right: readonly string[]): boolean {
  return left.length === right.length && left.every((value, index) => value === right[index]);
}

function fallenMembers(party: PartySnapshot): MemberSnapshot[] {
  return party.members.filter((member) => member.hp <= 0);
}

function lowestLiving(party: PartySnapshot): MemberSnapshot | undefined {
  return lowestOf(party.members.filter((member) => member.hp > 0));
}

function lowestLivingBelow(party: PartySnapshot, percent: number): MemberSnapshot | undefined {
  return lowestOf(party.members.filter((member) => member.hp > 0 && hpPercent(member) < percent));
}

function lowestOf(members: readonly MemberSnapshot[]): MemberSnapshot | undefined {
  let weakest = members[0];
  for (const member of members.slice(1)) {
    if (weakest !== undefined && hpPercent(member) < hpPercent(weakest)) weakest = member;
  }
  return weakest;
}

function hpPercent(member: MemberSnapshot): number {
  return member.maxHp > 0 ? (100 * member.hp) / member.maxHp : 100;
}

function hasAilment(member: MemberSnapshot, ailment: string): boolean {
  return member.statuses.some((status) => status.includes(ailment));
}

function curableAilments(member: MemberSnapshot): string[] {
  return Object.keys(CURES).filter((ailment) => hasAilment(member, ailment));
}

function needsAnything(party: PartySnapshot, settings: Settings): boolean {
  return currentNeeds(party, settings).size > 0;
}

function currentNeeds(party: PartySnapshot, settings: Settings): Set<RecoveryNeed> {
  const needs = new Set<RecoveryNeed>();
  if (fallenMembers(party).length > 0) needs.add("revive");
  if (party.members.some((member) => member.hp > 0 && hpPercent(member) < settings.fullHpPercent)) {
    needs.add("heal");
  }
  if (party.members.some((member) => member.hp > 0 && curableAilments(member).length > 0)) {
    needs.add("cure");
  }
  if (settings.allowTent && tentNeeded(party, settings)) needs.add("tent");
  return needs;
}

function tentNeeded(party: PartySnapshot, settings: Settings): boolean {
  const lowHp = party.members.some(
    (member) => member.hp > 0 && hpPercent(member) < settings.fullHpPercent,
  );
  const lowMp = party.members.some(
    (member) =>
      member.maxMp !== null &&
      member.maxMp > 0 &&
      (member.mp ?? 0) < (member.maxMp * settings.tentMpPercent) / 100,
  );
  return lowHp || lowMp;
}

function reasonsForNoNeed(party: PartySnapshot): "full" | "above-threshold" {
  return party.members.every((member) => member.hp >= member.maxHp) ? "full" : "above-threshold";
}

function chooseHeal(
  party: PartySnapshot,
  patient: MemberSnapshot,
  settings: Settings,
): HealChoice | null {
  const gap = Math.max(0, patient.maxHp - patient.hp);
  const options: (HealChoice & {
    readonly heal: number;
    readonly mp: number;
  })[] = [];
  for (const member of party.members) {
    if (member.hp <= 0 || !canHealMember(member)) continue;
    const mp = member.mp ?? 0;
    const maxMp = member.maxMp ?? 0;
    const reserve = (maxMp * settings.mpReservePercent) / 100;
    for (const spell of healSpellsOf(member)) {
      if (mp - spell.cost < reserve) continue;
      options.push({
        caster: member.name,
        spell: spell.spell,
        cost: spell.cost,
        heal: spell.cost * HEAL_PER_MP,
        mp,
      });
    }
  }
  if (options.length === 0) return null;
  const covering = options.filter((option) => option.heal >= gap);
  const pool = covering.length > 0 ? covering : options;
  pool.sort(
    (left, right) =>
      left.cost - right.cost || right.mp - left.mp || left.spell.localeCompare(right.spell),
  );
  const best = pool[0];
  return best === undefined ? null : { caster: best.caster, spell: best.spell, cost: best.cost };
}

function findReviveCaster(party: PartySnapshot): NamedSpell | null {
  for (const member of party.members) {
    if (member.hp <= 0) continue;
    const mp = member.mp ?? 0;
    for (const ability of member.abilities ?? []) {
      const spell = ability.name?.trim() ?? "";
      if (!isReviveAction(`白魔法:${spell}`)) continue;
      const cost = ability.mp ?? 8;
      if (mp < cost) continue;
      return { name: member.name, spell, cost };
    }
  }
  return null;
}

function findCureCaster(party: PartySnapshot, spell: string): NamedSpell | null {
  for (const member of party.members) {
    if (member.hp <= 0 || member.jobName !== WHITE_MAGE) continue;
    const mp = member.mp ?? 0;
    // An unreadable list is not evidence that the spell was learned; use an item instead.
    if (member.abilities === null) continue;
    const ability = member.abilities.find((entry) => entry.name?.trim() === spell);
    if (ability === undefined) continue;
    const cost = ability.mp ?? 2;
    if (mp < cost) continue;
    return { name: member.name, spell, cost };
  }
  return null;
}

/**
 * The healing spells a member can cast from the learned list. Exported (task 19) so callers
 * share this one implementation instead of keeping a second copy in the battle layer.
 */
export function healSpellsOf(
  member: Pick<MemberSnapshot, "jobName" | "abilities">,
): { readonly spell: string; readonly cost: number }[] {
  const family = FAMILIES["治疗"] ?? ["治疗"];
  // A null list means the bridge could not read what the member knows. Guessing `治疗` (Cure) from
  // the job would cast at a menu that may not have it (the 0.7.4 fallback was removed in task 38);
  // the caller falls back to a healing item when this returns [].
  if (member.abilities === null) return [];
  const found: { spell: string; cost: number }[] = [];
  for (const ability of member.abilities) {
    const name = ability.name?.trim() ?? "";
    if (!family.includes(name)) continue;
    found.push({ spell: name, cost: ability.mp ?? defaultHealCost(name) });
  }
  return found;
}

function emergencyHealer(party: PartySnapshot, settings: Settings): MemberSnapshot | undefined {
  return party.members
    .filter(
      (member) =>
        member.hp > 0 &&
        HEALER_JOBS.includes(member.jobName ?? "") &&
        healSpellsOf(member).length > 0 &&
        member.maxMp !== null &&
        member.maxMp > 0 &&
        (member.mp ?? 0) < (member.maxMp * settings.etherMpPercent) / 100,
    )
    .sort((left, right) => (left.mp ?? 0) - (right.mp ?? 0))[0];
}

function defaultHealCost(name: string): number {
  return name === "救疗" ? 8 : 4;
}

function findHeld(
  bag: Readonly<Record<string, number>>,
  names: readonly string[],
): string | undefined {
  for (const name of names) {
    const found = Object.entries(bag).find(([item, count]) => count > 0 && holds(item, name))?.[0];
    if (found !== undefined) return found;
  }
  return undefined;
}

function findReviveItem(bag: Readonly<Record<string, number>>): string | undefined {
  const catalog = defaultCatalog();
  return Object.entries(bag).find(
    ([name, count]) => count > 0 && catalog.itemByName(name)?.effects.includes("revive") === true,
  )?.[0];
}

function holds(name: string, item: string): boolean {
  return name.includes(item) || item.includes(name);
}

function missingText(missing: readonly RecoveryNeed[]): string {
  const words: Record<RecoveryNeed, string> = {
    revive: "复活",
    heal: "回复",
    cure: "解异常",
    tent: "帐篷",
  };
  return `没有可用手段(${missing.map((need) => words[need]).join("、")})`;
}

function stateText(party: PartySnapshot, settings: Settings): string {
  const lowest = lowestLiving(party);
  const dead = fallenMembers(party).map((member) => member.name);
  const parts: string[] = [];
  if (dead.length > 0) parts.push(`${dead.length} 人倒下(${dead.join("、")})`);
  if (lowest !== undefined) {
    parts.push(
      `最低 ${lowest.name} ${lowest.hp}/${lowest.maxHp}(${Math.floor(hpPercent(lowest))}%)`,
    );
  }
  if (lowest === undefined) parts.push("队伍全员倒下");
  parts.push(`目标 ${settings.fullHpPercent}%，底线 ${settings.minimumHpPercent}%`);
  return parts.join("，");
}

function lowestText(party: PartySnapshot): string {
  const lowest = lowestLiving(party);
  return lowest === undefined
    ? "没人站着"
    : `${lowest.name} HP ${Math.floor(hpPercent(lowest))}%(${lowest.hp}/${lowest.maxHp})`;
}

function blockerText(blockers: readonly RecoveryBlocker[]): string {
  return blockers
    .map((blocker) => {
      switch (blocker.kind) {
        case "unverified":
          return `第 ${blocker.actions.join("、")} 次操作看不到效果`;
        case "fallen":
          return `${blocker.names.join("、")} 还倒着`;
        case "below-floor":
          return (
            `最低 ${blocker.lowestPercent}%，低于 ${blocker.floorPercent}% 底线` +
            `(${blocker.names.join("、")})`
          );
        case "ailment":
          return `${blocker.names.join("、")} 还有异常(${blocker.ailments.join("、")})`;
      }
    })
    .join("；");
}

function actionText(actions: readonly RecoveryAction[]): string {
  return actions.map((action) => action.detail).join("；");
}

function notNeededResult(
  before: PartySnapshot,
  after: PartySnapshot,
  reason: "full" | "above-threshold",
): NotNeededResult {
  return {
    kind: "not-needed",
    before,
    after,
    actions: [],
    evidence: [],
    reason,
    fullyHealed: true,
    detail: reason === "full" ? "队伍 HP 已经是满的" : "队伍 HP 都在目标线以上，没有需要回复的",
  };
}

function unreadableResult(
  stage: ReadStage,
  before: PartySnapshot | null,
  after: PartySnapshot | null,
  actions: readonly RecoveryAction[],
  evidence: readonly RecoveryEvidence[],
  error: string,
): UnreadableResult {
  const where = stage === "party" ? "队伍状态" : stage === "bag" ? "背包" : "回复后的队伍";
  return {
    kind: "unreadable",
    stage,
    before,
    after,
    actions,
    evidence,
    error,
    detail: `读不到${where}:${error}`,
  };
}

function isAbortError(error: unknown): boolean {
  return error instanceof Error && error.name === "AbortError";
}
