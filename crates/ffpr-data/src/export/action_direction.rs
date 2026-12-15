//! `accept_action_direction`, the Tiled map-object bitmask that says from which side(s) of an
//! object the player may press the action key (`docs/rust-plan.md` §2).
//!
//! Corresponds to `src/data/export/action-direction.ts`. The decompiled `IInteractiveEntity`
//! exposes it as an `int` and its `IsAcceptActionDirection(Vector2 normalDir)` takes only a
//! normalized object-to-player vector, not the player's facing, so the bits describe the player's
//! side of the object. `MapUtility.GetBinaryNumberByDirection` names the same values "binary
//! number".
//!
//! 11-24 (task 90, live map 30030 (20,11)): value 1 accepts only the player standing above; the
//! player below or to the left got no reaction. The bit order follows the game's direction enum
//! (0=Up, 1=Right, 2=Down, 3=Left): 1=Up, 2=Right, 4=Down, 8=Left, 15=all four sides.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::csv::csv_integer_value;
use super::tiled::property_value;

/// Side of a map object the player stands on (or facing direction).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ActionSide {
    Up,
    Right,
    Down,
    Left,
}

/// Bitmask entry for each side of the object the player stands on, in canonical direction order.
pub const ACTION_SIDE_BITS: [(ActionSide, i64); 4] = [
    (ActionSide::Up, 1),
    (ActionSide::Right, 2),
    (ActionSide::Down, 4),
    (ActionSide::Left, 8),
];

/// Every side accepts an action; this is the game's default.
pub const ALL_ACTION_SIDES: i64 = 15;

/// Returns the bit for the side of the object the player stands on (`Up=1`, `Right=2`, `Down=4`,
/// `Left=8`).
pub const fn action_side_bit(side: ActionSide) -> i64 {
    match side {
        ActionSide::Up => 1,
        ActionSide::Right => 2,
        ActionSide::Down => 4,
        ActionSide::Left => 8,
    }
}

/// The object's accepted side becomes the direction the player faces. A player standing above the
/// object faces Down, so the accepted side Up maps to facing Down.
pub const fn action_side_of_facing(facing: ActionSide) -> ActionSide {
    match facing {
        ActionSide::Up => ActionSide::Down,
        ActionSide::Right => ActionSide::Left,
        ActionSide::Down => ActionSide::Up,
        ActionSide::Left => ActionSide::Right,
    }
}

/// Reads the raw Tiled `accept_action_direction` property.
///
/// - `None` means the property was absent (TS `undefined`; step-event objects have none).
/// - `Some(None)` means it was present but is not a known `1..=15` bitmask (TS `null`). Both `0`
///   and values above `15` stay unknown instead of being guessed.
/// - `Some(Some(mask))` is a verified `1..=15` bitmask.
pub fn read_action_direction(object: &Value) -> Option<Option<i64>> {
    let raw = property_value(object, "accept_action_direction")?;
    let valid = csv_integer_value(raw).filter(|&parsed| (1..=ALL_ACTION_SIDES).contains(&parsed));
    Some(valid)
}

/// Returns whether this side may be used.
///
/// Absent (`None`) and unrecognized (`Some(None)`) cannot restrict the caller; a known mask must
/// contain the bit for `side`.
pub const fn action_direction_allows(direction: Option<Option<i64>>, side: ActionSide) -> bool {
    match direction {
        None | Some(None) => true,
        Some(Some(mask)) => (mask & action_side_bit(side)) != 0,
    }
}

/// Returns the Chinese label (`上`, `右`, `下`, `左`) for one side.
pub const fn action_side_text(side: ActionSide) -> &'static str {
    match side {
        ActionSide::Up => "上",
        ActionSide::Right => "右",
        ActionSide::Down => "下",
        ActionSide::Left => "左",
    }
}

/// Human-readable Chinese side list for failure messages, e.g. `上、右、下`.
pub fn action_sides_text(direction: i64) -> String {
    ACTION_SIDE_BITS
        .iter()
        .filter(|(_, bit)| (direction & bit) != 0)
        .map(|(side, _)| action_side_text(*side))
        .collect::<Vec<_>>()
        .join("、")
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{
        ALL_ACTION_SIDES, ActionSide, action_direction_allows, action_side_bit,
        action_side_of_facing, action_side_text, action_sides_text, read_action_direction,
    };

    fn tile_object(extra: &[(&str, Value)]) -> Value {
        let mut properties = vec![json!({ "name": "object_type", "value": 5 })];
        for (name, value) in extra {
            properties.push(json!({ "name": name, "value": value }));
        }
        json!({
            "gid": 1,
            "x": 32,
            "y": 48,
            "width": 16,
            "height": 16,
            "name": "测试物件",
            "properties": properties,
        })
    }

    #[test]
    fn read_action_direction_handles_valid_absent_and_unknown_values() {
        let chest = tile_object(&[("accept_action_direction", json!(2))]);
        assert_eq!(read_action_direction(&chest), Some(Some(2)));

        let npc = tile_object(&[("accept_action_direction", json!(15))]);
        assert_eq!(read_action_direction(&npc), Some(Some(15)));

        let str_dir = tile_object(&[("accept_action_direction", json!("4"))]);
        assert_eq!(read_action_direction(&str_dir), Some(Some(4)));

        let absent = tile_object(&[]);
        assert_eq!(read_action_direction(&absent), None);

        let too_high = tile_object(&[("accept_action_direction", json!(16))]);
        assert_eq!(read_action_direction(&too_high), Some(None));

        let zero = tile_object(&[("accept_action_direction", json!(0))]);
        assert_eq!(read_action_direction(&zero), Some(None));

        let invalid_type = tile_object(&[("accept_action_direction", json!(true))]);
        assert_eq!(read_action_direction(&invalid_type), Some(None));

        let blank_str = tile_object(&[("accept_action_direction", json!("   "))]);
        assert_eq!(read_action_direction(&blank_str), Some(None));
    }

    #[test]
    fn bit_1_means_player_above_and_4_means_below() {
        assert_eq!(ALL_ACTION_SIDES, 15);
        assert_eq!(action_side_bit(ActionSide::Up), 1);
        assert_eq!(action_side_bit(ActionSide::Right), 2);
        assert_eq!(action_side_bit(ActionSide::Down), 4);
        assert_eq!(action_side_bit(ActionSide::Left), 8);

        assert_eq!(action_side_of_facing(ActionSide::Down), ActionSide::Up);
        assert_eq!(action_side_of_facing(ActionSide::Up), ActionSide::Down);
        assert_eq!(action_side_of_facing(ActionSide::Left), ActionSide::Right);
        assert_eq!(action_side_of_facing(ActionSide::Right), ActionSide::Left);

        assert!(action_direction_allows(Some(Some(1)), ActionSide::Up));
        assert!(!action_direction_allows(Some(Some(1)), ActionSide::Down));
        assert!(action_direction_allows(Some(Some(4)), ActionSide::Down));
        assert!(action_direction_allows(Some(Some(2)), ActionSide::Right));
        assert!(action_direction_allows(Some(Some(8)), ActionSide::Left));
        assert!(action_direction_allows(None, ActionSide::Left));
        assert!(action_direction_allows(Some(None), ActionSide::Left));
    }

    #[test]
    fn action_side_text_and_sides_text_render_chinese_labels() {
        assert_eq!(action_side_text(ActionSide::Up), "上");
        assert_eq!(action_side_text(ActionSide::Right), "右");
        assert_eq!(action_side_text(ActionSide::Down), "下");
        assert_eq!(action_side_text(ActionSide::Left), "左");
        assert_eq!(action_sides_text(1 | 2 | 4), "上、右、下");
        assert_eq!(action_sides_text(ALL_ACTION_SIDES), "上、右、下、左");
        assert_eq!(action_sides_text(0), "");
    }

    #[test]
    fn action_side_round_trips_ts_json_strings() {
        for (side, expected) in [
            (ActionSide::Up, "\"Up\""),
            (ActionSide::Right, "\"Right\""),
            (ActionSide::Down, "\"Down\""),
            (ActionSide::Left, "\"Left\""),
        ] {
            let parsed: ActionSide = serde_json::from_str(expected).expect("valid ActionSide");
            assert_eq!(parsed, side);
            assert_eq!(serde_json::to_string(&parsed).expect("serialize"), expected);
        }
    }
}
