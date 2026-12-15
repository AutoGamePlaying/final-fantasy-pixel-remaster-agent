//! Same-map partition detours (docs/game-split.md §3.2 `detourToCell/detourSources`, §4
//! `skills/travel/detour` and §5 task H). When a cell is in another static block of the
//! current map, walk out and come back through an entrance whose landing is in the goal's
//! block. An entrance whose landing the data does not know is listed, never walked blindly.
//!
//! Corresponds to TypeScript `src/skills/travel/detour.ts`.

use std::collections::HashSet;

use ffpr_data::{Cell, GameData};
use ffpr_io::{GameIO, create_game_client};
use tokio_util::sync::CancellationToken;

use super::graph::{
    MapPathOptions, MapPathResult, MapWorld, StaticReach, create_graph_cache, find_map_path,
    is_world_map, landing_of, map_world, static_reach,
};
use super::travel::travel_to_map_inner;
use super::types::{
    DetourEntrance, DetourEntranceExit, DetourResult, ObservedLanding, TravelError, TravelOptions,
};
use super::vehicles::{read_vehicles, route_world_modes};
use crate::interact::{rebind_fight, rebind_say, rebind_story};
use crate::move_::{
    MoveSession, NavigateOptions, NavigateResult, ReadPositionOptions, ReadPositionResult, SayHook,
    create_move_session, navigate, read_position,
};

const MAX_DETOUR_SOURCES: usize = 4;
const MAX_LISTED_SOURCES: usize = 6;
const MAX_SOURCE_EXITS: usize = 3;

fn same_cell(left: Option<Cell>, right: Option<Cell>) -> bool {
    matches!((left, right), (Some(a), Some(b)) if a == b)
}

fn cell_text(cell: Option<Cell>) -> String {
    match cell {
        None => "读不到格子".to_owned(),
        Some([x, y]) => format!("({x}, {y})"),
    }
}

fn navigate_options<'a, 'b>(
    options: &'b TravelOptions<'a>,
    session: &'b mut MoveSession,
    say: &SayHook<'a>,
) -> NavigateOptions<'b>
where
    'a: 'b,
{
    let mut nav = NavigateOptions::new(options.data);
    nav.session = Some(session);
    nav.battle = options.battle.clone();
    nav.save_slot = options.save_slot;
    nav.flee = options.flee;
    nav.fight = options.fight.as_ref().map(rebind_fight);
    nav.story = options.story.as_ref().map(rebind_story);
    nav.step_event_cells = options.step_event_cells.as_deref();
    nav.say = Some(rebind_say(say));
    nav
}

/// The floor the party stands on, when the live collision reply names it (T:2086).
async fn current_layer(
    io: &dyn GameIO,
    cancel: &CancellationToken,
    world: &MapWorld<'_>,
    map_id: i64,
) -> Option<i32> {
    if is_world_map(world, map_id) {
        return None;
    }
    match create_game_client(io, cancel).collision().await {
        Ok(collision) => {
            if collision.layers.is_empty() {
                None
            } else {
                collision
                    .search_layer
                    .and_then(|value| i32::try_from(value).ok())
            }
        }
        Err(_) => None,
    }
}

async fn walk_to_detour<'a>(
    io: &'a dyn GameIO,
    cancel: &'a CancellationToken,
    goal: Cell,
    options: &TravelOptions<'a>,
    session: &mut MoveSession,
    say: &SayHook<'a>,
) -> Result<NavigateResult, TravelError> {
    let nav = navigate_options(options, session, say);
    match options.walk.as_ref() {
        Some(walk) => Ok(walk.call(io, cancel, goal, nav).await?),
        None => Ok(navigate(io, cancel, goal, nav).await?),
    }
}

fn landing_key(landing: &ObservedLanding) -> String {
    format!(
        "{},{}:{}",
        landing.cell[0],
        landing.cell[1],
        landing
            .layer
            .map_or_else(|| "*".to_owned(), |layer| layer.to_string())
    )
}

fn gather_landings(world: &MapWorld<'_>, data: &GameData, map_id: i64) -> Vec<ObservedLanding> {
    let mut found: Vec<ObservedLanding> = Vec::new();
    let mut keys: HashSet<String> = HashSet::new();
    for point in &data.points {
        if point.map_id != map_id {
            continue;
        }
        let landing = ObservedLanding {
            cell: point.cell,
            layer: point.layer.and_then(|value| i32::try_from(value).ok()),
        };
        let key = landing_key(&landing);
        if keys.insert(key) {
            found.push(landing);
        }
    }
    // An exit from another map is an entrance too, even when the destination has no PointIn
    // row.
    for map in &data.maps {
        let source_map = map.id;
        if source_map == map_id {
            continue;
        }
        if let Some(exits) = world.exits.get(&source_map) {
            for exit in exits {
                if exit.to_map != map_id {
                    continue;
                }
                if let Some(landing) = landing_of(world, source_map, &exit.exit)
                    && keys.insert(landing_key(&landing))
                {
                    found.push(landing);
                }
            }
        }
    }
    found
}

struct SourceExit {
    cell: Cell,
    landing: Option<Cell>,
}

struct Source {
    map_id: i64,
    hops: i64,
    exits: Vec<SourceExit>,
}

/// Same-map detour core used by `detourToCell` and `travelToCell`.
pub(crate) async fn detour_to_cell_inner<'a>(
    io: &'a dyn GameIO,
    cancel: &'a CancellationToken,
    goal: Cell,
    options: &mut TravelOptions<'a>,
    session: &mut MoveSession,
    say: &SayHook<'a>,
) -> Result<DetourResult, TravelError> {
    let start = read_position(io, cancel, ReadPositionOptions::default()).await?;
    let position = match start {
        ReadPositionResult::Unknown { reason, .. } => {
            return Ok(DetourResult::Unknown {
                detail: reason.detail,
            });
        }
        ReadPositionResult::Ready { position } => position,
    };
    let Some(map_id) = position.map else {
        return Ok(DetourResult::Unknown {
            detail: "读不到当前地图或格子,不能判断要不要绕路".to_owned(),
        });
    };
    let Some(cell) = position.cell else {
        return Ok(DetourResult::Unknown {
            detail: "读不到当前地图或格子,不能判断要不要绕路".to_owned(),
        });
    };
    let world = map_world(options.data, &options.rides, &options.script_edges);
    if is_world_map(&world, map_id) {
        return Ok(DetourResult::NotNeeded {
            detail: "世界地图按步行区判断,不做同图绕行".to_owned(),
        });
    }
    let vehicles = read_vehicles(io, cancel).await;
    if !vehicles.available || !vehicles.ready {
        return Ok(DetourResult::Unknown {
            detail: vehicles
                .detail
                .unwrap_or_else(|| "读不到交通工具状态,不能判断同图绕行会不会走海路".to_owned()),
        });
    }
    let Some(world_modes) =
        route_world_modes(io, cancel, options.data, &vehicles, Some(map_id)).await
    else {
        return Ok(DetourResult::Unknown {
            detail: "读不到交通工具能走的模式".to_owned(),
        });
    };
    let mut cache = create_graph_cache();
    let start_landing = ObservedLanding {
        cell,
        layer: current_layer(io, cancel, &world, map_id).await,
    };
    let direct = static_reach(&world, map_id, start_landing, goal, None, &mut cache);
    match &direct {
        StaticReach::Reachable => {
            return Ok(DetourResult::NotNeeded {
                detail: "目标就在当前连通区".to_owned(),
            });
        }
        StaticReach::Unknown { detail } => {
            return Ok(DetourResult::NotNeeded {
                detail: format!("没有证据说目标不连通:{detail}"),
            });
        }
        StaticReach::Unreachable => {}
    }

    let landings: Vec<ObservedLanding> = gather_landings(&world, options.data, map_id)
        .into_iter()
        .filter(|landing| !same_cell(Some(landing.cell), Some(cell)))
        .collect();
    let mut reachable: Vec<ObservedLanding> = Vec::new();
    for landing in landings {
        if matches!(
            static_reach(&world, map_id, landing, goal, None, &mut cache),
            StaticReach::Reachable
        ) {
            reachable.push(landing);
        }
    }

    let mut sources: Vec<Source> = Vec::new();
    for map in &options.data.maps {
        let source_map = map.id;
        if source_map == map_id {
            continue;
        }
        let mut exits: Vec<SourceExit> = Vec::new();
        if let Some(rows) = world.exits.get(&source_map) {
            for exit in rows {
                if exit.to_map != map_id {
                    continue;
                }
                let Some(landing) = landing_of(&world, source_map, &exit.exit) else {
                    continue;
                };
                if !matches!(
                    static_reach(&world, map_id, landing, goal, None, &mut cache),
                    StaticReach::Reachable
                ) {
                    continue;
                }
                exits.push(SourceExit {
                    cell: exit.cell,
                    landing: Some(landing.cell),
                });
            }
        }
        if exits.is_empty() {
            continue;
        }
        let mut path_options = MapPathOptions::new(options.data, map_id, source_map, &world_modes);
        path_options.start = Some(cell);
        path_options.goal = None;
        path_options.rides = Some(&options.rides);
        path_options.script_edges = Some(&options.script_edges);
        path_options.flags = options.flags.as_ref();
        let path = find_map_path(&path_options);
        let hop_count = match path {
            MapPathResult::Found { hops, .. } => hops.len() as i64,
            MapPathResult::Failed { .. } => continue,
        };
        sources.push(Source {
            map_id: source_map,
            hops: hop_count,
            exits,
        });
    }
    sources.sort_by(|left, right| {
        left.hops
            .cmp(&right.hops)
            .then(left.map_id.cmp(&right.map_id))
    });

    for source in sources.iter().take(MAX_DETOUR_SOURCES) {
        let saved_goal = options.goal;
        let saved_goal_layer = options.goal_layer;
        options.goal = None;
        options.goal_layer = None;
        let out = travel_to_map_inner(io, cancel, source.map_id, options, session, say).await?;
        let back_result = if out.reached {
            Some(travel_to_map_inner(io, cancel, map_id, options, session, say).await?)
        } else {
            None
        };
        options.goal = saved_goal;
        options.goal_layer = saved_goal_layer;
        if back_result.is_none() {
            continue;
        }
        let Some(back) = back_result else {
            continue;
        };
        if !back.reached {
            continue;
        }
        let now = read_position(io, cancel, ReadPositionOptions::default()).await?;
        let now_cell = match now {
            ReadPositionResult::Ready { position }
                if position.map == Some(map_id) && position.cell.is_some() =>
            {
                let Some(cell) = position.cell else {
                    continue;
                };
                cell
            }
            _ => continue,
        };
        let walked = walk_to_detour(io, cancel, goal, options, session, say).await?;
        let cell_value = match &walked {
            NavigateResult::Arrived(arrived) => arrived.cell,
            _ => continue,
        };
        let mut hops = out.hops;
        hops.extend(back.hops);
        return Ok(DetourResult::Detoured {
            map_id,
            cell: cell_value,
            hops,
            detail: format!(
                "目标 {} 和原来所在的区域不连通,先出去绕一圈再进来。从地图 {} 回来落在 {}。",
                cell_text(Some(goal)),
                source.map_id,
                cell_text(Some(now_cell))
            ),
        });
    }

    let entrances: Vec<DetourEntrance> = sources
        .iter()
        .take(MAX_LISTED_SOURCES)
        .map(|source| DetourEntrance {
            map_id: source.map_id,
            exits: source
                .exits
                .iter()
                .take(MAX_SOURCE_EXITS)
                .map(|exit| DetourEntranceExit {
                    cell: exit.cell,
                    landing: exit.landing,
                })
                .collect(),
        })
        .collect();
    if !reachable.is_empty() {
        return Ok(DetourResult::NoEntrance {
            detail: format!(
                "目标 {} 和你现在所在的区域不连通。能走到目标的落点有:{}。没有找到能自动走通的绕行入口。",
                cell_text(Some(goal)),
                reachable
                    .iter()
                    .map(|landing| cell_text(Some(landing.cell)))
                    .collect::<Vec<_>>()
                    .join("、")
            ),
            reachable,
            sources: entrances,
        });
    }
    if !entrances.is_empty() {
        return Ok(DetourResult::NoEntrance {
            detail: format!(
                "目标 {} 和你现在所在的区域不连通,按地图数据也没有落到目标区的入口;这一块可能要从还没走过的出口或机关进来。",
                cell_text(Some(goal))
            ),
            reachable,
            sources: entrances,
        });
    }
    Ok(DetourResult::NoEntrance {
        detail: format!(
            "目标 {} 和你现在所在的区域不连通,地图数据里也没有别的入口能到这一块。",
            cell_text(Some(goal))
        ),
        reachable,
        sources: Vec::new(),
    })
}

/// When a cell is in another block of the current map, walk out and come back through an
/// entrance that does reach it. 11-09, Walse Castle 54: (36,33) cannot reach the world-map
/// exit, but entering again from map 55 at (28,33) can. 11-09, map 261: a landing in another
/// block is dropped, because that was the round trip that kept the party in the wrong block.
pub async fn detour_to_cell<'a>(
    io: &'a dyn GameIO,
    cancel: &'a CancellationToken,
    goal: Cell,
    mut options: TravelOptions<'a>,
) -> Result<DetourResult, TravelError> {
    let mut default_session = create_move_session();
    let session: &mut MoveSession = match options.session.take() {
        Some(session) => session,
        None => &mut default_session,
    };
    let say = options.say.clone().unwrap_or_else(|| SayHook::new(|_| {}));
    detour_to_cell_inner(io, cancel, goal, &mut options, session, &say).await
}
