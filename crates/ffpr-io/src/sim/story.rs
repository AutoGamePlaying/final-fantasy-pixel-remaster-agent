//! Story dispatch of the offline fake game (`docs/migration-plan.md` §2 principles 1–2, §6 M4;
//! `docs/rust-plan.md` §2 R2).
//!
//! Corresponds to TypeScript `src/io/sim/story.ts`. It is the seam between field walking, confirm
//! interactions and the battle module: step and map-enter triggers are looked up by the
//! data-layer trigger mode, one event script is replayed answer by answer, a scripted battle is
//! handed to battle.rs, and after a win the paused script continues from its stored instruction
//! index.
//!
//! A script is a pausable [`EventScriptExecution`]: dialog pages, choices, battles and naming
//! boxes stop it; `story`/Enter, the chosen option, the battle result or the name confirmation
//! resume it. Puppet moves, flags, items and party changes between those stops run in script
//! order. A one-off event is marked only after the script (including every continuation)
//! finishes, so an unsupported instruction can be retried instead of losing the event.
//!
//! Every trigger goes through `triggerModeOf` (task 40). Objects whose mode is unknown never
//! fire; their reason is recorded in the state's debug notes instead of being guessed.

use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use ffpr_data::{
    CellTuple, EventEffect, EventNode, FlagGraph, Npc, TriggerMode, trigger_basis_of,
    trigger_mode_of,
};
use tokio_util::sync::CancellationToken;

use super::battle::{SimBattle, seeded_random};
use super::effects::{
    ApplyEventEffectsOptions, ApplyEventEffectsResult, EventLayers, EventScriptExecution,
    EventScriptStatus,
};
use super::events::{
    ConfirmEventTrigger, SimEventTrigger, TriggeredEvent, cell_in_front, find_triggered_events,
    finish_triggered_event,
};
use super::interactions::{InteractionKind, InteractionOptions, interact_at};
use super::jumps::is_touch_jump_script;
use super::puppets::PuppetRuntime;
use super::repository::GameRepository;
use super::state::GameState;
use super::types::GameScene;

const MAX_MAP_ENTER_DEPTH: usize = 8;

/// Opens the shared shop screen from a script's `SysCall`; errors are Chinese messages.
pub type StoryOpenShop = Arc<dyn Fn(i64) -> Result<(), String> + Send + Sync>;

/// Options accepted by [`SimStory::new`], mirroring `SimStoryOptions` in `story.ts`.
pub struct SimStoryOptions {
    pub graph: FlagGraph,
    pub layers: Option<EventLayers>,
    pub signal: Option<CancellationToken>,
    /// Seed shared by script random variables; separate from the battle generator.
    pub seed: Option<f64>,
    /// The shop screen shared with GameIO; script shops resume after it closes.
    pub open_shop: Option<StoryOpenShop>,
}

/// The choice currently shown, in the bridge's reply shape.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CurrentChoice {
    pub options: Vec<String>,
    pub cursor: i64,
    pub question: Option<Vec<String>>,
}

type AfterCallback =
    Box<dyn FnOnce(&SimStory, &ApplyEventEffectsResult) -> Result<Option<String>, String> + Send>;
type BeginAfter = Box<dyn FnOnce(&SimStory) -> Result<Option<String>, String> + Send>;

struct PausedScript {
    execution: EventScriptExecution,
    event_id: String,
    node: Option<EventNode>,
    result: ApplyEventEffectsResult,
    after: AfterCallback,
}

struct StoryMutable {
    paused: Option<PausedScript>,
    name_text_accepted: bool,
    choice_cursor: Option<i64>,
    last_message_key: Option<String>,
}

struct StoryShared {
    state: GameState,
    repository: GameRepository,
    graph: FlagGraph,
    layers: EventLayers,
    signal: Option<CancellationToken>,
    battle: SimBattle,
    puppets: PuppetRuntime,
    open_shop: Option<StoryOpenShop>,
    random: Arc<Mutex<Box<dyn FnMut() -> f64 + Send + Sync>>>,
    mutable: Mutex<StoryMutable>,
}

/// Thread-safe dispatcher of one fake game's story scripts.
///
/// Cloning shares the paused script and cursors (via `Arc`), matching TypeScript's shared
/// `SimStory` instance inside `createSimGameIO`.
#[derive(Clone)]
pub struct SimStory {
    shared: Arc<StoryShared>,
}

impl SimStory {
    pub fn new(
        state: GameState,
        repository: GameRepository,
        battle: SimBattle,
        options: SimStoryOptions,
    ) -> Result<Self, String> {
        let seed = options.seed.unwrap_or(1.0);
        let random = seeded_random(seed).map_err(|error| error.to_string())?;
        let puppets = PuppetRuntime::new(state.clone(), repository.clone());
        let layers = options.layers.unwrap_or_default();
        Ok(Self {
            shared: Arc::new(StoryShared {
                state,
                repository,
                graph: options.graph,
                layers,
                signal: options.signal,
                battle,
                puppets,
                open_shop: options.open_shop,
                random: Arc::new(Mutex::new(Box::new(random))),
                mutable: Mutex::new(StoryMutable {
                    paused: None,
                    name_text_accepted: false,
                    choice_cursor: None,
                    last_message_key: None,
                }),
            }),
        })
    }

    fn lock_mutable(&self) -> MutexGuard<'_, StoryMutable> {
        self.shared
            .mutable
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    #[cfg(test)]
    pub(crate) fn release_probe(&self) -> impl Fn() -> bool + Send + Sync + use<> {
        let shared = Arc::downgrade(&self.shared);
        move || shared.upgrade().is_none()
    }

    fn set_last_message_key(&self, key: Option<String>) {
        self.lock_mutable().last_message_key = key;
    }

    fn random_int_callback(&self) -> super::effects::RandomIntCallback {
        let random = Arc::clone(&self.shared.random);
        Arc::new(move |minimum, maximum| {
            let mut generator = random.lock().unwrap_or_else(PoisonError::into_inner);
            let value = (generator)();
            let range = maximum as f64 - minimum as f64 + 1.0;
            (minimum as f64 + (value * range).floor()) as i64
        })
    }

    /// Check the cell just stepped on; returns the walk stop reason or `None`.
    pub fn step(&self) -> Result<Option<String>, String> {
        let snapshot = self.shared.state.snapshot();
        if snapshot.scene != GameScene::Free {
            return Ok(None);
        }
        let events = find_triggered_events(
            &self.shared.state,
            &self.shared.repository,
            &self.shared.graph,
            &SimEventTrigger::Step {
                map_id: snapshot.position.map_id,
                cell: snapshot.position.cell,
                ignore_transport: None,
            },
        )
        .map_err(|error| error.to_string())?;
        let count = events.len();
        let reason = self.begin_events(events, 0, None)?;
        Ok(self.triggered_reason(reason, count))
    }

    /// An event exit: try its script even when the object's transport tag does not match.
    pub fn event_exit(&self, map_id: i64, cell: CellTuple) -> Result<Option<String>, String> {
        let events = find_triggered_events(
            &self.shared.state,
            &self.shared.repository,
            &self.shared.graph,
            &SimEventTrigger::Step {
                map_id,
                cell,
                ignore_transport: Some(true),
            },
        )
        .map_err(|error| error.to_string())?;
        let count = events.len();
        let reason = self.begin_events(events, 0, None)?;
        Ok(self.triggered_reason(reason, count))
    }

    /// A finished event still stops the walk; a script that ends leaves the scene free.
    fn triggered_reason(&self, reason: Option<String>, event_count: usize) -> Option<String> {
        if reason.is_some() {
            return reason;
        }
        if event_count > 0 {
            Some(stop_reason(&self.shared.state).to_owned())
        } else {
            None
        }
    }

    /// Check auto objects and the arrival cell after a map change.
    pub fn map_enter(&self) -> Result<Option<String>, String> {
        self.enter_map(0)
    }

    /// The choice currently shown, in the bridge's reply shape.
    pub fn current_choice(&self) -> Option<CurrentChoice> {
        if self.shared.state.snapshot().scene != GameScene::Choice {
            return None;
        }
        let (mode, default_choice) = {
            let mutable = self.lock_mutable();
            let choice = mutable.paused.as_ref()?.result.choice.as_ref()?;
            (choice.mode, choice.default_choice)
        };
        let labels: [Option<String>; 2] = ["MSG_SYSTEM_099", "MSG_SYSTEM_100"]
            .map(|key| self.shared.repository.message_text(key).map(str::to_owned));
        let count = mode.max(1);
        let options: Vec<String> = (0..count)
            .map(|index| {
                labels
                    .get(index as usize)
                    .and_then(|label| label.clone())
                    .unwrap_or_else(|| index.to_string())
            })
            .collect();
        let fallback = if default_choice >= 0 && default_choice < options.len() as i64 {
            default_choice
        } else {
            0
        };
        let cursor = self.lock_mutable().choice_cursor.unwrap_or(fallback);
        let question = {
            let key = self.lock_mutable().last_message_key.clone();
            key.and_then(|key| {
                self.shared
                    .repository
                    .message_text(&key)
                    .map(split_question)
            })
        };
        Some(CurrentChoice {
            options,
            cursor,
            question,
        })
    }

    /// The plan's choose skill sends Down/Up before Enter; move the cursor, not the party.
    pub fn choice_key(&self, key: &str) -> Result<(), String> {
        let mut mutable = self.lock_mutable();
        let Some(choice) = mutable
            .paused
            .as_ref()
            .and_then(|paused| paused.result.choice.as_ref())
        else {
            return Ok(());
        };
        let mode = choice.mode;
        let default_choice = choice.default_choice;
        let current = mutable.choice_cursor.unwrap_or(default_choice);
        let next = if key == "Down" || key == "Right" {
            current + 1
        } else {
            current - 1
        };
        mutable.choice_cursor = Some(next.clamp(0, (mode - 1).max(0)));
        Ok(())
    }

    /// Confirm while free, while a dialog/choice/name waits.
    pub fn confirm(&self) -> Result<bool, String> {
        let scene = self.shared.state.snapshot().scene;
        if scene == GameScene::NameInput {
            // The story skill sends TextEnter (accept the default text) and then Enter (confirm
            // the box). The first press only accepts; the second resumes the paused script.
            let accepted = {
                let mut mutable = self.lock_mutable();
                if !mutable.name_text_accepted {
                    mutable.name_text_accepted = true;
                    true
                } else {
                    false
                }
            };
            if accepted {
                return Ok(true);
            }
            self.resume_name()?;
            return Ok(true);
        }
        if scene == GameScene::Choice {
            let preferred = self.lock_mutable().choice_cursor;
            self.resume_choice(preferred)?;
            return Ok(true);
        }
        if scene == GameScene::Dialog {
            self.page_story()?;
            return Ok(true);
        }
        if scene != GameScene::Free {
            return Ok(false);
        }
        let snapshot = self.shared.state.snapshot();
        let target = cell_in_front(snapshot.position.cell, snapshot.position.facing);
        let ignore_repository = self.shared.repository.clone();
        let ignore_map_id = snapshot.position.map_id;
        let ignore_facing = snapshot.position.facing;
        let story = self.clone();
        let open_shop = self.shared.open_shop.clone();
        let options = InteractionOptions {
            layers: Some(self.shared.layers.clone()),
            apply: Some(Arc::new(move |event: &TriggeredEvent| {
                story.apply_triggered(event)
            })),
            ignore: Some(Arc::new(move |node: &EventNode| {
                is_touch_jump_script(
                    &ignore_repository,
                    ignore_map_id,
                    target,
                    ignore_facing,
                    &node.script_name,
                )
            })),
            open_shop: open_shop.map(|open_shop| {
                let callback: super::interactions::InteractionOpenShopCallback =
                    Arc::new(move |shop_id| open_shop(shop_id));
                callback
            }),
            signal: self.shared.signal.clone(),
        };
        let trigger = ConfirmEventTrigger {
            map_id: snapshot.position.map_id,
            cell: snapshot.position.cell,
            facing: snapshot.position.facing,
        };
        let result = interact_at(
            &self.shared.state,
            &self.shared.repository,
            &self.shared.graph,
            &trigger,
            options,
        )
        .map_err(|error| error.to_string())?;
        let applied = result.applied.len();
        let handled = result.kind != InteractionKind::None || !result.events.is_empty();
        self.continue_interaction(result.events, applied)?;
        Ok(handled)
    }

    /// Close one dialog page and run the paused script up to its next stop.
    pub fn page_story(&self) -> Result<String, String> {
        self.page_dialog()?;
        Ok(story_stop_reason(&self.shared.state).to_owned())
    }

    /// Replay the after-battle part of the event whose Encount/EncountBoss just ended.
    pub fn after_battle(&self, event_id: &str) -> Result<(), String> {
        let paused = {
            let mutable = self.lock_mutable();
            mutable
                .paused
                .as_ref()
                .filter(|paused| paused.result.status == EventScriptStatus::Battle)
                .map(|paused| paused.event_id.clone())
        };
        if let Some(paused_event) = paused {
            if paused_event != event_id {
                return Err(format!(
                    "假游戏战后接续对不上：停在事件 {paused_event}，战斗却属于 {event_id}"
                ));
            }
            self.resume_paused(None)?;
            return Ok(());
        }
        let snapshot = self.shared.state.snapshot();
        let events = find_triggered_events(
            &self.shared.state,
            &self.shared.repository,
            &self.shared.graph,
            &SimEventTrigger::BattleEnd {
                map_id: snapshot.position.map_id,
                event_id: event_id.to_owned(),
            },
        )
        .map_err(|error| error.to_string())?;
        self.begin_events(events, 0, None)?;
        Ok(())
    }

    /// A script paused at SysCall continues only after the player leaves the shop.
    pub fn after_shop(&self) -> Result<(), String> {
        let paused_at_shop = {
            let mutable = self.lock_mutable();
            mutable
                .paused
                .as_ref()
                .is_some_and(|paused| paused.result.status == EventScriptStatus::Shop)
        };
        if paused_at_shop {
            self.resume_paused(None)?;
        }
        Ok(())
    }

    /// Called by the fake clock; a timer runs the script the game bound to it.
    pub fn on_clock_expired(&self, scripts: &[String]) -> Result<(), String> {
        for script in scripts {
            self.run_timer_script(script)?;
        }
        Ok(())
    }

    /// A SetTimer names a script file that is not bound to a map object, so the flag graph may
    /// not contain it. The repository summarizes that file; a missing or ambiguous script stops
    /// the run.
    fn run_timer_script(&self, script: &str) -> Result<(), String> {
        let timer = self
            .shared
            .repository
            .timer_effects(script)
            .map_err(|error| error.to_string())?;
        if let Some(reason) = timer.reason {
            return Err(format!("假游戏计时器 {script} 到期，但{reason}"));
        }
        if timer.effects.is_empty() {
            return Ok(());
        }
        self.start_script(
            timer.effects,
            format!("timer:{script}"),
            None,
            after_event(1),
        )?;
        Ok(())
    }

    fn enter_map(&self, depth: usize) -> Result<Option<String>, String> {
        if depth > MAX_MAP_ENTER_DEPTH {
            return Err(format!(
                "假游戏换图后的自动事件连续超过 {MAX_MAP_ENTER_DEPTH} 层"
            ));
        }
        let snapshot = self.shared.state.snapshot();
        let Some(map) = self.shared.repository.map(snapshot.position.map_id) else {
            return Ok(None);
        };
        let map_id = map.id;
        let origin_cell = snapshot.position.cell;
        let then: BeginAfter =
            Box::new(move |story| story.enter_map_tail(depth, map_id, origin_cell));
        self.run_map_main(map_id, depth, then)
    }

    /// Run the map's main script under the current flags before auto objects and arrival events.
    fn run_map_main(
        &self,
        map_id: i64,
        depth: usize,
        then: BeginAfter,
    ) -> Result<Option<String>, String> {
        let prepared = self
            .shared
            .graph
            .bindings
            .iter()
            .find(|candidate| candidate.map.id == map_id)
            .and_then(|binding| {
                let script = binding.main_script.as_ref()?;
                if binding.main_effects.is_empty() {
                    return None;
                }
                let effects: Vec<EventEffect> = binding
                    .main_effects
                    .iter()
                    .map(|effect| EventEffect {
                        script_name: script.name.clone(),
                        script_location: script.file.location.clone(),
                        instruction_index: effect.instruction_index,
                        path: effect.path.clone(),
                        after_battle: false,
                        effect: effect.clone(),
                    })
                    .collect();
                Some(effects)
            });
        let Some(effects) = prepared else {
            return then(self);
        };
        self.start_script(
            effects,
            format!("map-main:{map_id}"),
            None,
            Box::new(move |story, result| {
                if result.map_changed {
                    return Ok(Some(
                        story
                            .enter_map(depth + 1)?
                            .unwrap_or_else(|| "map_changed".to_owned()),
                    ));
                }
                then(story)
            }),
        )
    }

    /// Auto objects and arrival events at the cell the party entered on. The cell is the one
    /// from before the map main script, matching the real game's arrival trigger; a main script
    /// that walks the party must not re-fire the step event it crossed.
    fn enter_map_tail(
        &self,
        depth: usize,
        map_id: i64,
        cell: CellTuple,
    ) -> Result<Option<String>, String> {
        let Some(map) = self.shared.repository.map(map_id) else {
            return Ok(None);
        };
        let note_map_id = map.id;
        let mut auto_layers: Vec<String> = Vec::new();
        let mut seen = HashSet::new();
        for object in &map.events {
            let Some(object_cell) = object.cell else {
                continue;
            };
            if object_cell[0] != cell[0] || object_cell[1] != cell[1] {
                continue;
            }
            if trigger_mode_of(object) != TriggerMode::Auto {
                continue;
            }
            if let Some(layer) = &object.layer
                && seen.insert(layer.clone())
            {
                auto_layers.push(layer.clone());
            }
            self.shared.state.note(format!(
                "地图 {note_map_id} 换图后自动对象「{}」：{}",
                object.name,
                trigger_basis_of(object)
            ));
        }
        for layer in &auto_layers {
            self.shared.layers.show(layer);
        }
        let events = find_triggered_events(
            &self.shared.state,
            &self.shared.repository,
            &self.shared.graph,
            &SimEventTrigger::MapEnter { map_id, cell },
        )
        .map_err(|error| error.to_string())?;
        let auto = !auto_layers.is_empty();
        let after: Option<BeginAfter> = if auto {
            Some(Box::new(|_story| Ok(Some("event".to_owned()))))
        } else {
            None
        };
        self.begin_events(events, depth, after)
    }

    /// Run a queue of triggered events. A paused script keeps the queue in its continuation, so
    /// after the player answers the next event starts from exactly where the queue stopped.
    fn begin_events(
        &self,
        events: Vec<TriggeredEvent>,
        depth: usize,
        after: Option<BeginAfter>,
    ) -> Result<Option<String>, String> {
        if depth > MAX_MAP_ENTER_DEPTH {
            return Err(format!(
                "假游戏木偶移动后的触发链超过 {MAX_MAP_ENTER_DEPTH} 层"
            ));
        }
        let queue = Arc::new(Mutex::new(VecDeque::from(events)));
        let next = queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front();
        match next {
            None => match after {
                Some(after) => after(self),
                None => Ok(None),
            },
            Some(event) => {
                let after_event = queue_after(Arc::clone(&queue), depth, after);
                self.start_event(event, after_event)
            }
        }
    }

    fn start_event(
        &self,
        event: TriggeredEvent,
        after: AfterCallback,
    ) -> Result<Option<String>, String> {
        let TriggeredEvent { node, effects } = event;
        self.start_script(effects, node.id.clone(), Some(node), after)
    }

    fn start_script(
        &self,
        effects: Vec<EventEffect>,
        event_id: String,
        node: Option<EventNode>,
        after: AfterCallback,
    ) -> Result<Option<String>, String> {
        self.set_last_message_key(None);
        let mut execution = self.make_execution(&effects, &event_id, node.as_ref())?;
        let result = execution.run().map_err(|error| error.to_string())?;
        self.handle_run(execution, event_id, node, after, result)
    }

    fn make_execution(
        &self,
        effects: &[EventEffect],
        event_id: &str,
        node: Option<&EventNode>,
    ) -> Result<EventScriptExecution, String> {
        let facing = self.shared.state.snapshot().position.facing;
        let mut options = ApplyEventEffectsOptions::new(self.shared.repository.clone());
        options.layers = Some(self.shared.layers.clone());
        options.puppets = Some(self.shared.puppets.clone());
        options.event_id = Some(event_id.to_owned());
        options.facing = Some(facing);
        options.signal = self.shared.signal.clone();
        options.random_int = Some(self.random_int_callback());
        if let (Some(node), Some(open_shop)) = (node, self.shared.open_shop.as_ref()) {
            let repository = self.shared.repository.clone();
            let open_shop = Arc::clone(open_shop);
            let node = node.clone();
            options.open_shop = Some(Arc::new(move || {
                open_event_shop(&repository, open_shop.as_ref(), &node)
            }));
        }
        EventScriptExecution::new(self.shared.state.clone(), effects, options)
            .map_err(|error| error.to_string())
    }

    /// One interaction event: interactions.rs calls this for each node on the target cell.
    fn apply_triggered(&self, event: &TriggeredEvent) -> Result<ApplyEventEffectsResult, String> {
        self.set_last_message_key(None);
        let event_id = event.node.id.clone();
        let node = Some(event.node.clone());
        let mut execution = self.make_execution(&event.effects, &event_id, node.as_ref())?;
        let result = execution.run().map_err(|error| error.to_string())?;
        self.handle_run(execution, event_id, node, after_event(1), result.clone())?;
        Ok(result)
    }

    fn handle_run(
        &self,
        execution: EventScriptExecution,
        event_id: String,
        node: Option<EventNode>,
        after: AfterCallback,
        result: ApplyEventEffectsResult,
    ) -> Result<Option<String>, String> {
        if result.status == EventScriptStatus::Dialog {
            let last_line = self
                .shared
                .state
                .snapshot()
                .dialog
                .and_then(|dialog| dialog.lines.last().cloned());
            if let Some(line) = last_line {
                self.set_last_message_key(Some(line));
            }
        }
        if result.status != EventScriptStatus::Done {
            if result.status == EventScriptStatus::Battle
                && let Some(battle) = &result.battle
            {
                self.shared
                    .battle
                    .start_story_battle(battle.group_id, battle.boss, &event_id)
                    .map_err(|error| error.to_string())?;
            }
            let stop = stop_reason_for(result.status).to_owned();
            self.lock_mutable().paused = Some(PausedScript {
                execution,
                event_id,
                node,
                result,
                after,
            });
            return Ok(Some(stop));
        }
        self.lock_mutable().paused = None;
        self.set_last_message_key(None);
        if let Some(node) = &node {
            finish_triggered_event(&self.shared.state, node, Some(&self.shared.repository));
        }
        after(self, &result)
    }

    fn resume_paused(&self, selection: Option<i64>) -> Result<Option<String>, String> {
        let paused = self.lock_mutable().paused.take();
        let Some(PausedScript {
            mut execution,
            event_id,
            node,
            after,
            result: _,
        }) = paused
        else {
            return Err("假游戏没有暂停的事件脚本可以继续".to_owned());
        };
        let result = execution
            .resume(selection)
            .map_err(|error| error.to_string())?;
        self.handle_run(execution, event_id, node, after, result)
    }

    fn resume_choice(&self, preferred: Option<i64>) -> Result<(), String> {
        let choice = {
            let mutable = self.lock_mutable();
            let Some(choice) = mutable
                .paused
                .as_ref()
                .and_then(|paused| paused.result.choice.as_ref())
            else {
                return Err("假游戏在选项场面里没有暂存的选项".to_owned());
            };
            (choice.mode, choice.default_choice)
        };
        let (mode, default_choice) = choice;
        let candidate = preferred.unwrap_or(default_choice);
        let selection = if candidate >= 0 && candidate < mode {
            candidate
        } else {
            0
        };
        {
            let mut mutable = self.lock_mutable();
            mutable.choice_cursor = None;
            mutable.last_message_key = None;
        }
        self.resume_paused(Some(selection))?;
        Ok(())
    }

    /// Close the naming box with its default text and replay the rest of the paused script.
    fn resume_name(&self) -> Result<(), String> {
        self.lock_mutable().name_text_accepted = false;
        self.resume_paused(None)?;
        Ok(())
    }

    fn page_dialog(&self) -> Result<(), String> {
        if !self.shared.state.has_dialog() {
            return Ok(());
        }
        self.shared.state.close_dialog_page();
        if self.shared.state.snapshot().dialog.is_some() {
            return Ok(());
        }
        let paused_at_dialog = {
            let mutable = self.lock_mutable();
            mutable
                .paused
                .as_ref()
                .is_some_and(|paused| paused.result.status == EventScriptStatus::Dialog)
        };
        if paused_at_dialog {
            self.resume_paused(None)?;
        }
        Ok(())
    }

    /// A confirm interaction stops at its first paused event. Append the remaining event nodes to
    /// that pause's continuation, because interactAt cannot resume them itself.
    fn continue_interaction(
        &self,
        events: Vec<TriggeredEvent>,
        applied: usize,
    ) -> Result<(), String> {
        let rest: Vec<TriggeredEvent> = events.into_iter().skip(applied).collect();
        if rest.is_empty() {
            return Ok(());
        }
        let paused = self.lock_mutable().paused.take();
        let Some(mut paused) = paused else {
            return Ok(());
        };
        let previous = paused.after;
        paused.after = Box::new(move |story, result| {
            if let Some(reason) = previous(story, result)? {
                return Ok(Some(reason));
            }
            story.begin_events(rest, 1, None)
        });
        self.lock_mutable().paused = Some(paused);
        Ok(())
    }
}

fn queue_after(
    queue: Arc<Mutex<VecDeque<TriggeredEvent>>>,
    depth: usize,
    after: Option<BeginAfter>,
) -> AfterCallback {
    Box::new(move |story, result| {
        if result.map_changed {
            return Ok(Some(
                story
                    .enter_map(depth + 1)?
                    .unwrap_or_else(|| "map_changed".to_owned()),
            ));
        }
        let next = queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front();
        match next {
            Some(event) => {
                let next_after = queue_after(Arc::clone(&queue), depth, after);
                story.start_event(event, next_after)
            }
            None => match after {
                Some(after) => after(story),
                None => Ok(None),
            },
        }
    })
}

fn after_event(depth: usize) -> AfterCallback {
    Box::new(move |story, result| {
        if result.map_changed {
            return Ok(Some(
                story
                    .enter_map(depth + 1)?
                    .unwrap_or_else(|| "map_changed".to_owned()),
            ));
        }
        Ok(None)
    })
}

fn open_event_shop(
    repository: &GameRepository,
    open_shop: &(dyn Fn(i64) -> Result<(), String> + Send + Sync),
    node: &EventNode,
) -> Result<(), String> {
    let map = repository.map(node.map_id);
    let clerks: Vec<&Npc> = map
        .map(|map| {
            map.npcs
                .iter()
                .filter(|npc| {
                    npc.shop_id.is_some()
                        && npc.entity_id == node.entity_id
                        && node.cell.is_some_and(|cell| npc.cell == cell)
                })
                .collect()
        })
        .unwrap_or_default();
    let shop_id = if clerks.len() == 1 {
        clerks[0].shop_id
    } else {
        None
    };
    let Some(shop_id) = shop_id else {
        return Err(format!(
            "假游戏事件 {} 的 SysCall 商店找不到唯一店员和 shopId",
            node.id
        ));
    };
    open_shop(shop_id)
}

fn split_question(text: &str) -> Vec<String> {
    let normalized = text.replace("\\n", "\n").replace("\r\n", "\n");
    normalized.split('\n').map(str::to_owned).collect()
}

fn stop_reason_for(status: EventScriptStatus) -> &'static str {
    match status {
        EventScriptStatus::Battle => "battle",
        EventScriptStatus::Shop => "shop",
        EventScriptStatus::Dialog | EventScriptStatus::Choice => "dialog",
        EventScriptStatus::Done | EventScriptStatus::Name => "event",
    }
}

fn stop_reason(state: &GameState) -> &'static str {
    match state.snapshot().scene {
        GameScene::Battle => "battle",
        GameScene::Shop => "shop",
        GameScene::Choice | GameScene::Dialog => "dialog",
        _ => "event",
    }
}

/// The `story` composite reports the screen the page stopped on, including `free`.
fn story_stop_reason(state: &GameState) -> &'static str {
    match state.snapshot().scene {
        GameScene::Free => "free",
        GameScene::Battle => "battle",
        GameScene::Choice => "choice",
        GameScene::NameInput => "textinput",
        GameScene::Dialog => "dialog",
        other => other.as_str(),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::bool_assert_comparison)]
    use serde_json::{Value, json};
    use tokio_util::sync::CancellationToken;

    use ffpr_data::{
        EffectOccurrence, EventEffect, FlagGraph, ScriptEffect, ScriptEffectPayload, always,
    };

    use crate::types::{Fields, GameIO};

    use super::super::battle::{SimBattle, SimBattleOptions};
    use super::super::effects::{
        ApplyEventEffectsOptions, EventScriptStatus, PendingChoice, apply_event_effects,
    };
    use super::super::events::{SimEventTrigger, find_triggered_events};
    use super::super::game_io::{SimGameIO, SimGameIOOptions, create_sim_game_io};
    use super::super::repository::GameRepository;
    use super::super::state::{GameState, PartyMemberPatch};
    use super::super::testing::{events_fixture_repository, test_party};
    use super::super::types::{
        Facing, FlagEntry, GameScene, GameStateInit, ItemStack, PartyMemberState, PositionState,
    };
    use super::{SimStory, SimStoryOptions};

    fn fields(value: Value) -> Option<Fields> {
        Some(value.as_object().cloned().unwrap_or_default())
    }

    async fn send(io: &SimGameIO, op: &str, value: Value) -> Result<Value, String> {
        io.send(op, fields(value), None, &CancellationToken::new())
            .await
            .map(Value::Object)
            .map_err(|error| error.to_string())
    }

    async fn send_ok(io: &SimGameIO, op: &str, value: Value) -> Value {
        send(io, op, value).await.expect("send should succeed")
    }

    async fn query_ok(io: &SimGameIO, query: &str) -> Value {
        Value::Object(
            io.query(query, None, &CancellationToken::new())
                .await
                .expect("query should succeed"),
        )
    }

    fn state_with(
        map_id: i64,
        cell: [i64; 2],
        facing: Facing,
        flags: Vec<FlagEntry>,
        items: Vec<ItemStack>,
        party: Vec<PartyMemberState>,
    ) -> GameState {
        let mut init = GameStateInit::new(PositionState {
            map_id,
            cell,
            layer: Some(1),
            facing,
        });
        init.party = Some(party);
        init.flags = Some(flags);
        init.items = Some(items);
        GameState::new(init).expect("story test state")
    }

    #[derive(Default)]
    struct StateOptions {
        map_id: Option<i64>,
        facing: Option<Facing>,
        flags: Vec<FlagEntry>,
        items: Vec<ItemStack>,
    }

    fn state_at(cell: [i64; 2], options: StateOptions) -> GameState {
        state_with(
            options.map_id.unwrap_or(10),
            cell,
            options.facing.unwrap_or(Facing::Down),
            options.flags,
            options.items,
            test_party(),
        )
    }

    fn flag(kind: &str, index: i64, value: i64) -> FlagEntry {
        FlagEntry {
            kind: kind.to_owned(),
            index,
            value,
        }
    }

    fn io_for(
        state: &GameState,
        repository: &GameRepository,
        graph: &FlagGraph,
        encounter_every_steps: Option<f64>,
    ) -> SimGameIO {
        create_sim_game_io(
            state.clone(),
            repository.clone(),
            SimGameIOOptions {
                graph: Some(graph.clone()),
                encounter_every_steps,
                ..SimGameIOOptions::default()
            },
        )
        .expect("sim io")
    }

    async fn fixture() -> (GameRepository, FlagGraph) {
        events_fixture_repository().await
    }

    #[tokio::test]
    async fn walkpath_stops_on_a_stepped_event_cell_and_applies_its_effects() {
        let (repository, graph) = fixture().await;
        let state = state_at([1, 3], StateOptions::default());
        let io = io_for(&state, &repository, &graph, None);
        let walked = send_ok(&io, "walkpath", json!({ "path": [[1, 3], [1, 2]] })).await;
        assert_eq!(walked["reason"], json!("state:Event"));
        assert_eq!(walked["pos"]["cell"], json!([1, 2]));
        assert_eq!(state.variable_value("Variable1", 0), Some(7));
    }

    #[tokio::test]
    async fn a_stepped_restore_point_runs_its_script_dialog_then_refills_hp_and_mp() {
        let (repository, graph) = fixture().await;
        let state = state_at([3, 5], StateOptions::default());
        state
            .update_party_member(
                "测试勇者",
                PartyMemberPatch {
                    hp: Some(10),
                    mp: Some(1),
                    statuses: Some(vec!["毒".to_owned()]),
                    ..PartyMemberPatch::default()
                },
            )
            .expect("weaken hero");
        let io = io_for(&state, &repository, &graph, None);
        let walked = send_ok(&io, "walkpath", json!({ "path": [[3, 5], [2, 5]] })).await;
        assert_eq!(walked["reason"], json!("state:Event"));
        assert_eq!(walked["pos"]["cell"], json!([2, 5]));
        let snapshot = state.snapshot();
        assert_eq!(snapshot.scene, GameScene::Dialog);
        assert_eq!(
            snapshot.dialog.as_ref().map(|dialog| dialog.lines.clone()),
            Some(vec!["TEST_RESTORE_1".to_owned()])
        );
        assert_eq!(
            snapshot.party[0].hp, 10,
            "RecoveryHP runs only after the message"
        );
        send_ok(&io, "story", json!({})).await;
        let snapshot = state.snapshot();
        assert_eq!(snapshot.scene, GameScene::Free);
        assert_eq!(snapshot.party[0].hp, 30);
        assert_eq!(snapshot.party[0].mp, 5);
        assert!(snapshot.party[0].statuses.is_empty());
    }

    #[tokio::test]
    async fn confirm_uses_the_data_layer_mode_and_runs_a_change_script_chain_once() {
        let (repository, graph) = fixture().await;
        let state = state_at(
            [0, 2],
            StateOptions {
                facing: Some(Facing::Down),
                ..StateOptions::default()
            },
        );
        let io = io_for(&state, &repository, &graph, None);
        send_ok(&io, "keys", json!({ "keys": ["Enter"] })).await;
        assert_eq!(state.flag_value("ScenarioFlag1", 70), Some(1));
        assert_eq!(state.flag_value("ScenarioFlag1", 71), Some(1));
    }

    #[tokio::test]
    async fn a_confirm_only_object_is_not_triggered_by_stepping_onto_its_cell() {
        let (repository, graph) = fixture().await;
        let state = state_at(
            [0, 2],
            StateOptions {
                facing: Some(Facing::Down),
                ..StateOptions::default()
            },
        );
        let io = io_for(&state, &repository, &graph, Some(0.0));
        send_ok(&io, "walkpath", json!({ "path": [[0, 2], [0, 3]] })).await;
        assert_eq!(state.flag_value("ScenarioFlag1", 70), None);
        assert_eq!(state.flag_value("ScenarioFlag1", 71), None);
    }

    #[tokio::test]
    async fn a_map_change_runs_the_auto_object_and_the_arrival_step_event() {
        let (repository, graph) = fixture().await;
        let state = state_at(
            [4, 3],
            StateOptions {
                facing: Some(Facing::Up),
                ..StateOptions::default()
            },
        );
        let io = io_for(&state, &repository, &graph, None);
        send_ok(&io, "keys", json!({ "keys": ["Enter"] })).await;
        let snapshot = state.snapshot();
        assert_eq!(snapshot.position.map_id, 11);
        assert_eq!(state.flag_value("ScenarioFlag1", 80), Some(1));
        assert!(
            snapshot
                .debug
                .iter()
                .any(|note| note.contains("换图后自动对象")),
            "调试信息应列出换图后自动对象"
        );
    }

    #[tokio::test]
    async fn an_object_with_an_unknown_trigger_mode_never_fires_and_is_listed_in_debug() {
        let (repository, graph) = fixture().await;
        let state = state_at(
            [0, 4],
            StateOptions {
                facing: Some(Facing::Down),
                ..StateOptions::default()
            },
        );
        let io = io_for(&state, &repository, &graph, None);
        send_ok(&io, "keys", json!({ "keys": ["Enter"] })).await;
        assert_eq!(state.flag_value("ScenarioFlag1", 72), None);
        assert!(
            state
                .snapshot()
                .debug
                .iter()
                .any(|note| note.contains("触发方式未知"))
        );
    }

    #[tokio::test]
    async fn after_winning_a_scripted_boss_battle_the_stored_continuation_runs() {
        let (repository, graph) = fixture().await;
        let state = state_at(
            [3, 3],
            StateOptions {
                facing: Some(Facing::Up),
                flags: vec![flag("ScenarioFlag1", 1, 1), flag("ScenarioFlag1", 24, 0)],
                items: vec![ItemStack {
                    item_id: 44,
                    count: 1,
                }],
                ..StateOptions::default()
            },
        );
        let io = io_for(&state, &repository, &graph, None);
        send_ok(&io, "keys", json!({ "keys": ["Enter"] })).await;
        assert_eq!(state.snapshot().scene, GameScene::Battle);
        assert_eq!(state.flag_value("ScenarioFlag1", 24), Some(1));
        let battle = io
            .send(
                "battle",
                fields(json!({ "timeout": 180_000 })),
                Some(200_000),
                &CancellationToken::new(),
            )
            .await
            .expect("battle should succeed");
        assert_eq!(battle.get("ok"), Some(&json!(true)));
        assert_eq!(state.snapshot().scene, GameScene::Free);
        assert_eq!(state.flag_value("ScenarioFlag1", 25), Some(1));
    }

    fn find_and_apply(
        state: &GameState,
        repository: &GameRepository,
        graph: &FlagGraph,
        kind: &str,
        cell: [i64; 2],
    ) -> String {
        let trigger = if kind == "step" {
            SimEventTrigger::Step {
                map_id: 10,
                cell,
                ignore_transport: None,
            }
        } else {
            SimEventTrigger::Confirm {
                map_id: 10,
                cell,
                facing: state.snapshot().position.facing,
            }
        };
        let events = find_triggered_events(state, repository, graph, &trigger).expect("trigger");
        let first = events.first().expect("one event");
        let mut options = ApplyEventEffectsOptions::new(repository.clone());
        options.event_id = Some(first.node.id.clone());
        apply_event_effects(state, &first.effects, options)
            .expect("apply")
            .status
            .as_str()
            .to_owned()
    }

    #[tokio::test]
    async fn calc_writes_a_variable_and_a_branch_reads_it() {
        let (repository, graph) = fixture().await;
        let state = state_at([1, 2], StateOptions::default());
        assert_eq!(
            find_and_apply(&state, &repository, &graph, "step", [1, 2]),
            "done"
        );
        assert_eq!(state.variable_value("Variable1", 0), Some(7));
        state.move_to([5, 1]);
        assert_eq!(
            find_and_apply(&state, &repository, &graph, "step", [5, 1]),
            "done"
        );
        assert_eq!(state.flag_value("ScenarioFlag1", 61), Some(1));
    }

    #[tokio::test]
    async fn change_script_at_on_trigger_replaces_the_npc_script_on_the_next_talk() {
        let (repository, graph) = fixture().await;
        let state = state_at(
            [5, 4],
            StateOptions {
                facing: Some(Facing::Down),
                ..StateOptions::default()
            },
        );
        let io = io_for(&state, &repository, &graph, None);
        send_ok(&io, "keys", json!({ "keys": ["Enter"] })).await;
        assert_eq!(state.flag_value("ScenarioFlag1", 73), Some(1));
        let snapshot = state.snapshot();
        assert_eq!(snapshot.script_overrides.len(), 1);
        assert_eq!(snapshot.script_overrides[0].script, "sc_e_changed");
        send_ok(&io, "keys", json!({ "keys": ["Enter"] })).await;
        assert_eq!(state.flag_value("ScenarioFlag1", 71), Some(1));
    }

    #[tokio::test]
    async fn a_job_unlock_sys_call_adds_the_job_to_the_state() {
        let (repository, graph) = fixture().await;
        let state = state_at(
            [5, 1],
            StateOptions {
                facing: Some(Facing::Up),
                ..StateOptions::default()
            },
        );
        let io = io_for(&state, &repository, &graph, None);
        send_ok(&io, "keys", json!({ "keys": ["Enter"] })).await;
        assert_eq!(state.snapshot().unlocked_jobs, vec!["試験職".to_owned()]);
    }

    #[tokio::test]
    async fn add_condition_and_remove_condition_add_and_remove_a_status() {
        let (repository, graph) = fixture().await;
        let state = state_at(
            [1, 3],
            StateOptions {
                facing: Some(Facing::Down),
                ..StateOptions::default()
            },
        );
        let io = io_for(&state, &repository, &graph, None);
        send_ok(&io, "keys", json!({ "keys": ["Enter"] })).await;
        assert_eq!(state.snapshot().party[0].statuses, vec!["毒".to_owned()]);
        state.move_to([1, 4]);
        send_ok(&io, "keys", json!({ "keys": ["Enter"] })).await;
        assert!(state.snapshot().party[0].statuses.is_empty());
    }

    #[tokio::test]
    async fn a_timer_starts_on_the_fake_clock_counts_down_and_finishes() {
        let (repository, graph) = fixture().await;
        let state = state_at(
            [0, 1],
            StateOptions {
                facing: Some(Facing::Up),
                ..StateOptions::default()
            },
        );
        let io = io_for(&state, &repository, &graph, None);
        send_ok(&io, "keys", json!({ "keys": ["Enter"] })).await;
        let started = send_ok(&io, "pos", json!({})).await;
        let timer = &started["pos"]["timer"];
        assert_eq!(timer["active"], json!(true));
        assert_eq!(timer["seconds"], json!(2.5));
        io.sleep(1000, &CancellationToken::new())
            .await
            .expect("sleep");
        let ticked = send_ok(&io, "pos", json!({})).await;
        assert_eq!(ticked["pos"]["timer"]["seconds"], json!(1.5));
        state.move_to([0, 1]);
        state.set_facing(Facing::Down);
        send_ok(&io, "keys", json!({ "keys": ["Enter"] })).await;
        assert!(state.snapshot().timers.is_empty());
    }

    #[tokio::test]
    async fn paging_dialog_flags_puppet_moves_and_leaving_follow_script_order() {
        let (repository, graph) = fixture().await;
        let mut mage = test_party().into_iter().next().expect("hero");
        mage.character_id = Some(7);
        mage.name = "仮想員".to_owned();
        mage.hp = 10;
        mage.max_hp = 10;
        mage.mp = 0;
        mage.max_mp = 0;
        let state = state_with(
            20,
            [1, 0],
            Facing::Down,
            Vec::new(),
            vec![ItemStack {
                item_id: 42,
                count: 1,
            }],
            vec![test_party().into_iter().next().expect("hero"), mage],
        );
        let io = io_for(&state, &repository, &graph, Some(0.0));
        let walked = send_ok(&io, "walkpath", json!({ "path": [[1, 0], [1, 1]] })).await;
        assert_eq!(walked["reason"], json!("state:Event"));
        let snapshot = state.snapshot();
        assert_eq!(snapshot.scene, GameScene::Dialog);
        assert_eq!(state.flag_value("ScenarioFlag1", 80), None);
        assert!(snapshot.triggered_events.is_empty());

        let first = send_ok(&io, "story", json!({})).await;
        assert_eq!(first["stop"], json!("dialog"));
        assert_eq!(state.flag_value("ScenarioFlag1", 80), Some(1));
        assert!(state.snapshot().triggered_events.is_empty());

        let second = send_ok(&io, "story", json!({})).await;
        assert_eq!(second["stop"], json!("free"));
        assert_eq!(state.flag_value("ScenarioFlag1", 81), Some(1));
        let snapshot = state.snapshot();
        assert_eq!(snapshot.position.cell, [3, 3]);
        assert!(snapshot.party.iter().all(|member| member.name != "仮想員"));
        assert!(snapshot.items.iter().all(|item| item.item_id != 42));
        assert_eq!(snapshot.triggered_events.len(), 1);
        assert!(
            find_triggered_events(
                &state,
                &repository,
                &graph,
                &SimEventTrigger::Step {
                    map_id: 20,
                    cell: [1, 1],
                    ignore_transport: None,
                }
            )
            .expect("trigger lookup")
            .is_empty()
        );
    }

    #[tokio::test]
    async fn select_mode_zero_uses_the_system_yes_no_choice_not_zero_options() {
        let (repository, _) = fixture().await;
        let effect = EventEffect {
            script_name: "sc_test".to_owned(),
            script_location: "test/sc_test.json".to_owned(),
            instruction_index: 2,
            path: always(),
            after_battle: false,
            effect: ScriptEffect {
                instruction_index: 2,
                entry_point: 0,
                segment: "Main".to_owned(),
                path: always(),
                occurrence: EffectOccurrence::Unconditional,
                payload: ScriptEffectPayload::Choice {
                    mode: Some(0),
                    default_choice: Some(0),
                },
            },
        };
        let state = state_at([1, 1], StateOptions::default());
        let mut options = ApplyEventEffectsOptions::new(repository);
        options.layers = None;
        let result = apply_event_effects(&state, &[effect], options).expect("apply choice");
        assert_eq!(result.status, EventScriptStatus::Choice);
        assert_eq!(
            result.choice,
            Some(PendingChoice {
                mode: 2,
                default_choice: 0
            })
        );
    }

    #[tokio::test]
    async fn a_choice_stops_in_the_middle_and_confirming_default_continues_to_the_end() {
        let (repository, graph) = fixture().await;
        let state = state_at(
            [5, 0],
            StateOptions {
                map_id: Some(20),
                ..StateOptions::default()
            },
        );
        let io = io_for(&state, &repository, &graph, Some(0.0));
        let walked = send_ok(&io, "walkpath", json!({ "path": [[5, 0], [5, 1]] })).await;
        assert_eq!(walked["reason"], json!("state:Event"));
        assert_eq!(state.snapshot().scene, GameScene::Dialog);
        send_ok(&io, "story", json!({})).await;
        assert_eq!(state.snapshot().scene, GameScene::Choice);
        assert_eq!(state.flag_value("ScenarioFlag1", 82), Some(1));
        assert_eq!(state.flag_value("ScenarioFlag1", 84), None);
        send_ok(&io, "keys", json!({ "keys": ["Enter"] })).await;
        assert_eq!(state.snapshot().scene, GameScene::Free);
        assert_eq!(state.flag_value("ScenarioFlag1", 83), None);
        assert_eq!(state.flag_value("ScenarioFlag1", 84), Some(1));
        assert_eq!(state.flag_value("ScenarioFlag1", 85), Some(1));
        assert_eq!(state.snapshot().triggered_events.len(), 1);
    }

    #[tokio::test]
    async fn a_battle_stops_in_the_middle_and_a_win_runs_the_continuation_before_the_script() {
        let (repository, graph) = fixture().await;
        let state = state_at(
            [6, 0],
            StateOptions {
                map_id: Some(20),
                ..StateOptions::default()
            },
        );
        let io = io_for(&state, &repository, &graph, Some(0.0));
        let walked = send_ok(&io, "walkpath", json!({ "path": [[6, 0], [6, 1]] })).await;
        assert_eq!(walked["reason"], json!("state:Event"));
        assert_eq!(state.snapshot().scene, GameScene::Dialog);
        send_ok(&io, "story", json!({})).await;
        assert_eq!(state.snapshot().scene, GameScene::Battle);
        assert_eq!(state.flag_value("ScenarioFlag1", 87), None);
        send_ok(&io, "battle", json!({})).await;
        assert_eq!(state.snapshot().scene, GameScene::Dialog);
        assert_eq!(state.flag_value("ScenarioFlag1", 87), Some(1));
        assert_eq!(state.flag_value("ScenarioFlag1", 86), None);
        send_ok(&io, "story", json!({})).await;
        assert_eq!(state.snapshot().scene, GameScene::Free);
        assert_eq!(state.flag_value("ScenarioFlag1", 86), Some(1));
        assert_eq!(state.snapshot().triggered_events.len(), 1);
    }

    #[tokio::test]
    async fn an_unsupported_effect_stops_without_marking_the_event_and_can_be_retried() {
        let (repository, graph) = fixture().await;
        let state = state_at(
            [7, 6],
            StateOptions {
                map_id: Some(20),
                ..StateOptions::default()
            },
        );
        let battle = SimBattle::new(
            state.clone(),
            repository.clone(),
            SimBattleOptions::default(),
        )
        .expect("battle");
        let story = SimStory::new(
            state.clone(),
            repository.clone(),
            battle,
            SimStoryOptions {
                graph: graph.clone(),
                layers: None,
                signal: None,
                seed: None,
                open_shop: None,
            },
        )
        .expect("story");
        let error = story.step().expect_err("unsupported effect");
        assert!(
            error.contains(
                "假游戏不支持效果 SetEventSkipMode 的事件跳过模式没有可回放的状态（脚本 sc_flow_bad 第 1 条）"
            ),
            "{error}"
        );
        assert_eq!(state.snapshot().scene, GameScene::Free);
        assert_eq!(state.flag_value("ScenarioFlag1", 88), Some(1));
        assert_eq!(state.flag_value("ScenarioFlag1", 89), None);
        assert!(state.snapshot().triggered_events.is_empty());
        let trigger = SimEventTrigger::Step {
            map_id: 20,
            cell: [7, 6],
            ignore_transport: None,
        };
        assert_eq!(
            find_triggered_events(&state, &repository, &graph, &trigger)
                .expect("trigger")
                .len(),
            1
        );
        let again = story.step().expect_err("retry still unsupported");
        assert!(again.contains("sc_flow_bad 第 1 条"), "{again}");
        assert_eq!(state.flag_value("ScenarioFlag1", 89), None);
        assert!(state.snapshot().triggered_events.is_empty());
    }

    #[tokio::test]
    async fn a_choice_appears_in_sample_and_direction_moves_the_cursor_to_the_second_branch() {
        let (repository, graph) = fixture().await;
        let state = state_at(
            [5, 0],
            StateOptions {
                map_id: Some(20),
                ..StateOptions::default()
            },
        );
        let io = io_for(&state, &repository, &graph, Some(0.0));
        send_ok(&io, "walkpath", json!({ "path": [[5, 0], [5, 1]] })).await;
        send_ok(&io, "story", json!({})).await;
        let sample = query_ok(&io, "sample").await;
        assert_eq!(sample["sample"]["dialog"]["lines"], json!(["要测试吗？"]));
        let choice = &sample["sample"]["choice"]["select"];
        assert_eq!(choice["open"], json!(true));
        assert!(choice["options"].as_array().expect("options").len() >= 2);
        send_ok(&io, "keys", json!({ "keys": ["Down"] })).await;
        let moved = query_ok(&io, "sample").await;
        assert_eq!(moved["sample"]["choice"]["select"]["cursor"], json!(1));
        send_ok(&io, "keys", json!({ "keys": ["Enter"] })).await;
        assert_eq!(state.snapshot().scene, GameScene::Free);
        assert_eq!(state.flag_value("ScenarioFlag1", 83), Some(1));
    }

    #[tokio::test]
    async fn inactive_entity_events_do_not_trigger_and_do_not_block() {
        let (repository, graph) = fixture().await;
        let inactive = state_at([5, 3], StateOptions::default());
        assert!(!repository.event_active(&inactive, 10, [5, 4], Some(11)));
        assert!(
            find_triggered_events(
                &inactive,
                &repository,
                &graph,
                &SimEventTrigger::Confirm {
                    map_id: 10,
                    cell: [5, 3],
                    facing: Facing::Down,
                }
            )
            .expect("trigger")
            .is_empty()
        );
        let active = state_at(
            [5, 3],
            StateOptions {
                flags: vec![flag("ScenarioFlag1", 50, 1)],
                ..StateOptions::default()
            },
        );
        assert!(repository.event_active(&active, 10, [5, 4], Some(11)));
        assert_eq!(
            find_triggered_events(
                &active,
                &repository,
                &graph,
                &SimEventTrigger::Confirm {
                    map_id: 10,
                    cell: [5, 3],
                    facing: Facing::Down,
                }
            )
            .expect("trigger")
            .len(),
            1
        );
    }

    #[tokio::test]
    async fn a_solid_event_stops_blocking_once_its_condition_is_false() {
        let (repository, _) = fixture().await;
        let open = state_at([5, 3], StateOptions::default());
        assert!(
            repository
                .can_walk(10, [5, 4], Some(1), Some(&open))
                .walkable
        );
        let blocked = state_at(
            [5, 3],
            StateOptions {
                flags: vec![flag("ScenarioFlag1", 50, 1)],
                ..StateOptions::default()
            },
        );
        assert!(
            !repository
                .can_walk(10, [5, 4], Some(1), Some(&blocked))
                .walkable
        );
    }

    #[tokio::test]
    async fn two_consecutive_selects_each_stop_and_their_answers_pick_branches() {
        let (repository, graph) = fixture().await;
        let make_state = |flags: Vec<FlagEntry>| {
            state_at(
                [4, 0],
                StateOptions {
                    map_id: Some(20),
                    flags,
                    ..StateOptions::default()
                },
            )
        };

        // 1) (是=0, 否=1): first answer 是 stops at the second question; 93 is not set yet.
        let yes_no_state = make_state(Vec::new());
        let yes_no = io_for(&yes_no_state, &repository, &graph, Some(0.0));
        send_ok(&yes_no, "walkpath", json!({ "path": [[4, 0], [4, 1]] })).await;
        assert_eq!(yes_no_state.snapshot().scene, GameScene::Dialog);
        send_ok(&yes_no, "story", json!({})).await;
        let first_prompt = query_ok(&yes_no, "sample").await;
        assert_eq!(yes_no_state.snapshot().scene, GameScene::Choice);
        assert_eq!(
            first_prompt["sample"]["dialog"]["lines"],
            json!(["第一问：要继续吗？"])
        );
        assert_eq!(
            first_prompt["sample"]["choice"]["select"]["options"],
            json!(["是", "否"])
        );
        send_ok(&yes_no, "keys", json!({ "keys": ["Enter"] })).await;
        assert_eq!(yes_no_state.snapshot().scene, GameScene::Dialog);
        assert_eq!(yes_no_state.flag_value("ScenarioFlag1", 93), None);
        send_ok(&yes_no, "story", json!({})).await;
        let second_prompt = query_ok(&yes_no, "sample").await;
        assert_eq!(yes_no_state.snapshot().scene, GameScene::Choice);
        assert_eq!(
            second_prompt["sample"]["dialog"]["lines"],
            json!(["第二问：要看说明吗？"])
        );
        assert_eq!(
            second_prompt["sample"]["choice"]["select"]["options"],
            json!(["是", "否"])
        );
        assert_eq!(yes_no_state.flag_value("ScenarioFlag1", 93), None);
        send_ok(&yes_no, "keys", json!({ "keys": ["Down", "Enter"] })).await;
        assert_eq!(yes_no_state.snapshot().scene, GameScene::Free);
        assert_eq!(yes_no_state.flag_value("ScenarioFlag1", 90), None);
        assert_eq!(yes_no_state.flag_value("ScenarioFlag1", 91), None);
        assert_eq!(yes_no_state.flag_value("ScenarioFlag1", 92), Some(1));
        assert_eq!(yes_no_state.flag_value("ScenarioFlag1", 93), Some(1));

        // 2) (是=0, 是=0): second answer 是 takes 91 then joins at 93.
        let yes_yes_state = make_state(Vec::new());
        let yes_yes = io_for(&yes_yes_state, &repository, &graph, Some(0.0));
        send_ok(&yes_yes, "walkpath", json!({ "path": [[4, 0], [4, 1]] })).await;
        send_ok(&yes_yes, "story", json!({})).await;
        send_ok(&yes_yes, "keys", json!({ "keys": ["Enter"] })).await;
        send_ok(&yes_yes, "story", json!({})).await;
        assert_eq!(yes_yes_state.snapshot().scene, GameScene::Choice);
        send_ok(&yes_yes, "keys", json!({ "keys": ["Enter"] })).await;
        assert_eq!(yes_yes_state.snapshot().scene, GameScene::Free);
        assert_eq!(yes_yes_state.flag_value("ScenarioFlag1", 91), Some(1));
        assert_eq!(yes_yes_state.flag_value("ScenarioFlag1", 92), None);
        assert_eq!(yes_yes_state.flag_value("ScenarioFlag1", 93), Some(1));

        // 3) (否=1): first answer 否 takes 90 and finishes without a second question.
        let no_state = make_state(Vec::new());
        let no = io_for(&no_state, &repository, &graph, Some(0.0));
        send_ok(&no, "walkpath", json!({ "path": [[4, 0], [4, 1]] })).await;
        send_ok(&no, "story", json!({})).await;
        send_ok(&no, "keys", json!({ "keys": ["Down", "Enter"] })).await;
        assert_eq!(no_state.snapshot().scene, GameScene::Free);
        assert_eq!(no_state.flag_value("ScenarioFlag1", 90), Some(1));
        assert_eq!(no_state.flag_value("ScenarioFlag1", 91), None);
        assert_eq!(no_state.flag_value("ScenarioFlag1", 92), None);
        assert_eq!(no_state.flag_value("ScenarioFlag1", 93), None);

        // 4) Flag 94=1 and first answer 是: skips the second question to join at 93.
        let fast_state = make_state(vec![flag("ScenarioFlag1", 94, 1)]);
        let fast = io_for(&fast_state, &repository, &graph, Some(0.0));
        send_ok(&fast, "walkpath", json!({ "path": [[4, 0], [4, 1]] })).await;
        send_ok(&fast, "story", json!({})).await;
        send_ok(&fast, "keys", json!({ "keys": ["Enter"] })).await;
        assert_eq!(fast_state.snapshot().scene, GameScene::Free);
        assert_eq!(fast_state.flag_value("ScenarioFlag1", 91), None);
        assert_eq!(fast_state.flag_value("ScenarioFlag1", 92), None);
        assert_eq!(fast_state.flag_value("ScenarioFlag1", 93), Some(1));
    }
}
