//! The one read of "where are we and what is on screen" used by stations and segments
//! (`docs/game-split.md` §2.3 `planObservation`/`planScene`, §4 `runner/observe` and §5 task J).
//! It combines the typed scene with a stable position and the party's lowest HP percentage, so
//! callers do not read `pos`/`sample` in slightly different ways.
//!
//! Corresponds to TypeScript `src/runner/station/observe.ts`.

use ffpr_data::Cell;
use ffpr_io::{GameIO, create_game_client};
use ffpr_skills::move_::{ReadPositionOptions, read_position};
use ffpr_skills::recovery::read_party_vitals;
use ffpr_skills::story::{StoryScene, read_scene};
use serde::Serialize;
use tokio_util::sync::CancellationToken;

use super::types::StationError;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Observation {
    pub scene: StoryScene,
    /// A positive map id; null at the title, loading or map 0.
    pub map_id: Option<i64>,
    pub cell: Option<Cell>,
    pub facing: Option<String>,
    /// False when the position read failed; the scene is still available.
    pub position_known: bool,
    pub detail: String,
}

fn scene_text(scene: &StoryScene) -> String {
    let map = match scene.map() {
        Some(map) => format!("地图 {map}"),
        None => "地图读不到".to_owned(),
    };
    format!(
        "{} · {} · 状态 {}",
        scene.kind(),
        map,
        scene.state().unwrap_or("None")
    )
}

/// Read the scene and position once; a failed position read is reported, not hidden.
pub async fn observe(
    io: &dyn GameIO,
    cancel: &CancellationToken,
) -> Result<Observation, StationError> {
    let scene_future = async { read_scene(io, cancel).await.map_err(StationError::from) };
    let position_future = async {
        read_position(io, cancel, ReadPositionOptions::default())
            .await
            .map_err(StationError::from)
    };
    let (scene, position) = tokio::try_join!(scene_future, position_future)?;
    let scene_map = scene.map();
    match position {
        ffpr_skills::move_::ReadPositionResult::Unknown { reason, position } => {
            let cell = position.as_ref().and_then(|value| value.cell);
            let facing = position.as_ref().and_then(|value| value.dir.clone());
            let detail = format!("{};位置读不到:{}", scene_text(&scene), reason.detail);
            Ok(Observation {
                scene,
                map_id: scene_map,
                cell,
                facing,
                position_known: false,
                detail,
            })
        }
        ffpr_skills::move_::ReadPositionResult::Ready { position } => {
            let detail = scene_text(&scene);
            let map_id = position.map.or(scene_map);
            let cell = position.cell;
            let facing = position.dir;
            Ok(Observation {
                scene,
                map_id,
                cell,
                facing,
                position_known: true,
                detail,
            })
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PartyHealthMember {
    pub name: String,
    pub hp: Option<i64>,
    pub max_hp: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PartyHealth {
    pub lowest_hp_percent: Option<i64>,
    pub members: Vec<PartyHealthMember>,
}

/// The lowest current HP percentage across the party; null when it cannot be read.
pub async fn read_party_health(io: &dyn GameIO, cancel: &CancellationToken) -> Option<PartyHealth> {
    let Ok(vitals) = read_party_vitals(io, cancel).await else {
        return None;
    };
    let members: Vec<PartyHealthMember> = vitals
        .members
        .into_iter()
        .map(|member| PartyHealthMember {
            name: member.name,
            hp: member.hp,
            max_hp: member.max_hp,
        })
        .collect();
    let mut lowest: Option<i64> = None;
    for member in &members {
        let (Some(hp), Some(max_hp)) = (member.hp, member.max_hp) else {
            continue;
        };
        if max_hp <= 0 {
            continue;
        }
        let percent = ((100.0 * hp as f64) / max_hp as f64).floor() as i64;
        lowest = Some(match lowest {
            None => percent,
            Some(current) => current.min(percent),
        });
    }
    Some(PartyHealth {
        lowest_hp_percent: lowest,
        members,
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PartyLevel {
    /// Character id when the bridge sent one; otherwise the display name.
    pub key: String,
    pub name: String,
    /// Confirmed level; null when that member's row could not be read.
    pub level: Option<i64>,
}

/// Party levels for the run log. Null when the party itself could not be read.
pub async fn read_party_levels(
    io: &dyn GameIO,
    cancel: &CancellationToken,
) -> Option<Vec<PartyLevel>> {
    let Ok(sample) = create_game_client(io, cancel).sample().await else {
        return None;
    };
    Some(
        sample
            .party
            .into_iter()
            .map(|member| {
                let key = match member.id {
                    Some(id) => format!("id:{id}"),
                    None => format!("name:{}", member.name.as_deref().unwrap_or("?")),
                };
                PartyLevel {
                    key,
                    name: member.name.unwrap_or_else(|| "?".to_owned()),
                    level: member.lv,
                }
            })
            .collect(),
    )
}
