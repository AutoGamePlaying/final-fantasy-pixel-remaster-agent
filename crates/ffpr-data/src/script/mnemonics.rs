//! Exhaustive mnemonic classification from the FF5 inventory in flag-graph-probe §1.3.
//!
//! Corresponds to `src/data/script/mnemonics.ts` (`docs/migration-plan.md` §9): classification
//! never guesses; names absent from this table are [`MnemonicCategory::Unknown`], not presentation.

use std::sync::OnceLock;

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

/// Semantic category assigned to every script mnemonic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MnemonicCategory {
    Condition,
    FlagWrite,
    VariableWrite,
    MapChange,
    Battle,
    Item,
    Entity,
    Choice,
    ControlFlow,
    Timer,
    EngineCall,
    StateChange,
    Presentation,
    Unknown,
}

/// Ordered list of all mnemonic categories, matching `MNEMONIC_CATEGORIES` in TypeScript.
pub const MNEMONIC_CATEGORIES: [MnemonicCategory; 14] = [
    MnemonicCategory::Condition,
    MnemonicCategory::FlagWrite,
    MnemonicCategory::VariableWrite,
    MnemonicCategory::MapChange,
    MnemonicCategory::Battle,
    MnemonicCategory::Item,
    MnemonicCategory::Entity,
    MnemonicCategory::Choice,
    MnemonicCategory::ControlFlow,
    MnemonicCategory::Timer,
    MnemonicCategory::EngineCall,
    MnemonicCategory::StateChange,
    MnemonicCategory::Presentation,
    MnemonicCategory::Unknown,
];

const CATEGORY_GROUPS: &[(MnemonicCategory, &[&str])] = &[
    (
        MnemonicCategory::Condition,
        &[
            "Branch",
            "BranchByPlayerDirection",
            "BranchByEntityActive",
            "BranchByLeader",
            "BranchByOriginalAudioType",
        ],
    ),
    (MnemonicCategory::FlagWrite, &["SetFlag", "ResetFlag"]),
    (MnemonicCategory::VariableWrite, &["Calc", "SetRandomValue"]),
    (MnemonicCategory::MapChange, &["ChangeMap"]),
    (MnemonicCategory::Battle, &["Encount", "EncountBoss"]),
    (
        MnemonicCategory::Item,
        &["GetItem", "TreasureBox", "UseItem", "RemoveItem"],
    ),
    (
        MnemonicCategory::Entity,
        &[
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
    ),
    (MnemonicCategory::Choice, &["Select"]),
    (
        MnemonicCategory::ControlFlow,
        &[
            "Call",
            "Return",
            "Jump",
            "Exit",
            "ChangeScript",
            "ChangeScriptAtOnTrigger",
            "GoToTitle",
            "ShowHelpAndExit",
        ],
    ),
    (
        MnemonicCategory::Timer,
        &["SetTimer", "FinishTimer", "ResetTimer"],
    ),
    (MnemonicCategory::EngineCall, &["SysCall"]),
    (
        MnemonicCategory::StateChange,
        &[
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
    ),
    (
        MnemonicCategory::Presentation,
        &[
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
    ),
];

/// Insertion-ordered map of all known mnemonics to their [`MnemonicCategory`].
pub fn known_mnemonics() -> &'static IndexMap<&'static str, MnemonicCategory> {
    static TABLE: OnceLock<IndexMap<&'static str, MnemonicCategory>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut table = IndexMap::new();
        for &(category, names) in CATEGORY_GROUPS {
            for &name in names {
                table.insert(name, category);
            }
        }
        table
    })
}

/// Classifies a mnemonic name, returning [`MnemonicCategory::Unknown`] for unmapped names.
pub fn classify_mnemonic(name: &str) -> MnemonicCategory {
    known_mnemonics()
        .get(name)
        .copied()
        .unwrap_or(MnemonicCategory::Unknown)
}

#[cfg(test)]
mod tests {
    use super::{
        CATEGORY_GROUPS, MNEMONIC_CATEGORIES, MnemonicCategory, classify_mnemonic, known_mnemonics,
    };

    #[test]
    fn all_106_known_ff5_mnemonics_are_classified_without_duplicates() {
        let total_entries: usize = CATEGORY_GROUPS.iter().map(|(_, names)| names.len()).sum();
        let table = known_mnemonics();
        assert_eq!(total_entries, 106);
        assert_eq!(table.len(), 106);
        for &name in table.keys() {
            assert_ne!(
                classify_mnemonic(name),
                MnemonicCategory::Unknown,
                "mnemonic {name} should not be unknown"
            );
        }
        assert!(MNEMONIC_CATEGORIES.contains(&MnemonicCategory::Presentation));
    }

    #[test]
    fn unmapped_mnemonic_is_classified_as_unknown_not_presentation() {
        assert_eq!(classify_mnemonic("FutureSpin"), MnemonicCategory::Unknown);
    }
}
