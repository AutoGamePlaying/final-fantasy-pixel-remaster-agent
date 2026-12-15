//! A scripted field job menu shaped like the bridge's `menu.job` reply: the main menu's Job
//! command, the member list, the job grid and the confirm popup, plus enough of the equipment
//! menu for the strongest-equipment pass that follows a job change. It implements `GameIO`.
//!
//! Corresponds to TypeScript `test/fixtures/skills/menu/fake-job-menu.ts`.

use std::sync::Mutex;

use async_trait::async_trait;
use ffpr_io::types::{Fields, GameIO, GameIoError, Reply};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::menu_io::{FakeCall, MenuIoRecorder, expand_keys, reply_object};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeJob {
    pub name: String,
    pub id: Option<i64>,
    pub enabled: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeJobMember {
    pub name: String,
    pub job_name: String,
    pub hp: Option<i64>,
    pub max_hp: Option<i64>,
    pub mp: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct FakeJobMenuOptions {
    pub members: Vec<FakeJobMember>,
    pub jobs: Vec<FakeJob>,
    pub columns: usize,
    /// Equipment each member starts with; the first member is the one the job tests change.
    pub equipment: Option<Vec<Vec<String>>>,
    /// Equipment `最强装备` (Optimize) puts on; the first slot differs so the report can show it.
    pub strongest: Option<Vec<String>>,
}

impl Default for FakeJobMenuOptions {
    fn default() -> Self {
        Self {
            members: Vec::new(),
            jobs: Vec::new(),
            columns: 4,
            equipment: None,
            strongest: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Closed,
    Top,
    Party,
    Job,
    Popup,
    EquipParty,
    EquipCommand,
}

const COMMANDS: &[(&str, &str)] = &[
    ("Item", "道具"),
    ("Magic", "魔法"),
    ("Job", "职业"),
    ("Equipment", "装备"),
];

struct JobMenuState {
    members: Vec<FakeJobMember>,
    equipment: Vec<Vec<String>>,
    stage: Stage,
    top_cursor: usize,
    party_cursor: usize,
    grid_row: usize,
    grid_col: usize,
    popup_cursor: usize,
    equip_command_cursor: usize,
}

pub struct FakeJobMenu {
    recorder: MenuIoRecorder,
    jobs: Vec<FakeJob>,
    columns: usize,
    strongest: Vec<String>,
    state: Mutex<JobMenuState>,
}

impl FakeJobMenu {
    pub fn new(options: FakeJobMenuOptions) -> Self {
        let equipment = options.equipment.unwrap_or_else(|| {
            options
                .members
                .iter()
                .map(|_| vec!["测试帽".to_owned(), "测试衣".to_owned()])
                .collect()
        });
        let strongest = options
            .strongest
            .unwrap_or_else(|| vec!["测试头盔".to_owned(), "测试铠甲".to_owned()]);
        Self {
            recorder: MenuIoRecorder::new(),
            jobs: options.jobs,
            columns: options.columns,
            strongest,
            state: Mutex::new(JobMenuState {
                members: options.members,
                equipment,
                stage: Stage::Closed,
                top_cursor: 0,
                party_cursor: 0,
                grid_row: 0,
                grid_col: 0,
                popup_cursor: 0,
                equip_command_cursor: 0,
            }),
        }
    }

    pub fn calls(&self) -> Vec<FakeCall> {
        self.recorder.calls()
    }

    pub fn keys(&self) -> Vec<Vec<String>> {
        self.recorder.keys()
    }

    pub fn all_keys(&self) -> Vec<String> {
        self.recorder.all_keys()
    }

    pub fn members(&self) -> Vec<FakeJobMember> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .members
            .clone()
    }

    pub fn equipment(&self) -> Vec<Vec<String>> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .equipment
            .clone()
    }

    fn party(&self, state: &JobMenuState) -> Vec<Value> {
        state
            .members
            .iter()
            .enumerate()
            .map(|(index, member)| {
                let job_id = self
                    .jobs
                    .iter()
                    .find(|job| job.name == member.job_name)
                    .and_then(|job| job.id)
                    .unwrap_or(index as i64);
                json!({
                    "name": member.name,
                    "job": job_id,
                    "jobName": member.job_name,
                    "hp": member.hp.unwrap_or(100),
                    "maxHp": member.max_hp.unwrap_or(100),
                    "mp": member.mp.unwrap_or(10),
                })
            })
            .collect()
    }

    fn step(&self, state: &mut JobMenuState, key: &str) {
        if key == "Tab" {
            state.stage = if state.stage == Stage::Closed {
                Stage::Top
            } else {
                Stage::Closed
            };
            return;
        }
        if key == "Backspace" {
            state.stage = match state.stage {
                Stage::Popup => Stage::Job,
                Stage::Job => Stage::Party,
                Stage::EquipCommand => Stage::EquipParty,
                Stage::EquipParty => Stage::Top,
                Stage::Party | Stage::Top | Stage::Closed => Stage::Closed,
            };
            return;
        }
        match state.stage {
            Stage::Top => self.move_top(state, key),
            Stage::Party => {
                let last = state.members.len().saturating_sub(1);
                if key == "Down" {
                    state.party_cursor = last.min(state.party_cursor + 1);
                }
                if key == "Up" {
                    state.party_cursor = state.party_cursor.saturating_sub(1);
                }
                if key == "Enter" {
                    state.grid_row = 0;
                    state.grid_col = 0;
                    state.stage = Stage::Job;
                }
            }
            Stage::Job => {
                self.move_grid(state, key);
                if key == "Enter"
                    && let Some(cell) = self
                        .jobs
                        .get(state.grid_row * self.columns + state.grid_col)
                    && cell.enabled != Some(false)
                {
                    state.popup_cursor = 0;
                    state.stage = Stage::Popup;
                }
            }
            Stage::Popup => {
                if key == "Down" {
                    state.popup_cursor = 1.min(state.popup_cursor + 1);
                }
                if key == "Up" {
                    state.popup_cursor = state.popup_cursor.saturating_sub(1);
                }
                if key == "Enter" {
                    if state.popup_cursor == 0 {
                        if let Some(cell) = self
                            .jobs
                            .get(state.grid_row * self.columns + state.grid_col)
                            && let Some(member) = state.members.get_mut(state.party_cursor)
                        {
                            member.job_name = cell.name.clone();
                            state.stage = Stage::Closed;
                        }
                    } else {
                        state.stage = Stage::Job;
                    }
                }
            }
            Stage::EquipParty => {
                let last = state.members.len().saturating_sub(1);
                if key == "Down" {
                    state.party_cursor = last.min(state.party_cursor + 1);
                }
                if key == "Up" {
                    state.party_cursor = state.party_cursor.saturating_sub(1);
                }
                if key == "Enter" {
                    state.equip_command_cursor = 0;
                    state.stage = Stage::EquipCommand;
                }
            }
            Stage::EquipCommand => {
                if key == "Down" {
                    state.equip_command_cursor = 1.min(state.equip_command_cursor + 1);
                }
                if key == "Up" {
                    state.equip_command_cursor = state.equip_command_cursor.saturating_sub(1);
                }
                if key == "Enter"
                    && state.equip_command_cursor == 1
                    && let Some(slots) = state.equipment.get_mut(state.party_cursor)
                {
                    for (slot, best) in slots.iter_mut().zip(self.strongest.iter()) {
                        *slot = best.clone();
                    }
                }
            }
            Stage::Closed => {}
        }
    }

    fn move_top(&self, state: &mut JobMenuState, key: &str) {
        let last = COMMANDS.len().saturating_sub(1);
        if key == "Down" {
            state.top_cursor = last.min(state.top_cursor + 1);
        }
        if key == "Up" {
            state.top_cursor = state.top_cursor.saturating_sub(1);
        }
        if key != "Enter" {
            return;
        }
        if state.top_cursor == 2 {
            state.stage = Stage::Party;
            state.party_cursor = 0;
        } else if state.top_cursor == 3 {
            state.stage = Stage::EquipParty;
            state.party_cursor = 0;
        }
    }

    fn move_grid(&self, state: &mut JobMenuState, key: &str) {
        if self.jobs.is_empty() || self.columns == 0 {
            return;
        }
        let last = self.jobs.len() - 1;
        let index = state.grid_row * self.columns + state.grid_col;
        let mut next = index;
        if key == "Down" {
            next = last.min(index + self.columns);
        }
        if key == "Up" {
            next = index.saturating_sub(self.columns);
        }
        if key == "Right" && index % self.columns < self.columns - 1 {
            next = last.min(index + 1);
        }
        if key == "Left" && !index.is_multiple_of(self.columns) {
            next = index.saturating_sub(1);
        }
        state.grid_row = next / self.columns;
        state.grid_col = next % self.columns;
    }

    fn equipment_window(&self, state: &JobMenuState) -> Value {
        let slots: Vec<Value> = state
            .equipment
            .get(state.party_cursor)
            .map(|items| items.iter().map(|item| json!({ "item": item })).collect())
            .unwrap_or_default();
        json!({
            "state": if state.stage == Stage::EquipCommand { "Command" } else { "Select" },
            "commandCursor": state.equip_command_cursor,
            "slots": slots,
        })
    }

    fn menu(&self, state: &JobMenuState) -> Value {
        if state.stage == Stage::Closed {
            return json!({ "open": false });
        }
        let commands: Vec<Value> = COMMANDS
            .iter()
            .map(|(id, name)| json!({ "id": id, "name": name }))
            .collect();
        let state_name = if state.stage == Stage::EquipParty || state.stage == Stage::EquipCommand {
            "Equipment"
        } else {
            "Job"
        };
        let mut obj = serde_json::Map::new();
        obj.insert("open".to_owned(), json!(true));
        obj.insert("state".to_owned(), json!(state_name));
        obj.insert("commands".to_owned(), Value::Array(commands));
        obj.insert("cursor".to_owned(), json!(state.top_cursor));
        match state.stage {
            Stage::Closed | Stage::Top => {}
            Stage::Party => {
                obj.insert("partyCursor".to_owned(), json!(state.party_cursor));
            }
            Stage::Job | Stage::Popup => {
                obj.insert("partyCursor".to_owned(), json!(state.party_cursor));
                obj.insert("job".to_owned(), self.job(state));
            }
            Stage::EquipParty | Stage::EquipCommand => {
                obj.insert("partyCursor".to_owned(), json!(state.party_cursor));
                obj.insert("equipment".to_owned(), self.equipment_window(state));
            }
        }
        Value::Object(obj)
    }

    fn job(&self, state: &JobMenuState) -> Value {
        let member = state.members.get(state.party_cursor);
        let jobs: Vec<Value> = self
            .jobs
            .iter()
            .enumerate()
            .map(|(index, job)| {
                json!({
                    "index": index,
                    "row": index / self.columns,
                    "col": index % self.columns,
                    "id": job.id,
                    "name": job.name,
                    "enabled": job.enabled != Some(false),
                    "active": true,
                })
            })
            .collect();
        let popup = if state.stage == Stage::Popup {
            let job_name = self
                .jobs
                .get(state.grid_row * self.columns + state.grid_col)
                .map(|job| job.name.as_str());
            json!({
                "open": true,
                "job": job_name,
                "cursor": state.popup_cursor,
                "commands": [
                    { "name": "是", "enabled": true },
                    { "name": "否", "enabled": true },
                ],
            })
        } else {
            json!({ "open": false })
        };
        json!({
            "state": if state.stage == Stage::Popup { "ConfirmPopup" } else { "SelectJob" },
            "character": member.map(|entry| entry.name.as_str()),
            "targetCursor": state.party_cursor,
            "gridCursor": { "row": state.grid_row, "col": state.grid_col },
            "maxColumnCount": self.columns,
            "maxRowCount": self.jobs.len().div_ceil(self.columns),
            "jobs": jobs,
            "popup": popup,
        })
    }
}

#[async_trait]
impl GameIO for FakeJobMenu {
    async fn send(
        &self,
        op: &str,
        fields: Option<Fields>,
        _wait_ms: Option<u64>,
        _cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        let fields = fields.unwrap_or_default();
        self.recorder.record_send(op, &fields);
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        match op {
            "leave" => {
                state.stage = Stage::Closed;
                Ok(reply_object(
                    json!({ "ok": true, "presses": 1, "pos": { "state": "Player" } }),
                ))
            }
            "pos" => Ok(reply_object(json!({
                "pos": { "state": if state.stage == Stage::Closed { "Player" } else { "Menu" } }
            }))),
            "keys" => {
                for key in expand_keys(&fields) {
                    self.step(&mut state, &key);
                }
                Ok(reply_object(json!({ "ok": true })))
            }
            _ => Err(GameIoError::new(format!("假职业菜单没有 op「{op}」"))),
        }
    }

    async fn query(
        &self,
        query: &str,
        fields: Option<Fields>,
        _cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        let fields = fields.unwrap_or_default();
        self.recorder.record_query(query, &fields);
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        match query {
            "menu" => Ok(reply_object(json!({ "menu": self.menu(&state) }))),
            "sample" => Ok(reply_object(
                json!({ "sample": { "party": self.party(&state) } }),
            )),
            "textinput" => Ok(reply_object(
                json!({ "textinput": { "open": false, "fields": [] } }),
            )),
            _ => Err(GameIoError::new(format!("假职业菜单没有 query「{query}」"))),
        }
    }

    async fn run_ps(
        &self,
        _script: &str,
        _cancellation: &CancellationToken,
    ) -> Result<String, GameIoError> {
        Err(GameIoError::new("离线不可用"))
    }

    async fn sleep(&self, ms: u64, _cancellation: &CancellationToken) -> Result<(), GameIoError> {
        self.recorder.sleep(ms);
        Ok(())
    }

    fn now(&self) -> f64 {
        self.recorder.now()
    }
}
