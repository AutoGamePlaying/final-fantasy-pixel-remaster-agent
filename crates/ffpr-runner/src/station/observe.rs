//! The one read of "where are we and what is on screen" used by stations and segments
//! (`docs/game-split.md` §2.3 `planObservation`/`planScene`, §4 `runner/observe` and §5 task J).
//! It combines the typed scene with a stable position and the party's lowest HP percentage, so
//! callers do not read `pos`/`sample` in slightly different ways.
//!
//! Corresponds to TypeScript `src/runner/station/observe.ts`.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use ffpr_data::Cell;
use ffpr_io::live::RECENT_INPUT_LIMIT;
use ffpr_io::{
    BattleMenu, BattleUnit, GameClientError, GameIO, Items, Position, Sample, SampleSection,
    TextInput, create_game_client,
};
use ffpr_skills::move_::{ReadPositionOptions, read_position};
use ffpr_skills::recovery::read_party_vitals;
use ffpr_skills::story::{StoryScene, choice_from_sample, dialog_content, read_scene};
use serde::Serialize;
use tokio_util::sync::CancellationToken;

use crate::log::{
    FailureBattleEnemy, FailureBattleState, FailureDialogState, FailureGameState, FailureItem,
    FailureMapState, FailurePartyMember, RecentInputRecord,
};

use super::types::StationError;

/// Default total wall-clock budget for capturing live game state on failure/block (task 182).
pub const DEFAULT_FAILURE_STATE_TIMEOUT: Duration = Duration::from_secs(3);

/// Optional synchronous provider returning recent virtual-gamepad inputs (at most 30).
pub type RecentInputsFn = Arc<dyn Fn() -> Vec<RecentInputRecord> + Send + Sync>;

/// Enables read-only live failure-state capture on `blocked` and failed/blocked `station.end`.
#[derive(Clone)]
pub struct FailureStateCapture {
    /// Total budget across all read-only bridge queries (default 3 seconds).
    pub timeout: Duration,
    /// Optional ring-buffer snapshot provider from live IO.
    pub recent_inputs: Option<RecentInputsFn>,
}

impl Default for FailureStateCapture {
    fn default() -> Self {
        Self {
            timeout: DEFAULT_FAILURE_STATE_TIMEOUT,
            recent_inputs: None,
        }
    }
}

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

enum ReadStepError {
    Timeout,
    Cancelled,
    Failed(String),
}

async fn run_read_with_budget<T, F, Fut>(
    deadline: tokio::time::Instant,
    outer_cancel: &CancellationToken,
    op: F,
) -> Result<T, ReadStepError>
where
    F: FnOnce(CancellationToken) -> Fut,
    Fut: Future<Output = Result<T, GameClientError>>,
{
    if outer_cancel.is_cancelled() {
        return Err(ReadStepError::Cancelled);
    }
    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
    if remaining.is_zero() {
        return Err(ReadStepError::Timeout);
    }
    let step_cancel = outer_cancel.child_token();
    let fut = op(step_cancel.clone());
    match tokio::time::timeout(remaining, fut).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(error)) => {
            if outer_cancel.is_cancelled() {
                Err(ReadStepError::Cancelled)
            } else {
                Err(ReadStepError::Failed(error.to_string()))
            }
        }
        Err(_) => {
            step_cancel.cancel();
            Err(ReadStepError::Timeout)
        }
    }
}

fn is_unsupported_bridge_query(message: &str) -> bool {
    message.contains("unknown_op")
        || message.contains("未知")
        || message.contains("不认识")
        || message.contains("不支持")
}

fn classify_failure_screen(
    pos: Option<&Position>,
    sample: Option<&Sample>,
    text_input: Option<&TextInput>,
) -> Option<String> {
    if pos.is_none() && sample.is_none() {
        return None;
    }
    let state = pos.and_then(|p| p.state.as_deref()).or_else(|| {
        sample
            .and_then(|s| s.scene.as_ref())
            .and_then(|sc| sc.state.as_deref())
    });
    let map = pos
        .and_then(|p| p.map)
        .or_else(|| sample.and_then(|s| s.user.as_ref()).and_then(|u| u.map_id))
        .filter(|&id| id > 0);
    if sample
        .and_then(|s| s.gameover.as_ref())
        .is_some_and(|gameover| gameover.open)
    {
        return Some("gameover".to_owned());
    }
    if sample
        .and_then(|s| s.scene.as_ref())
        .and_then(|scene| scene.name.as_deref())
        == Some("Title")
        || matches!(state, Some("Title" | "GotoTitle"))
    {
        return Some("title".to_owned());
    }
    let focused_input = text_input
        .filter(|input| input.open)
        .is_some_and(|input| input.fields.iter().any(|field| field.focused));
    if focused_input || state == Some("ChangeName") {
        return Some("naming".to_owned());
    }
    if sample.and_then(choice_from_sample).is_some() {
        return Some("choice".to_owned());
    }
    let battle = sample.and_then(|s| s.battle.as_ref());
    if pos.is_some_and(|p| p.battle)
        || state == Some("Battle")
        || battle.is_some_and(|b| b.active)
        || battle.and_then(|b| b.boss) == Some(true)
        || battle
            .and_then(|b| b.enemies.as_ref())
            .is_some_and(|enemies| !enemies.is_empty())
    {
        return Some("battle".to_owned());
    }
    if state == Some("Shop") {
        return Some("shop".to_owned());
    }
    if state == Some("Menu") {
        return Some("menu".to_owned());
    }
    let dialog = sample.and_then(|s| dialog_content(s.dialog.as_ref()));
    if dialog.is_some()
        || pos.is_some_and(|p| p.dialog)
        || matches!(state, Some("Message" | "FieldHelp"))
    {
        return Some("dialog".to_owned());
    }
    if state == Some("Player") && map.is_some() {
        return Some("free".to_owned());
    }
    Some("loading".to_owned())
}

fn build_failure_map(pos: Option<&Position>, sample: Option<&Sample>) -> Option<FailureMapState> {
    let id = pos
        .and_then(|p| p.map)
        .or_else(|| sample.and_then(|s| s.user.as_ref()).and_then(|u| u.map_id))
        .filter(|&id| id > 0);
    let cell = pos
        .and_then(|p| p.cell)
        .or_else(|| sample.and_then(|s| s.field.as_ref()).and_then(|f| f.cell));
    let facing = pos
        .and_then(|p| p.dir.as_deref())
        .map(str::trim)
        .filter(|dir| !dir.is_empty())
        .map(str::to_owned);
    if id.is_none() && cell.is_none() && facing.is_none() {
        return None;
    }
    Some(FailureMapState { id, cell, facing })
}

fn build_failure_dialog(sample: Option<&Sample>) -> Option<FailureDialogState> {
    let sample = sample?;
    if let Some(choice) = choice_from_sample(sample) {
        let (speaker, lines) = match choice.question {
            Some(question) => (question.speaker, question.lines),
            None => (None, Vec::new()),
        };
        return Some(FailureDialogState {
            speaker,
            lines,
            options: choice.options,
            cursor: choice.default_index,
        });
    }
    let dialog = dialog_content(sample.dialog.as_ref())?;
    Some(FailureDialogState {
        speaker: dialog.speaker,
        lines: dialog.lines,
        options: Vec::new(),
        cursor: None,
    })
}

fn battle_enemies_from(units: &[BattleUnit]) -> Vec<FailureBattleEnemy> {
    units
        .iter()
        .map(|unit| FailureBattleEnemy {
            name: unit
                .name
                .as_deref()
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .unwrap_or("?")
                .to_owned(),
            hp: unit.hp,
            max_hp: unit.max_hp,
        })
        .collect()
}

fn build_failure_battle(
    sample: Option<&Sample>,
    battle_menu: Option<&BattleMenu>,
) -> Option<FailureBattleState> {
    let enemy_units = battle_menu
        .and_then(|menu| menu.enemies.as_deref())
        .filter(|rows| !rows.is_empty())
        .or_else(|| {
            sample
                .and_then(|s| s.battle.as_ref())
                .and_then(|battle| battle.enemies.as_deref())
        })
        .or_else(|| battle_menu.and_then(|menu| menu.enemies.as_deref()));
    let enemies = enemy_units.map(battle_enemies_from).unwrap_or_default();

    let actor = battle_menu
        .and_then(|menu| menu.actor.as_deref())
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned);

    let player_units = battle_menu
        .and_then(|menu| menu.players.as_deref())
        .filter(|rows| !rows.is_empty())
        .or_else(|| {
            sample
                .and_then(|s| s.battle.as_ref())
                .and_then(|battle| battle.players.as_deref())
        })
        .or_else(|| battle_menu.and_then(|menu| menu.players.as_deref()));

    let mut turn_order: Vec<String> = player_units
        .map(|units| {
            units
                .iter()
                .filter_map(|unit| {
                    unit.name
                        .as_deref()
                        .map(str::trim)
                        .filter(|name| !name.is_empty())
                        .map(str::to_owned)
                })
                .collect()
        })
        .unwrap_or_default();

    if let Some(ref current_actor) = actor {
        if let Some(pos) = turn_order.iter().position(|name| name == current_actor) {
            turn_order.rotate_left(pos);
        } else {
            turn_order.insert(0, current_actor.clone());
        }
    }

    if enemies.is_empty() && actor.is_none() && turn_order.is_empty() {
        return None;
    }
    Some(FailureBattleState {
        enemies,
        actor,
        turn_order,
    })
}

fn build_failure_party(sample: &Sample) -> Option<Vec<FailurePartyMember>> {
    if sample.errors.contains_key(&SampleSection::Party) {
        return None;
    }
    Some(
        sample
            .party
            .iter()
            .map(|member| FailurePartyMember {
                name: member
                    .name
                    .as_deref()
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                    .unwrap_or("?")
                    .to_owned(),
                level: member.lv,
                hp: member.hp,
                max_hp: member.max_hp,
                mp: member.mp,
                max_mp: member.max_mp,
                status: member.status.clone(),
            })
            .collect(),
    )
}

fn build_failure_items(items: &Items) -> Vec<FailureItem> {
    let mut out = Vec::with_capacity(items.normal.len() + items.important.len());
    for row in &items.normal {
        if row.name.is_none() && row.count.is_none() {
            continue;
        }
        out.push(FailureItem {
            name: row
                .name
                .as_deref()
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .unwrap_or("?")
                .to_owned(),
            count: row.count,
            important: None,
        });
    }
    for row in &items.important {
        if row.name.is_none() && row.count.is_none() {
            continue;
        }
        out.push(FailureItem {
            name: row
                .name
                .as_deref()
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .unwrap_or("?")
                .to_owned(),
            count: row.count,
            important: Some(true),
        });
    }
    out
}

/// Captures a best-effort read-only game state snapshot within `config.timeout` (default 3 s).
///
/// Never sends any game input and never returns an error: partial reads and read errors/timeouts
/// are recorded on the returned [`FailureGameState`] so logging never alters station outcomes.
pub async fn capture_failure_state(
    io: &dyn GameIO,
    config: &FailureStateCapture,
    cancel: &CancellationToken,
) -> FailureGameState {
    let mut recent_inputs = config
        .recent_inputs
        .as_ref()
        .map(|getter| getter())
        .unwrap_or_default();
    if recent_inputs.len() > RECENT_INPUT_LIMIT {
        recent_inputs = recent_inputs.split_off(recent_inputs.len() - RECENT_INPUT_LIMIT);
    }

    let deadline = tokio::time::Instant::now() + config.timeout;
    let mut errors: Vec<String> = Vec::new();
    let mut timed_out = false;
    let mut cancelled = false;

    let mut pos: Option<Position> = None;
    match run_read_with_budget(deadline, cancel, |step_cancel| async move {
        create_game_client(io, &step_cancel).pos().await
    })
    .await
    {
        Ok(value) => pos = Some(value),
        Err(ReadStepError::Timeout) => timed_out = true,
        Err(ReadStepError::Cancelled) => cancelled = true,
        Err(ReadStepError::Failed(msg)) => errors.push(format!("读位置失败：{msg}")),
    }

    let mut sample: Option<Sample> = None;
    if !timed_out && !cancelled {
        match run_read_with_budget(deadline, cancel, |step_cancel| async move {
            create_game_client(io, &step_cancel).sample().await
        })
        .await
        {
            Ok(value) => {
                for (section, msg) in &value.errors {
                    errors.push(format!("读快照 {section:?} 失败：{msg}"));
                }
                sample = Some(value);
            }
            Err(ReadStepError::Timeout) => timed_out = true,
            Err(ReadStepError::Cancelled) => cancelled = true,
            Err(ReadStepError::Failed(msg)) => errors.push(format!("读快照失败：{msg}")),
        }
    }

    let state_name = pos.as_ref().and_then(|p| p.state.as_deref()).or_else(|| {
        sample
            .as_ref()
            .and_then(|s| s.scene.as_ref())
            .and_then(|sc| sc.state.as_deref())
    });
    let mut text_input: Option<TextInput> = None;
    if !timed_out && !cancelled && matches!(state_name, Some("Event" | "ChangeName")) {
        match run_read_with_budget(deadline, cancel, |step_cancel| async move {
            create_game_client(io, &step_cancel).textinput().await
        })
        .await
        {
            Ok(value) => text_input = Some(value),
            Err(ReadStepError::Timeout) => timed_out = true,
            Err(ReadStepError::Cancelled) => cancelled = true,
            Err(ReadStepError::Failed(msg)) if is_unsupported_bridge_query(&msg) => {}
            Err(ReadStepError::Failed(msg)) => errors.push(format!("读输入框失败：{msg}")),
        }
    }

    let screen = classify_failure_screen(pos.as_ref(), sample.as_ref(), text_input.as_ref());

    let mut battle_menu: Option<BattleMenu> = None;
    if !timed_out && !cancelled && screen.as_deref() == Some("battle") {
        match run_read_with_budget(deadline, cancel, |step_cancel| async move {
            create_game_client(io, &step_cancel).battlemenu().await
        })
        .await
        {
            Ok(value) => battle_menu = Some(value),
            Err(ReadStepError::Timeout) => timed_out = true,
            Err(ReadStepError::Cancelled) => cancelled = true,
            Err(ReadStepError::Failed(msg)) => errors.push(format!("读战斗菜单失败：{msg}")),
        }
    }

    let mut items: Option<Vec<FailureItem>> = None;
    if !timed_out && !cancelled {
        match run_read_with_budget(deadline, cancel, |step_cancel| async move {
            create_game_client(io, &step_cancel).items().await
        })
        .await
        {
            Ok(value) => items = Some(build_failure_items(&value)),
            Err(ReadStepError::Timeout) => timed_out = true,
            Err(ReadStepError::Cancelled) => cancelled = true,
            Err(ReadStepError::Failed(msg)) => errors.push(format!("读背包失败：{msg}")),
        }
    }

    if timed_out {
        errors.push("读取游戏状态超时".to_owned());
    } else if cancelled {
        errors.push("读取游戏状态已取消".to_owned());
    }

    let battle = if screen.as_deref() == Some("battle") {
        build_failure_battle(sample.as_ref(), battle_menu.as_ref())
    } else {
        None
    };

    FailureGameState {
        screen,
        map: build_failure_map(pos.as_ref(), sample.as_ref()),
        dialog: build_failure_dialog(sample.as_ref()),
        battle,
        party: sample.as_ref().and_then(build_failure_party),
        gil: sample
            .as_ref()
            .and_then(|s| s.user.as_ref())
            .and_then(|u| u.gil),
        items,
        recent_inputs: Some(recent_inputs),
        error: (!errors.is_empty()).then(|| errors.join("；")),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use async_trait::async_trait;
    use ffpr_io::{Fields, GameIO, GameIoError, Reply};
    use serde_json::{Value, json};
    use tokio_util::sync::CancellationToken;

    use crate::log::RecentInputRecord;

    use super::{FailureStateCapture, capture_failure_state};

    struct StubFailureIo {
        pos_reply: Mutex<Result<Value, String>>,
        sample_reply: Mutex<Result<Value, String>>,
        battlemenu_reply: Mutex<Result<Value, String>>,
        items_reply: Mutex<Result<Value, String>>,
        items_delay: Duration,
        send_ops: Mutex<Vec<String>>,
        query_count: AtomicUsize,
    }

    impl StubFailureIo {
        fn ok_field() -> Self {
            Self {
                pos_reply: Mutex::new(Ok(json!({
                    "ok": true,
                    "pos": {
                        "map": 101,
                        "cell": [12, 8],
                        "dir": "Right",
                        "state": "Player",
                        "moving": false,
                        "dialog": false,
                        "battle": false
                    }
                }))),
                sample_reply: Mutex::new(Ok(json!({
                    "ok": true,
                    "sample": {
                        "scene": { "name": "Main", "state": "Player" },
                        "user": { "mapId": 101, "gil": 345 },
                        "field": { "cell": [12, 8] },
                        "party": [
                            {
                                "id": 1,
                                "name": "巴兹",
                                "lv": 4,
                                "hp": 80,
                                "maxHp": 95,
                                "mp": 12,
                                "maxMp": 20,
                                "status": ["毒"]
                            }
                        ],
                        "dialog": { "open": false, "playing": false, "lines": [] },
                        "choice": { "select": { "open": false }, "multiple": { "open": false } },
                        "battle": { "active": false }
                    }
                }))),
                battlemenu_reply: Mutex::new(Ok(json!({
                    "ok": true,
                    "battlemenu": { "battle": false }
                }))),
                items_reply: Mutex::new(Ok(json!({
                    "ok": true,
                    "items": {
                        "normal": [{ "name": "恢复剂", "count": 5 }],
                        "important": [{ "name": "船票", "count": 1 }]
                    }
                }))),
                items_delay: Duration::ZERO,
                send_ops: Mutex::new(Vec::new()),
                query_count: AtomicUsize::new(0),
            }
        }
    }

    #[async_trait]
    impl GameIO for StubFailureIo {
        async fn send(
            &self,
            op: &str,
            _fields: Option<Fields>,
            _wait_ms: Option<u64>,
            _cancellation: &CancellationToken,
        ) -> Result<Reply, GameIoError> {
            self.send_ops.lock().expect("lock").push(op.to_owned());
            if op == "pos" {
                let res = self.pos_reply.lock().expect("lock").clone();
                return res
                    .map(|val| val.as_object().cloned().unwrap_or_default())
                    .map_err(GameIoError::new);
            }
            Err(GameIoError::new(format!("unexpected send {op}")))
        }

        async fn query(
            &self,
            query: &str,
            _fields: Option<Fields>,
            cancellation: &CancellationToken,
        ) -> Result<Reply, GameIoError> {
            self.query_count.fetch_add(1, Ordering::Relaxed);
            let res = match query {
                "sample" => self.sample_reply.lock().expect("lock").clone(),
                "battlemenu" => self.battlemenu_reply.lock().expect("lock").clone(),
                "items" => {
                    if !self.items_delay.is_zero() {
                        tokio::select! {
                            _ = cancellation.cancelled() => return Err(GameIoError::new("操作已取消")),
                            _ = tokio::time::sleep(self.items_delay) => {}
                        }
                    }
                    self.items_reply.lock().expect("lock").clone()
                }
                other => Err(format!("unknown_op:{other}")),
            };
            res.map(|val| val.as_object().cloned().unwrap_or_default())
                .map_err(GameIoError::new)
        }

        async fn run_ps(
            &self,
            _script: &str,
            _cancellation: &CancellationToken,
        ) -> Result<String, GameIoError> {
            Err(GameIoError::new("离线不可用"))
        }

        async fn sleep(
            &self,
            _ms: u64,
            _cancellation: &CancellationToken,
        ) -> Result<(), GameIoError> {
            Ok(())
        }

        fn now(&self) -> f64 {
            0.0
        }
    }

    #[tokio::test]
    async fn capture_failure_state_collects_full_readonly_battle_and_dialog_fields() {
        let io = StubFailureIo::ok_field();
        *io.pos_reply.lock().expect("lock") = Ok(json!({
            "ok": true,
            "pos": {
                "map": 205,
                "cell": [3, 4],
                "dir": "Up",
                "state": "Battle",
                "moving": false,
                "dialog": false,
                "battle": true
            }
        }));
        *io.sample_reply.lock().expect("lock") = Ok(json!({
            "ok": true,
            "sample": {
                "scene": { "name": "Main", "state": "Battle" },
                "user": { "mapId": 205, "gil": 888 },
                "field": { "cell": [3, 4] },
                "party": [
                    { "id": 1, "name": "巴兹", "lv": 5, "hp": 100, "maxHp": 120, "mp": 15, "maxMp": 20, "status": [] },
                    { "id": 2, "name": "蕾娜", "lv": 5, "hp": 60, "maxHp": 90, "mp": 30, "maxMp": 35, "status": ["沉默"] }
                ],
                "battle": {
                    "active": true,
                    "enemies": [{ "name": "哥布林", "hp": 18, "maxHp": 25 }],
                    "players": [{ "name": "巴兹", "hp": 100 }, { "name": "蕾娜", "hp": 60 }]
                }
            }
        }));
        *io.battlemenu_reply.lock().expect("lock") = Ok(json!({
            "ok": true,
            "battlemenu": {
                "battle": true,
                "actor": "蕾娜",
                "enemies": [{ "name": "哥布林", "hp": 18, "maxHp": 25 }],
                "players": [{ "name": "巴兹", "hp": 100 }, { "name": "蕾娜", "hp": 60 }]
            }
        }));
        let inputs = vec![RecentInputRecord {
            key: "Enter".to_owned(),
            at: "2026-12-16T12:00:00.000Z".to_owned(),
        }];
        let config = FailureStateCapture {
            timeout: Duration::from_secs(3),
            recent_inputs: Some(Arc::new(move || inputs.clone())),
        };
        let state = capture_failure_state(&io, &config, &CancellationToken::new()).await;

        assert_eq!(state.screen.as_deref(), Some("battle"));
        let map = state.map.expect("map");
        assert_eq!(map.id, Some(205));
        assert_eq!(map.cell, Some([3, 4]));
        assert_eq!(map.facing.as_deref(), Some("Up"));
        let battle = state.battle.expect("battle");
        assert_eq!(battle.enemies.len(), 1);
        assert_eq!(battle.enemies[0].name, "哥布林");
        assert_eq!(battle.enemies[0].hp, Some(18));
        assert_eq!(battle.actor.as_deref(), Some("蕾娜"));
        assert_eq!(battle.turn_order, vec!["蕾娜", "巴兹"]);
        let party = state.party.expect("party");
        assert_eq!(party.len(), 2);
        assert_eq!(party[1].status, vec!["沉默"]);
        assert_eq!(state.gil, Some(888));
        let items = state.items.expect("items");
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].name, "恢复剂");
        assert_eq!(items[0].count, Some(5));
        assert_eq!(items[1].important, Some(true));
        assert_eq!(state.recent_inputs.as_ref().map(Vec::len), Some(1));
        assert_eq!(state.error, None);
        // Only read-only `pos` send happened; no keys/hold/stop.
        assert_eq!(*io.send_ops.lock().expect("lock"), vec!["pos"]);
    }

    #[tokio::test]
    async fn capture_failure_state_keeps_partial_fields_on_timeout_and_errors() {
        let mut io = StubFailureIo::ok_field();
        *io.pos_reply.lock().expect("lock") = Err("桥插件短暂断开".to_owned());
        io.items_delay = Duration::from_secs(5);
        let config = FailureStateCapture {
            timeout: Duration::from_millis(80),
            recent_inputs: Some(Arc::new(|| {
                vec![RecentInputRecord {
                    key: "Down".to_owned(),
                    at: "2026-12-16T12:00:01.000Z".to_owned(),
                }]
            })),
        };
        let started = tokio::time::Instant::now();
        let state = capture_failure_state(&io, &config, &CancellationToken::new()).await;
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "capture exceeded timeout budget"
        );
        // `sample` still succeeded even though `pos` failed and `items` timed out.
        assert_eq!(state.screen.as_deref(), Some("free"));
        assert_eq!(state.gil, Some(345));
        assert_eq!(state.party.as_ref().map(Vec::len), Some(1));
        assert_eq!(state.items, None);
        assert_eq!(state.recent_inputs.as_ref().map(Vec::len), Some(1));
        let err = state.error.expect("error must be recorded");
        assert!(err.contains("桥插件短暂断开"), "{err}");
        assert!(err.contains("超时"), "{err}");
    }
}
