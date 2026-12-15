//! The bridge's `sample.field.moveState` names (`docs/rust-plan.md` §2).
//!
//! Corresponds to `src/data/world/move-state.ts`. FF5's real enum is
//! `FieldPlayerConstants.MoveState` (`Walk`, `Dush`, `AirShip`, `Ship`, `LowFlying`, `Chocobo`,
//! `Gimmick`, `Unique`); older fake-game names such as `YellowChocobo` or `Drake` never appear on
//! the bridge. This is the only moveState <-> travel-mode mapping in the repository.

use std::fmt;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::export::types::WorldMode;

/// Real bridge `FieldPlayerConstants.MoveState` enum member names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MoveStateName {
    Walk,
    Dush,
    AirShip,
    Ship,
    LowFlying,
    Chocobo,
    Gimmick,
    Unique,
}

/// Ordered list of all real bridge `MoveState` names, matching `MOVE_STATE_NAMES` in TypeScript.
pub const MOVE_STATE_NAMES: [MoveStateName; 8] = [
    MoveStateName::Walk,
    MoveStateName::Dush,
    MoveStateName::AirShip,
    MoveStateName::Ship,
    MoveStateName::LowFlying,
    MoveStateName::Chocobo,
    MoveStateName::Gimmick,
    MoveStateName::Unique,
];

impl MoveStateName {
    /// Returns the exact bridge wire name for this `MoveState`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Walk => "Walk",
            Self::Dush => "Dush",
            Self::AirShip => "AirShip",
            Self::Ship => "Ship",
            Self::LowFlying => "LowFlying",
            Self::Chocobo => "Chocobo",
            Self::Gimmick => "Gimmick",
            Self::Unique => "Unique",
        }
    }

    /// Parses a bridge wire name into a [`MoveStateName`], returning `None` if unknown.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "Walk" => Some(Self::Walk),
            "Dush" => Some(Self::Dush),
            "AirShip" => Some(Self::AirShip),
            "Ship" => Some(Self::Ship),
            "LowFlying" => Some(Self::LowFlying),
            "Chocobo" => Some(Self::Chocobo),
            "Gimmick" => Some(Self::Gimmick),
            "Unique" => Some(Self::Unique),
            _ => None,
        }
    }
}

impl fmt::Display for MoveStateName {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Error returned when converting a [`WorldMode`] that has no real bridge `MoveState` enum value.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum MoveStateError {
    #[error(
        "真机 MoveState 枚举没有 {} 对应的状态；不能用假名字冒充桥插件回复",
        .mode.as_str()
    )]
    UnsupportedWorldMode { mode: WorldMode },
}

/// Maps a bridge `moveState` name to a world travel mode.
///
/// `Dush` is a dash on foot; `Gimmick` and `Unique` are scripted states, not a world ride.
pub fn world_mode_of_move_state(state: &str) -> Option<WorldMode> {
    match state {
        "Walk" | "Dush" => Some(WorldMode::Walk),
        "AirShip" => Some(WorldMode::Airship),
        "Ship" => Some(WorldMode::Ship),
        "LowFlying" => Some(WorldMode::Drake),
        "Chocobo" => Some(WorldMode::Chocobo),
        "Gimmick" | "Unique" => None,
        _ => None,
    }
}

/// Returns the real bridge `MoveState` name for a world mode.
///
/// The enum has no black-chocobo or submarine state; those are reported as an error instead of
/// inventing a name.
pub fn move_state_of_world_mode(mode: WorldMode) -> Result<MoveStateName, MoveStateError> {
    match mode {
        WorldMode::Walk => Ok(MoveStateName::Walk),
        WorldMode::Ship => Ok(MoveStateName::Ship),
        WorldMode::Chocobo => Ok(MoveStateName::Chocobo),
        WorldMode::Drake => Ok(MoveStateName::LowFlying),
        WorldMode::Airship => Ok(MoveStateName::AirShip),
        WorldMode::BlackChocobo | WorldMode::Submarine => {
            Err(MoveStateError::UnsupportedWorldMode { mode })
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::export::types::WorldMode;

    use super::{
        MOVE_STATE_NAMES, MoveStateError, MoveStateName, move_state_of_world_mode,
        world_mode_of_move_state,
    };

    #[test]
    fn real_move_state_names_match_world_travel_modes() {
        assert_eq!(world_mode_of_move_state("Walk"), Some(WorldMode::Walk));
        assert_eq!(world_mode_of_move_state("Dush"), Some(WorldMode::Walk));
        assert_eq!(
            world_mode_of_move_state("Chocobo"),
            Some(WorldMode::Chocobo)
        );
        assert_eq!(world_mode_of_move_state("Ship"), Some(WorldMode::Ship));
        assert_eq!(
            world_mode_of_move_state("LowFlying"),
            Some(WorldMode::Drake)
        );
        assert_eq!(
            world_mode_of_move_state("AirShip"),
            Some(WorldMode::Airship)
        );
        assert_eq!(world_mode_of_move_state("Gimmick"), None);
        assert_eq!(world_mode_of_move_state("Unique"), None);
        assert_eq!(world_mode_of_move_state("YellowChocobo"), None);
    }

    #[test]
    fn black_chocobo_and_submarine_have_no_real_move_state_and_error() {
        assert_eq!(
            move_state_of_world_mode(WorldMode::Walk),
            Ok(MoveStateName::Walk)
        );
        assert_eq!(
            move_state_of_world_mode(WorldMode::Chocobo),
            Ok(MoveStateName::Chocobo)
        );
        assert_eq!(
            move_state_of_world_mode(WorldMode::Ship),
            Ok(MoveStateName::Ship)
        );
        assert_eq!(
            move_state_of_world_mode(WorldMode::Drake),
            Ok(MoveStateName::LowFlying)
        );
        assert_eq!(
            move_state_of_world_mode(WorldMode::Airship),
            Ok(MoveStateName::AirShip)
        );

        let black_chocobo_err = move_state_of_world_mode(WorldMode::BlackChocobo)
            .expect_err("blackChocobo has no real MoveState");
        assert_eq!(
            black_chocobo_err,
            MoveStateError::UnsupportedWorldMode {
                mode: WorldMode::BlackChocobo
            }
        );
        assert_eq!(
            black_chocobo_err.to_string(),
            "真机 MoveState 枚举没有 blackChocobo 对应的状态；不能用假名字冒充桥插件回复"
        );

        let submarine_err = move_state_of_world_mode(WorldMode::Submarine)
            .expect_err("submarine has no real MoveState");
        assert_eq!(
            submarine_err,
            MoveStateError::UnsupportedWorldMode {
                mode: WorldMode::Submarine
            }
        );
        assert_eq!(
            submarine_err.to_string(),
            "真机 MoveState 枚举没有 submarine 对应的状态；不能用假名字冒充桥插件回复"
        );
    }

    #[test]
    fn move_state_names_round_trip_through_json_and_parse() {
        let expected = [
            "Walk",
            "Dush",
            "AirShip",
            "Ship",
            "LowFlying",
            "Chocobo",
            "Gimmick",
            "Unique",
        ];
        assert_eq!(MOVE_STATE_NAMES.map(MoveStateName::as_str), expected);
        for state in MOVE_STATE_NAMES {
            assert_eq!(MoveStateName::parse(state.as_str()), Some(state));
            assert_eq!(state.to_string(), state.as_str());
            let json = serde_json::to_string(&state).expect("serialize MoveStateName");
            assert_eq!(json, format!("\"{}\"", state.as_str()));
            let decoded: MoveStateName =
                serde_json::from_str(&json).expect("deserialize MoveStateName");
            assert_eq!(decoded, state);
        }
        assert_eq!(MoveStateName::parse("YellowChocobo"), None);
    }
}
