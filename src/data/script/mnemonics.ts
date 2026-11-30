/**
 * Exhaustive mnemonic classification from the FF5 inventory in flag-graph-probe §1.3. Classification
 * never guesses: names absent from this table are unknown, not presentation (migration plan §9).
 */

export const MNEMONIC_CATEGORIES = [
  "condition",
  "flag-write",
  "variable-write",
  "map-change",
  "battle",
  "item",
  "entity",
  "choice",
  "control-flow",
  "timer",
  "engine-call",
  "state-change",
  "presentation",
  "unknown",
] as const;

export type MnemonicCategory = (typeof MNEMONIC_CATEGORIES)[number];

const CATEGORY_GROUPS: Readonly<Record<Exclude<MnemonicCategory, "unknown">, readonly string[]>> = {
  condition: [
    "Branch",
    "BranchByPlayerDirection",
    "BranchByEntityActive",
    "BranchByLeader",
    "BranchByOriginalAudioType",
  ],
  "flag-write": ["SetFlag", "ResetFlag"],
  "variable-write": ["Calc", "SetRandomValue"],
  "map-change": ["ChangeMap"],
  battle: ["Encount", "EncountBoss"],
  item: ["GetItem", "TreasureBox", "UseItem", "RemoveItem"],
  entity: [
    "SetPuppet",
    "ExecPuppet",
    "FinishPuppet",
    "Move",
    "MoveTo",
    "SetPos",
    "Lerp",
    "Route",
    "AssignMoveRoute",
    "LookAt",
    "Orient",
    "Show",
    "Hide",
    "ShowPlayer",
    "HidePlayer",
    "HideMob",
    "RestoreMob",
    "SetEntities",
    "SetTranslucentAtEntityBody",
  ],
  choice: ["Select"],
  "control-flow": [
    "Call",
    "Return",
    "Jump",
    "Exit",
    "ChangeScript",
    "ChangeScriptAtOnTrigger",
    "GoToTitle",
    "ShowHelpAndExit",
  ],
  timer: ["SetTimer", "FinishTimer", "ResetTimer"],
  "engine-call": ["SysCall"],
  "state-change": [
    "AutoSave",
    "OpenSaveWindow",
    "AddCondition",
    "RemoveCondition",
    "RecoveryHP",
    "RecoveryMP",
    "SubtractionHP",
    "ExecDamageFloor",
    "SetVehicle",
    "SwitchVehicleActive",
    "LoseVehicle",
    "OnTheVehicle",
    "AddAirShipRotateChangeTask",
    "StartAirShipAutoManipulate",
    "AddAirShipMoveTask",
    "AddTelepoCache",
    "RemoveTelepoCache",
    "RemoveGil",
    "SetGilTag",
    "OrganizePartySlot",
    "ChangePartySlot",
    "ChangeGpsData",
    "ChangeMapRenderArea",
    "SetEventSkipMode",
  ],
  presentation: [
    "Nop",
    "Wait",
    "Blank",
    "Tag",
    "PlayAnim",
    "CueAnim",
    "Msg",
    "MsgClose",
    "MsgFunfare",
    "PlaySE",
    "StopSE",
    "SyncSE",
    "PlayBGM",
    "StopBGM",
    "PauseBGM",
    "SyncBGM",
    "PitchBGM",
    "WaitBgmTiming",
    "PlayEnvSe",
    "StopEnvSe",
    "PauseEnvSe",
    "PitchEnvSe",
    "SetVolume",
    "FadeIn",
    "FadeOut",
    "ColorFade",
    "Shake",
    "Flash",
    "ShowMapTitle",
    "ScreenEffect",
    "ChangeView",
    "MoveBirdView",
    "Border",
    "FreeRes",
  ],
};

function makeTable(): ReadonlyMap<string, MnemonicCategory> {
  const table = new Map<string, MnemonicCategory>();
  for (const [category, names] of Object.entries(CATEGORY_GROUPS)) {
    for (const name of names) {
      if (table.has(name)) throw new Error(`指令分类表重复：${name}`);
      table.set(name, category as MnemonicCategory);
    }
  }
  return table;
}

export const KNOWN_MNEMONICS: ReadonlyMap<string, MnemonicCategory> = makeTable();

export function classifyMnemonic(name: string): MnemonicCategory {
  return KNOWN_MNEMONICS.get(name) ?? "unknown";
}
