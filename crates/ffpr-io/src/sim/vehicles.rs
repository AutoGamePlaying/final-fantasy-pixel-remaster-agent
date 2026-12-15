//! Vehicles in the offline fake game (`docs/migration-plan.md` §2 principle 1, §4 `vehicles` and
//! §6 M4; `docs/rust-plan.md` §2 R2).
//!
//! Corresponds to TypeScript `src/io/sim/vehicles.ts`. Boarding stands on the parked vehicle's
//! cell; leaving a sea vehicle steps onto a walkable neighbour and leaves the vehicle where it
//! floats. Terrain checks stay in [`super::GameRepository`] so this module only owns the
//! party/vehicle relation.

use ffpr_data::{CellTuple, map_layer_at};
use serde::Serialize;
use thiserror::Error;

use crate::replies::Vehicle;

use super::repository::GameRepository;
use super::state::{GameState, SimStateError};
use super::types::{Facing, GameStateSnapshot, TravelMode, VehicleKind, VehicleState};

/// Errors returned by offline vehicle boarding/dismounting helpers.
///
/// Chinese error messages match `src/io/sim/vehicles.ts` verbatim.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{0}")]
pub struct SimVehicleError(pub String);

impl SimVehicleError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl From<SimStateError> for SimVehicleError {
    fn from(error: SimStateError) -> Self {
        Self(error.0)
    }
}

/// Outcome of [`toggle_vehicle`], matching the `{ ok, error }` object in `src/io/sim/vehicles.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToggleVehicleResult {
    pub ok: bool,
    pub error: Option<String>,
}

// A sea vehicle is left where it floats; the party steps to the first walkable neighbour.
const DISMOUNT_OFFSETS: [CellTuple; 4] = [[0, -1], [1, 0], [0, 1], [-1, 0]];

const fn direction_value(facing: Facing) -> i64 {
    match facing {
        Facing::Up => 0,
        Facing::Right => 1,
        Facing::Down => 2,
        Facing::Left => 3,
    }
}

/// Returns the party's current travel mode: the vehicle kind while riding, otherwise `Walk`.
pub fn travel_mode(snapshot: &GameStateSnapshot) -> TravelMode {
    match &snapshot.vehicle {
        Some(vehicle) if vehicle.riding => vehicle.kind.into(),
        _ => TravelMode::Walk,
    }
}

/// Returns `true` when two grid cells share both coordinates.
pub const fn same_cell(left: CellTuple, right: CellTuple) -> bool {
    left[0] == right[0] && left[1] == right[1]
}

/// Returns the live bridge's `MapConstants.TransportationType` name for `kind`.
pub const fn vehicle_type_name(kind: VehicleKind) -> &'static str {
    match kind {
        VehicleKind::Chocobo => "YellowChocobo",
        VehicleKind::BlackChocobo => "BlackChocobo",
        VehicleKind::Ship => "Ship",
        VehicleKind::Drake => "Drake",
        VehicleKind::Airship => "Airship",
        VehicleKind::Submarine => "Submarine",
    }
}

/// Keep a riding vehicle under the party; a parked one stays where it was left.
pub fn move_riding_vehicle(
    state: &GameState,
    repository: &GameRepository,
    map_id: i64,
    cell: CellTuple,
) {
    let Some(vehicle) = state.snapshot().vehicle else {
        return;
    };
    if !vehicle.riding {
        return;
    }
    let land_vehicle = matches!(
        vehicle.kind,
        VehicleKind::Chocobo | VehicleKind::BlackChocobo
    );
    if land_vehicle
        && repository
            .map(map_id)
            .and_then(|map| map.world.as_ref())
            .is_none()
    {
        return;
    }
    state.set_vehicle(Some(VehicleState {
        map_id,
        cell,
        ..vehicle
    }));
}

/// The real game boards a chocobo or ship by stepping onto its cell (only the drake, airship
/// and submarine need a confirm). Map 189 exits "while riding", so a party that dismounted for
/// the meteorite scene mounts the waiting bird again just by walking onto it.
pub fn board_on_step(state: &GameState) -> Result<(), SimVehicleError> {
    let snapshot = state.snapshot();
    let Some(vehicle) = &snapshot.vehicle else {
        return Ok(());
    };
    if vehicle.riding || vehicle.enabled == Some(false) {
        return Ok(());
    }
    if vehicle.map_id != snapshot.position.map_id {
        return Ok(());
    }
    if !same_cell(vehicle.cell, snapshot.position.cell) {
        return Ok(());
    }
    if matches!(
        vehicle.kind,
        VehicleKind::Drake | VehicleKind::Airship | VehicleKind::Submarine
    ) {
        return Ok(());
    }
    state.set_riding(true)?;
    Ok(())
}

/// Enter boards the vehicle on the party's cell; Enter while riding leaves it where it can be
/// left. A cell with no parked vehicle or no safe landing is a no-op, not a failed key.
pub fn toggle_vehicle(
    state: &GameState,
    repository: &GameRepository,
) -> Result<ToggleVehicleResult, SimVehicleError> {
    let snapshot = state.snapshot();
    let Some(vehicle) = &snapshot.vehicle else {
        return Ok(ToggleVehicleResult {
            ok: true,
            error: None,
        });
    };
    if !vehicle.riding {
        if vehicle.enabled != Some(false)
            && vehicle.map_id == snapshot.position.map_id
            && same_cell(vehicle.cell, snapshot.position.cell)
        {
            state.set_riding(true)?;
        }
        return Ok(ToggleVehicleResult {
            ok: true,
            error: None,
        });
    }
    if vehicle.kind == VehicleKind::Ship {
        // The decompiled FieldPlayer.GetOff is the only clue and its body is stripped; the real
        // ship confirm behaviour is not known. Do not invent a landing on Enter.
        return Err(SimVehicleError::new(
            "假游戏不知道真游戏在船上按确认会怎样；下船应靠走上陆地格",
        ));
    }
    let Some(landing) = dismount_cell(&snapshot, repository) else {
        return Ok(ToggleVehicleResult {
            ok: true,
            error: None,
        });
    };
    state.set_riding(false)?;
    if !same_cell(landing, snapshot.position.cell) {
        state.move_to(landing);
    }
    Ok(ToggleVehicleResult {
        ok: true,
        error: None,
    })
}

fn dismount_cell(snapshot: &GameStateSnapshot, repository: &GameRepository) -> Option<CellTuple> {
    let map_id = snapshot.position.map_id;
    let layer = snapshot.position.layer;
    if repository
        .can_walk(map_id, snapshot.position.cell, layer, None)
        .walkable
    {
        return Some(snapshot.position.cell);
    }
    for [dx, dy] in DISMOUNT_OFFSETS {
        let cell = [
            snapshot.position.cell[0] + dx,
            snapshot.position.cell[1] + dy,
        ];
        if repository.can_walk(map_id, cell, layer, None).walkable {
            return Some(cell);
        }
    }
    None
}

/// Builds the `vehicles.list` entries returned by `query("vehicles")`.
pub fn vehicles_reply(state: &GameState, repository: &GameRepository) -> Vec<Vehicle> {
    let snapshot = state.snapshot();
    let Some(vehicle) = &snapshot.vehicle else {
        return Vec::new();
    };
    vec![vehicle_of(vehicle, snapshot.position.facing, repository)]
}

fn vehicle_of(vehicle: &VehicleState, facing: Facing, repository: &GameRepository) -> Vehicle {
    let map = repository.map(vehicle.map_id);
    Vehicle {
        id: Some(0),
        r#type: None,
        type_name: Some(vehicle_type_name(vehicle.kind).to_owned()),
        map: Some(vehicle.map_id),
        cell: Some(vehicle.cell),
        layer: map.and_then(|found| map_layer_at(&found.file, vehicle.cell).map(i64::from)),
        direction: Some(direction_value(facing)),
        enabled: Some(vehicle.enabled.unwrap_or(true)),
        riding: Some(vehicle.riding),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::replies::parse_vehicles;
    use crate::sim::testing::{FieldStateOptions, fixture_repository, state_at};
    use crate::sim::types::{Facing, TravelMode, VehicleKind, VehicleState};

    use super::{
        board_on_step, move_riding_vehicle, same_cell, toggle_vehicle, travel_mode,
        vehicle_type_name, vehicles_reply,
    };

    fn parked(kind: VehicleKind, map_id: i64, cell: [i64; 2], riding: bool) -> VehicleState {
        VehicleState {
            kind,
            map_id,
            cell,
            riding,
            enabled: None,
            transportation_id: None,
        }
    }

    #[test]
    fn travel_mode_and_type_names_follow_riding_vehicle() {
        let state = state_at(1, [2, 2], FieldStateOptions::default());
        assert_eq!(travel_mode(&state.snapshot()), TravelMode::Walk);

        state.set_vehicle(Some(parked(VehicleKind::Chocobo, 1, [2, 2], false)));
        assert_eq!(travel_mode(&state.snapshot()), TravelMode::Walk);

        state.set_riding(true).expect("ride chocobo");
        assert_eq!(travel_mode(&state.snapshot()), TravelMode::Chocobo);

        assert_eq!(vehicle_type_name(VehicleKind::Chocobo), "YellowChocobo");
        assert_eq!(vehicle_type_name(VehicleKind::BlackChocobo), "BlackChocobo");
        assert_eq!(vehicle_type_name(VehicleKind::Ship), "Ship");
        assert_eq!(vehicle_type_name(VehicleKind::Drake), "Drake");
        assert_eq!(vehicle_type_name(VehicleKind::Airship), "Airship");
        assert_eq!(vehicle_type_name(VehicleKind::Submarine), "Submarine");
        assert!(same_cell([2, 2], [2, 2]));
        assert!(!same_cell([2, 2], [2, 3]));
    }

    #[test]
    fn move_riding_vehicle_tracks_world_moves_and_keeps_land_mounts_outside_indoor_maps() {
        let repository = fixture_repository();
        let state = state_at(
            1,
            [2, 2],
            FieldStateOptions {
                layer: Some(0),
                vehicle: Some(parked(VehicleKind::Chocobo, 1, [2, 2], true)),
                ..FieldStateOptions::default()
            },
        );

        move_riding_vehicle(&state, &repository, 1, [2, 3]);
        assert_eq!(
            state
                .snapshot()
                .vehicle
                .as_ref()
                .map(|v| (v.map_id, v.cell)),
            Some((1, [2, 3]))
        );

        // Entering an indoor map (map 2 has no world data) keeps the land vehicle on the world map.
        move_riding_vehicle(&state, &repository, 2, [1, 3]);
        assert_eq!(
            state
                .snapshot()
                .vehicle
                .as_ref()
                .map(|v| (v.map_id, v.cell)),
            Some((1, [2, 3]))
        );

        // Non-land vehicles still follow the map transition.
        state.set_vehicle(Some(parked(VehicleKind::Ship, 1, [0, 0], true)));
        move_riding_vehicle(&state, &repository, 2, [1, 3]);
        assert_eq!(
            state
                .snapshot()
                .vehicle
                .as_ref()
                .map(|v| (v.map_id, v.cell)),
            Some((2, [1, 3]))
        );
    }

    #[test]
    fn board_on_step_boards_chocobo_and_ship_only_when_enabled_and_on_cell() {
        let state = state_at(
            1,
            [2, 2],
            FieldStateOptions {
                layer: Some(0),
                vehicle: Some(parked(VehicleKind::Chocobo, 1, [2, 2], false)),
                ..FieldStateOptions::default()
            },
        );
        board_on_step(&state).expect("board chocobo");
        assert_eq!(
            state.snapshot().vehicle.as_ref().map(|v| v.riding),
            Some(true)
        );

        // Disabled vehicle does not auto-board.
        let mut disabled = parked(VehicleKind::Ship, 1, [2, 2], false);
        disabled.enabled = Some(false);
        state.set_vehicle(Some(disabled));
        board_on_step(&state).expect("disabled ship");
        assert_eq!(
            state.snapshot().vehicle.as_ref().map(|v| v.riding),
            Some(false)
        );

        // Airship, drake, and submarine require Enter rather than stepping on them.
        for kind in [
            VehicleKind::Drake,
            VehicleKind::Airship,
            VehicleKind::Submarine,
        ] {
            state.set_vehicle(Some(parked(kind, 1, [2, 2], false)));
            board_on_step(&state).expect("non-step vehicle");
            assert_eq!(
                state.snapshot().vehicle.as_ref().map(|v| v.riding),
                Some(false)
            );
        }
    }

    #[test]
    fn toggle_vehicle_boards_dismounts_and_rejects_confirm_on_ship() {
        let repository = fixture_repository();
        let state = state_at(
            1,
            [2, 2],
            FieldStateOptions {
                layer: Some(0),
                vehicle: Some(parked(VehicleKind::Airship, 1, [2, 2], false)),
                ..FieldStateOptions::default()
            },
        );

        let board = toggle_vehicle(&state, &repository).expect("board airship");
        assert!(board.ok);
        assert_eq!(board.error, None);
        assert_eq!(
            state.snapshot().vehicle.as_ref().map(|v| v.riding),
            Some(true)
        );

        // Dismount on a walkable cell leaves the vehicle right there.
        let dismount = toggle_vehicle(&state, &repository).expect("dismount airship");
        assert!(dismount.ok);
        assert_eq!(
            state.snapshot().vehicle.as_ref().map(|v| v.riding),
            Some(false)
        );
        assert_eq!(state.snapshot().position.cell, [2, 2]);

        // Dismount from water [1,0] over adjacent walkable shore [2,0] steps onto shore and
        // leaves the vehicle parked at [1,0].
        state.move_to([1, 0]);
        state.set_vehicle(Some(parked(VehicleKind::Airship, 1, [1, 0], true)));
        toggle_vehicle(&state, &repository).expect("dismount onto shore");
        assert_eq!(
            state.snapshot().vehicle.as_ref().map(|v| v.riding),
            Some(false)
        );
        assert_eq!(
            state.snapshot().vehicle.as_ref().map(|v| v.cell),
            Some([1, 0])
        );
        assert_eq!(state.snapshot().position.cell, [2, 0]);

        // Dismount over water with no walkable neighbour ([0,7]) is a no-op.
        state.move_to([0, 7]);
        state.set_vehicle(Some(parked(VehicleKind::Airship, 1, [0, 7], true)));
        toggle_vehicle(&state, &repository).expect("dismount no-op over deep water");
        assert_eq!(
            state.snapshot().vehicle.as_ref().map(|v| v.riding),
            Some(true)
        );
        assert_eq!(state.snapshot().position.cell, [0, 7]);

        // Ship confirm throws the verbatim Chinese error.
        state.set_vehicle(Some(parked(VehicleKind::Ship, 1, [0, 0], true)));
        let err = toggle_vehicle(&state, &repository).expect_err("ship confirm rejected");
        assert!(
            err.to_string().contains("下船应靠走上陆地格"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn vehicles_reply_matches_bridge_shape_and_key_order() {
        let repository = fixture_repository();
        let state = state_at(
            1,
            [2, 2],
            FieldStateOptions {
                layer: Some(0),
                facing: Facing::Left,
                vehicle: Some(parked(VehicleKind::Chocobo, 1, [2, 2], true)),
                ..FieldStateOptions::default()
            },
        );

        let list = vehicles_reply(&state, &repository);
        assert_eq!(list.len(), 1);
        let encoded = serde_json::to_value(&list[0]).expect("serialize vehicle");
        let keys: Vec<&str> = encoded
            .as_object()
            .expect("vehicle object")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            vec![
                "id",
                "type",
                "typeName",
                "map",
                "cell",
                "layer",
                "direction",
                "enabled",
                "riding",
            ]
        );
        assert_eq!(
            encoded,
            json!({
                "id": 0,
                "type": null,
                "typeName": "YellowChocobo",
                "map": 1,
                "cell": [2, 2],
                "layer": null,
                "direction": 3,
                "enabled": true,
                "riding": true,
            })
        );

        let parsed = parse_vehicles(&json!({
            "ok": true,
            "vehicles": { "ready": true, "list": list },
        }))
        .expect("parse vehicles reply");
        assert!(parsed.ready);
        assert_eq!(parsed.list.len(), 1);
        assert_eq!(parsed.list[0].type_name.as_deref(), Some("YellowChocobo"));
        assert_eq!(parsed.list[0].direction, Some(3));
        assert_eq!(parsed.list[0].riding, Some(true));
    }
}
