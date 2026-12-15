//! Shared fake-game assembly (`src/host/sim-io.ts`).
//!
//! `open_sim_game` builds the same pieces for every host: the new-game state from
//! `<deps>/sim/<game>-start.json` (or a preloaded chapter snapshot), the repository, and the
//! `createSimGameIO` instance. `--start` keeps the rest of the loaded state and only moves the
//! party position, matching the old command line.

use std::sync::Arc;

use anyhow::anyhow;
use ffpr_data::shared::Env;
use ffpr_data::{CellTuple, FlagGraph, GameData};
use ffpr_io::sim::{
    GameRepository, GameState, LoadStartStateOptions, SimGameIO, SimGameIOOptions,
    create_sim_game_io, load_start_state,
};
use tokio_util::sync::CancellationToken;

/// Teleport position that keeps the rest of the loaded state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SimStartPosition {
    pub map_id: i64,
    pub cell: CellTuple,
}

/// Options for [`open_sim_game`], mirroring `OpenSimGameOptions` in `src/host/sim-io.ts`.
pub struct OpenSimGameOptions {
    pub game: String,
    pub data: Arc<GameData>,
    pub graph: Option<FlagGraph>,
    pub signal: Option<CancellationToken>,
    /// Preloaded state; omitted loads the new-game file.
    pub state: Option<GameState>,
    /// Test/host teleport that keeps the rest of the loaded state.
    pub start: Option<SimStartPosition>,
    /// Walked cells between normal battles; omitted uses the sim default.
    pub encounters: Option<f64>,
    /// Fake-clock cost of one walked cell; omitted uses 20 like the command line.
    pub milliseconds_per_cell: Option<f64>,
    /// Seed shared by encounter and story random picks; omitted uses the sim default 1.
    pub seed: Option<f64>,
    pub env: Option<Env>,
}

/// One fake-game state and its `GameIO`; the only place host composes these two modules.
pub struct OpenSimGame {
    pub io: SimGameIO,
    /// The same mutable state the IO drives; the pre-run saves its final snapshot.
    pub state: GameState,
    /// Read-only repository behind the fake game, used to format preflight door hints.
    pub repository: GameRepository,
}

/// Builds one fake-game state and its `GameIO`, mirroring `openSimGame`.
pub async fn open_sim_game(options: OpenSimGameOptions) -> anyhow::Result<OpenSimGame> {
    let env = options.env.clone().unwrap_or_else(Env::process);
    let state = match options.state {
        Some(state) => state,
        None => load_start_state(
            &options.game,
            LoadStartStateOptions {
                data: Some(Arc::clone(&options.data)),
                env: Some(env.clone()),
            },
            options.signal.as_ref(),
        )
        .await
        .map_err(|error| anyhow!(error.to_string()))?,
    };
    if let Some(start) = &options.start {
        let cell: CellTuple = [start.cell[0], start.cell[1]];
        state
            .change_map(start.map_id, cell, None)
            .map_err(|error| anyhow!(error.to_string()))?;
        let vehicle = state.snapshot().vehicle;
        if let Some(vehicle) = vehicle
            && vehicle.riding
        {
            state.set_vehicle(Some(ffpr_io::sim::VehicleState {
                map_id: start.map_id,
                cell,
                ..vehicle
            }));
        }
    }
    let repository = GameRepository::new(Arc::clone(&options.data), Some(env));
    let io = create_sim_game_io(
        state.clone(),
        repository.clone(),
        SimGameIOOptions {
            milliseconds_per_cell: Some(options.milliseconds_per_cell.unwrap_or(20.0)),
            encounter_every_steps: options.encounters,
            seed: options.seed,
            graph: options.graph,
            layers: None,
            signal: options.signal,
        },
    )
    .map_err(anyhow::Error::msg)?;
    Ok(OpenSimGame {
        io,
        state,
        repository,
    })
}
