//! Pages story through the io `story` composite in short slices. `FieldHelp` and default naming
//! are handled between slices; choices, shops and battles are returned for runner to handle. No
//! answer is inferred from dialog text.
//!
//! Corresponds to TypeScript `src/skills/story/advance.ts` (`docs/game-split.md` §2.2 and §4).

use ffpr_io::GameIO;
use serde::ser::SerializeMap;
use serde::{Serialize, Serializer};
use tokio_util::sync::CancellationToken;

use super::scene::{
    BattleScene, ChoiceScene, FreeScene, GameoverScene, MenuScene, NamingScene, ShopScene,
    StoryChoice, StoryScene, TitleScene, read_scene,
};
use super::screens::{FIELD_HELP_STUCK, FieldHelpResult, confirm_default_name, dismiss_field_help};
use super::{StoryError, send_story};

const DEFAULT_PAGE_MS: u64 = 3_000;
const DEFAULT_TIMEOUT_MS: u64 = 600_000;
/// The user's default; a wait must not sit on a frozen screen for ten minutes.
const DEFAULT_STUCK_MS: u64 = 60_000;
/// 11-02: short slices expose naming, game over and frozen Event screens within a few seconds.
const STORY_SLICE_MS: u64 = 5_000;

/// Options controlling [`advance_story`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AdvanceStoryOptions {
    pub page_ms: Option<u64>,
    pub timeout_ms: Option<u64>,
    /// Stop after this long with no change of scene, map, dialog or options.
    pub stuck_ms: Option<u64>,
}

/// Structured result of [`advance_story`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoryOutcome {
    Free {
        pages: i64,
        notes: Vec<String>,
        scene: FreeScene,
    },
    Choice {
        pages: i64,
        notes: Vec<String>,
        scene: ChoiceScene,
        choice: StoryChoice,
    },
    Battle {
        pages: i64,
        notes: Vec<String>,
        scene: BattleScene,
    },
    Shop {
        pages: i64,
        notes: Vec<String>,
        scene: ShopScene,
    },
    Menu {
        pages: i64,
        notes: Vec<String>,
        scene: MenuScene,
    },
    Naming {
        pages: i64,
        notes: Vec<String>,
        scene: NamingScene,
    },
    Gameover {
        pages: i64,
        notes: Vec<String>,
        scene: GameoverScene,
    },
    Title {
        pages: i64,
        notes: Vec<String>,
        scene: TitleScene,
    },
    Stuck {
        pages: i64,
        notes: Vec<String>,
        scene: StoryScene,
        detail: String,
    },
    Timeout {
        pages: i64,
        notes: Vec<String>,
        scene: StoryScene,
        detail: String,
    },
    FieldHelp {
        pages: i64,
        notes: Vec<String>,
        scene: StoryScene,
        detail: String,
    },
}

impl StoryOutcome {
    /// Discriminant name matching TypeScript `outcome.stop`.
    pub fn stop(&self) -> &'static str {
        match self {
            Self::Free { .. } => "free",
            Self::Choice { .. } => "choice",
            Self::Battle { .. } => "battle",
            Self::Shop { .. } => "shop",
            Self::Menu { .. } => "menu",
            Self::Naming { .. } => "naming",
            Self::Gameover { .. } => "gameover",
            Self::Title { .. } => "title",
            Self::Stuck { .. } => "stuck",
            Self::Timeout { .. } => "timeout",
            Self::FieldHelp { .. } => "fieldHelp",
        }
    }

    pub fn pages(&self) -> i64 {
        match self {
            Self::Free { pages, .. }
            | Self::Choice { pages, .. }
            | Self::Battle { pages, .. }
            | Self::Shop { pages, .. }
            | Self::Menu { pages, .. }
            | Self::Naming { pages, .. }
            | Self::Gameover { pages, .. }
            | Self::Title { pages, .. }
            | Self::Stuck { pages, .. }
            | Self::Timeout { pages, .. }
            | Self::FieldHelp { pages, .. } => *pages,
        }
    }

    pub fn notes(&self) -> &[String] {
        match self {
            Self::Free { notes, .. }
            | Self::Choice { notes, .. }
            | Self::Battle { notes, .. }
            | Self::Shop { notes, .. }
            | Self::Menu { notes, .. }
            | Self::Naming { notes, .. }
            | Self::Gameover { notes, .. }
            | Self::Title { notes, .. }
            | Self::Stuck { notes, .. }
            | Self::Timeout { notes, .. }
            | Self::FieldHelp { notes, .. } => notes,
        }
    }

    /// Clones the final scene as a [`StoryScene`].
    pub fn scene(&self) -> StoryScene {
        match self {
            Self::Free { scene, .. } => StoryScene::Free(scene.clone()),
            Self::Choice { scene, .. } => StoryScene::Choice(scene.clone()),
            Self::Battle { scene, .. } => StoryScene::Battle(scene.clone()),
            Self::Shop { scene, .. } => StoryScene::Shop(scene.clone()),
            Self::Menu { scene, .. } => StoryScene::Menu(scene.clone()),
            Self::Naming { scene, .. } => StoryScene::Naming(scene.clone()),
            Self::Gameover { scene, .. } => StoryScene::Gameover(scene.clone()),
            Self::Title { scene, .. } => StoryScene::Title(scene.clone()),
            Self::Stuck { scene, .. }
            | Self::Timeout { scene, .. }
            | Self::FieldHelp { scene, .. } => scene.clone(),
        }
    }

    /// Moves out the final scene as a [`StoryScene`].
    pub fn into_scene(self) -> StoryScene {
        match self {
            Self::Free { scene, .. } => StoryScene::Free(scene),
            Self::Choice { scene, .. } => StoryScene::Choice(scene),
            Self::Battle { scene, .. } => StoryScene::Battle(scene),
            Self::Shop { scene, .. } => StoryScene::Shop(scene),
            Self::Menu { scene, .. } => StoryScene::Menu(scene),
            Self::Naming { scene, .. } => StoryScene::Naming(scene),
            Self::Gameover { scene, .. } => StoryScene::Gameover(scene),
            Self::Title { scene, .. } => StoryScene::Title(scene),
            Self::Stuck { scene, .. }
            | Self::Timeout { scene, .. }
            | Self::FieldHelp { scene, .. } => scene,
        }
    }
}

impl Serialize for StoryOutcome {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Free {
                pages,
                notes,
                scene,
            } => {
                let mut map = serializer.serialize_map(Some(4))?;
                map.serialize_entry("pages", pages)?;
                map.serialize_entry("notes", notes)?;
                map.serialize_entry("scene", scene)?;
                map.serialize_entry("stop", "free")?;
                map.end()
            }
            Self::Choice {
                pages,
                notes,
                scene,
                choice,
            } => {
                let mut map = serializer.serialize_map(Some(5))?;
                map.serialize_entry("pages", pages)?;
                map.serialize_entry("notes", notes)?;
                map.serialize_entry("scene", scene)?;
                map.serialize_entry("stop", "choice")?;
                map.serialize_entry("choice", choice)?;
                map.end()
            }
            Self::Battle {
                pages,
                notes,
                scene,
            } => {
                let mut map = serializer.serialize_map(Some(4))?;
                map.serialize_entry("pages", pages)?;
                map.serialize_entry("notes", notes)?;
                map.serialize_entry("scene", scene)?;
                map.serialize_entry("stop", "battle")?;
                map.end()
            }
            Self::Shop {
                pages,
                notes,
                scene,
            } => {
                let mut map = serializer.serialize_map(Some(4))?;
                map.serialize_entry("pages", pages)?;
                map.serialize_entry("notes", notes)?;
                map.serialize_entry("scene", scene)?;
                map.serialize_entry("stop", "shop")?;
                map.end()
            }
            Self::Menu {
                pages,
                notes,
                scene,
            } => {
                let mut map = serializer.serialize_map(Some(4))?;
                map.serialize_entry("pages", pages)?;
                map.serialize_entry("notes", notes)?;
                map.serialize_entry("scene", scene)?;
                map.serialize_entry("stop", "menu")?;
                map.end()
            }
            Self::Naming {
                pages,
                notes,
                scene,
            } => {
                let mut map = serializer.serialize_map(Some(4))?;
                map.serialize_entry("pages", pages)?;
                map.serialize_entry("notes", notes)?;
                map.serialize_entry("scene", scene)?;
                map.serialize_entry("stop", "naming")?;
                map.end()
            }
            Self::Gameover {
                pages,
                notes,
                scene,
            } => {
                let mut map = serializer.serialize_map(Some(4))?;
                map.serialize_entry("pages", pages)?;
                map.serialize_entry("notes", notes)?;
                map.serialize_entry("scene", scene)?;
                map.serialize_entry("stop", "gameover")?;
                map.end()
            }
            Self::Title {
                pages,
                notes,
                scene,
            } => {
                let mut map = serializer.serialize_map(Some(4))?;
                map.serialize_entry("pages", pages)?;
                map.serialize_entry("notes", notes)?;
                map.serialize_entry("scene", scene)?;
                map.serialize_entry("stop", "title")?;
                map.end()
            }
            Self::Stuck {
                pages,
                notes,
                scene,
                detail,
            } => {
                let mut map = serializer.serialize_map(Some(5))?;
                map.serialize_entry("pages", pages)?;
                map.serialize_entry("notes", notes)?;
                map.serialize_entry("scene", scene)?;
                map.serialize_entry("stop", "stuck")?;
                map.serialize_entry("detail", detail)?;
                map.end()
            }
            Self::Timeout {
                pages,
                notes,
                scene,
                detail,
            } => {
                let mut map = serializer.serialize_map(Some(5))?;
                map.serialize_entry("pages", pages)?;
                map.serialize_entry("notes", notes)?;
                map.serialize_entry("scene", scene)?;
                map.serialize_entry("stop", "timeout")?;
                map.serialize_entry("detail", detail)?;
                map.end()
            }
            Self::FieldHelp {
                pages,
                notes,
                scene,
                detail,
            } => {
                let mut map = serializer.serialize_map(Some(5))?;
                map.serialize_entry("pages", pages)?;
                map.serialize_entry("notes", notes)?;
                map.serialize_entry("scene", scene)?;
                map.serialize_entry("stop", "fieldHelp")?;
                map.serialize_entry("detail", detail)?;
                map.end()
            }
        }
    }
}

fn scene_detail(scene: &StoryScene) -> String {
    let state = scene.state().unwrap_or("None");
    let map = scene
        .map()
        .map_or_else(|| "None".to_owned(), |id| id.to_string());
    let mut parts = vec![format!("状态 {state}"), format!("地图 {map}")];
    match scene {
        StoryScene::Dialog(dialog_scene) => {
            parts.push(format!("对话「{}」", dialog_scene.dialog.lines.join(" / ")));
        }
        StoryScene::Choice(choice_scene) => {
            parts.push(format!("选项:{}", choice_scene.choice.options.join(" / ")));
        }
        _ => {}
    }
    parts.join(" · ")
}

fn round_seconds(ms: u64) -> u64 {
    ((u128::from(ms) + 500) / 1_000) as u64
}

/// Keeps paging until the player is free or a structured decision point appears. A cutscene with
/// no dialog is allowed to advance itself; a frozen one returns `Stuck` instead of blind `Enter`.
pub async fn advance_story(
    io: &dyn GameIO,
    options: AdvanceStoryOptions,
    cancel: &CancellationToken,
) -> Result<StoryOutcome, StoryError> {
    let page_ms = options.page_ms.unwrap_or(DEFAULT_PAGE_MS);
    let stuck_ms = options.stuck_ms.unwrap_or(DEFAULT_STUCK_MS);
    let timeout_ms = options.timeout_ms.unwrap_or(DEFAULT_TIMEOUT_MS);
    let deadline = io.now() + timeout_ms as f64;
    let mut notes = Vec::new();
    let mut pages: i64 = 0;
    let mut previous_scene: Option<StoryScene> = None;
    let mut previous_at = io.now();

    loop {
        let scene = read_scene(io, cancel).await?;
        if io.now() >= deadline {
            let detail = format!("等待剧情结束超时;{}", scene_detail(&scene));
            return Ok(StoryOutcome::Timeout {
                pages,
                notes,
                scene,
                detail,
            });
        }
        if let StoryScene::Naming(ref naming) = scene
            && let Some(ref name) = naming.name
        {
            // 10-29 and 11-02: naming interrupts story op, including while the main state is Event.
            notes.push(confirm_default_name(io, name, cancel).await?);
            io.sleep(400, cancel).await?;
            continue;
        }
        if scene.state() == Some("FieldHelp") {
            // 10-29: the first-visit controls overlay ignores Enter and must be closed before paging.
            let help = dismiss_field_help(io, cancel).await?;
            if help == FieldHelpResult::Stuck {
                return Ok(StoryOutcome::FieldHelp {
                    pages,
                    notes,
                    scene,
                    detail: FIELD_HELP_STUCK.to_owned(),
                });
            }
            if help == FieldHelpResult::Closed {
                notes.push("关掉了操作提示".to_owned());
            }
            continue;
        }
        let scene = match scene {
            // 11-10: stop even in Event; game-over recovery follows `否` → `是` → Title → slot 20.
            StoryScene::Gameover(gameover) => {
                return Ok(StoryOutcome::Gameover {
                    pages,
                    notes,
                    scene: gameover,
                });
            }
            StoryScene::Free(free) => {
                return Ok(StoryOutcome::Free {
                    pages,
                    notes,
                    scene: free,
                });
            }
            StoryScene::Battle(battle) => {
                return Ok(StoryOutcome::Battle {
                    pages,
                    notes,
                    scene: battle,
                });
            }
            StoryScene::Shop(shop) => {
                return Ok(StoryOutcome::Shop {
                    pages,
                    notes,
                    scene: shop,
                });
            }
            StoryScene::Menu(menu) => {
                return Ok(StoryOutcome::Menu {
                    pages,
                    notes,
                    scene: menu,
                });
            }
            StoryScene::Naming(naming) => {
                return Ok(StoryOutcome::Naming {
                    pages,
                    notes,
                    scene: naming,
                });
            }
            StoryScene::Title(title) => {
                return Ok(StoryOutcome::Title {
                    pages,
                    notes,
                    scene: title,
                });
            }
            StoryScene::Choice(choice_scene) => {
                let choice = choice_scene.choice.clone();
                return Ok(StoryOutcome::Choice {
                    pages,
                    notes,
                    scene: choice_scene,
                    choice,
                });
            }
            other => other,
        };
        if previous_scene.as_ref() != Some(&scene) {
            previous_scene = Some(scene.clone());
            previous_at = io.now();
        } else if io.now() - previous_at >= stuck_ms as f64 {
            let detail = format!(
                "画面 {} 秒没有变化;{}",
                round_seconds(stuck_ms),
                scene_detail(&scene)
            );
            return Ok(StoryOutcome::Stuck {
                pages,
                notes,
                scene,
                detail,
            });
        }
        let remaining = (deadline - io.now()).max(1.0);
        let result = send_story(io, page_ms, remaining.min(STORY_SLICE_MS as f64), cancel).await?;
        pages += result.pages;
        if !result.ok && result.error.as_deref() != Some("timeout") {
            return Err(StoryError::new(format!(
                "翻剧情失败:{};{}",
                result.error.as_deref().unwrap_or("桥插件没有说明原因"),
                scene_detail(&scene)
            )));
        }
    }
}

#[cfg(test)]
mod tests {
    use tokio_util::sync::CancellationToken;

    use super::{AdvanceStoryOptions, StoryOutcome, advance_story};
    use crate::story::ChoiceKind;
    use crate::testing::story::{FakeStoryEnemy, FakeStoryIO};

    #[tokio::test]
    async fn advance_story_pages_invented_dialog_lines_until_the_player_is_free() {
        let world = FakeStoryIO::new();
        let cancel = CancellationToken::new();
        world.edit(|s| {
            s.state = Some("Message".to_owned());
            s.dialog_open = true;
            s.lines = vec!["台词一".to_owned()];
        });
        world.push_story_action(|s| {
            s.lines = vec!["台词二".to_owned()];
        });
        world.push_story_action(|s| {
            s.dialog_open = false;
            s.state = Some("Player".to_owned());
        });
        let outcome = advance_story(&world, AdvanceStoryOptions::default(), &cancel)
            .await
            .expect("advance_story");
        assert_eq!(outcome.stop(), "free");
        assert_eq!(outcome.pages(), 2);
        assert_eq!(world.story_calls(), 2);
        assert_eq!(
            serde_json::to_string(&outcome).expect("serialize free outcome"),
            r#"{"pages":2,"notes":[],"scene":{"state":"Player","map":3,"kind":"free","cell":[2,4]},"stop":"free"}"#
        );
    }

    #[tokio::test]
    async fn advance_story_closes_field_help_and_resumes_the_io_story_operation() {
        let world = FakeStoryIO::new();
        let cancel = CancellationToken::new();
        world.edit(|s| {
            s.state = Some("FieldHelp".to_owned());
            s.dialog_open = true;
            s.lines = vec!["操作提示".to_owned()];
        });
        let outcome = advance_story(&world, AdvanceStoryOptions::default(), &cancel)
            .await
            .expect("advance_story");
        assert_eq!(outcome.stop(), "free");
        assert_eq!(outcome.pages(), 1);
        assert_eq!(outcome.notes(), &["关掉了操作提示".to_owned()]);
        assert_eq!(world.keys(), vec![vec!["PadStart".to_owned()]]);
        assert_eq!(world.story_calls(), 1);
    }

    #[tokio::test]
    async fn advance_story_stops_after_three_pad_start_presses_leave_field_help_open() {
        let world = FakeStoryIO::new();
        let cancel = CancellationToken::new();
        world.edit(|s| {
            s.state = Some("FieldHelp".to_owned());
            s.field_help_closes = false;
        });
        let outcome = advance_story(&world, AdvanceStoryOptions::default(), &cancel)
            .await
            .expect("advance_story");
        assert_eq!(outcome.stop(), "fieldHelp");
        assert_eq!(
            world.keys(),
            vec![
                vec!["PadStart".to_owned()],
                vec!["PadStart".to_owned()],
                vec!["PadStart".to_owned()],
            ]
        );
        assert_eq!(world.story_calls(), 0);
    }

    #[tokio::test]
    async fn advance_story_keeps_the_default_name_when_naming_opens_inside_event() {
        let world = FakeStoryIO::new();
        let cancel = CancellationToken::new();
        world.edit(|s| {
            s.state = Some("Event".to_owned());
            s.text_open = true;
            s.text_text = Some("角色乙".to_owned());
        });
        let outcome = advance_story(&world, AdvanceStoryOptions::default(), &cancel)
            .await
            .expect("advance_story");
        assert_eq!(outcome.stop(), "free");
        assert_eq!(outcome.notes(), &["给 角色乙 起名(默认名)".to_owned()]);
        assert_eq!(
            world.keys(),
            vec![vec!["TextEnter".to_owned()], vec!["Enter".to_owned()]]
        );
        assert_eq!(world.story_calls(), 0);
    }

    #[tokio::test]
    async fn advance_story_supports_an_old_bridge_without_textinput() {
        let world = FakeStoryIO::new();
        let cancel = CancellationToken::new();
        world.edit(|s| {
            s.unsupported_text_input = true;
        });
        let outcome = advance_story(&world, AdvanceStoryOptions::default(), &cancel)
            .await
            .expect("advance_story");
        assert_eq!(outcome.stop(), "free");
        assert!(world.keys().is_empty());
    }

    #[tokio::test]
    async fn advance_story_returns_the_visible_choice_and_question_without_answering() {
        let world = FakeStoryIO::new();
        let cancel = CancellationToken::new();
        world.edit(|s| {
            s.state = Some("Message".to_owned());
            s.dialog_open = true;
            s.lines = vec!["问题一".to_owned()];
            s.choice_open = true;
            s.choice_kind = ChoiceKind::Multiple;
            s.options = vec!["选项甲".to_owned(), "选项乙".to_owned()];
            s.cursor = Some(1);
        });
        let outcome = advance_story(&world, AdvanceStoryOptions::default(), &cancel)
            .await
            .expect("advance_story");
        assert_eq!(
            serde_json::to_string(&outcome).expect("serialize choice outcome"),
            r#"{"pages":0,"notes":[],"scene":{"state":"Message","map":3,"kind":"choice","choice":{"kind":"multiple","options":["选项甲","选项乙"],"defaultIndex":1,"question":{"speaker":null,"lines":["问题一"],"playing":false}}},"stop":"choice","choice":{"kind":"multiple","options":["选项甲","选项乙"],"defaultIndex":1,"question":{"speaker":null,"lines":["问题一"],"playing":false}}}"#
        );
        match outcome {
            StoryOutcome::Choice { choice, .. } => {
                assert_eq!(
                    choice.options,
                    vec!["选项甲".to_owned(), "选项乙".to_owned()]
                );
                assert_eq!(choice.default_index, Some(1));
                assert_eq!(
                    choice.question.map(|q| q.lines),
                    Some(vec!["问题一".to_owned()])
                );
            }
            other => panic!("expected choice outcome, got {other:?}"),
        }
        assert!(world.keys().is_empty());
        assert_eq!(world.story_calls(), 0);
    }

    #[tokio::test]
    async fn advance_story_reports_a_frozen_dialog_instead_of_paging_forever() {
        let world = FakeStoryIO::new();
        let cancel = CancellationToken::new();
        world.edit(|s| {
            s.state = Some("Message".to_owned());
            s.dialog_open = true;
            s.dialog_closes = false;
            s.lines = vec!["台词一".to_owned()];
        });
        let outcome = advance_story(&world, AdvanceStoryOptions::default(), &cancel)
            .await
            .expect("advance_story");
        match outcome {
            StoryOutcome::Stuck { pages, detail, .. } => {
                assert_eq!(pages, 12);
                assert!(detail.contains("画面 60 秒没有变化"), "detail: {detail}");
            }
            other => panic!("expected stuck outcome, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn advance_story_stops_on_game_over_and_title_without_sending_story() {
        let cancel = CancellationToken::new();

        let gameover = FakeStoryIO::new();
        gameover.edit(|s| {
            s.state = Some("Event".to_owned());
            s.gameover_open = true;
        });
        let gameover_outcome = advance_story(&gameover, AdvanceStoryOptions::default(), &cancel)
            .await
            .expect("gameover outcome");
        assert_eq!(gameover_outcome.stop(), "gameover");
        assert_eq!(gameover.story_calls(), 0);

        let title = FakeStoryIO::new();
        title.edit(|s| {
            s.state = Some("GotoTitle".to_owned());
            s.scene_name = Some("Title".to_owned());
            s.map = Some(0);
        });
        let title_outcome = advance_story(&title, AdvanceStoryOptions::default(), &cancel)
            .await
            .expect("title outcome");
        match title_outcome {
            StoryOutcome::Title { scene, .. } => {
                assert_eq!(scene.map, None);
            }
            other => panic!("expected title outcome, got {other:?}"),
        }
        assert_eq!(title.story_calls(), 0);
    }

    #[tokio::test]
    async fn advance_story_returns_battle_when_dialog_paging_enters_combat() {
        let world = FakeStoryIO::new();
        let cancel = CancellationToken::new();
        world.edit(|s| {
            s.state = Some("Message".to_owned());
            s.dialog_open = true;
            s.lines = vec!["台词一".to_owned()];
        });
        world.push_story_action(|s| {
            s.dialog_open = false;
            s.state = Some("Battle".to_owned());
            s.battle_active = true;
            s.enemies = vec![FakeStoryEnemy::new("敌人甲")];
        });
        let outcome = advance_story(&world, AdvanceStoryOptions::default(), &cancel)
            .await
            .expect("advance_story");
        match outcome {
            StoryOutcome::Battle { pages, scene, .. } => {
                assert_eq!(pages, 1);
                assert_eq!(
                    scene.enemies.first().and_then(|e| e.name.as_deref()),
                    Some("敌人甲")
                );
            }
            other => panic!("expected battle outcome, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn advance_story_hands_a_shop_to_its_caller() {
        let world = FakeStoryIO::new();
        let cancel = CancellationToken::new();
        world.edit(|s| {
            s.state = Some("Shop".to_owned());
        });
        let outcome = advance_story(&world, AdvanceStoryOptions::default(), &cancel)
            .await
            .expect("advance_story");
        assert_eq!(outcome.stop(), "shop");
        assert_eq!(world.story_calls(), 0);
    }

    #[tokio::test]
    async fn advance_story_reports_timeout_and_story_errors() {
        let cancel = CancellationToken::new();

        let slow = FakeStoryIO::new();
        slow.edit(|s| {
            s.state = Some("Message".to_owned());
            s.dialog_open = true;
            s.dialog_closes = false;
            s.lines = vec!["台词一".to_owned()];
        });
        let timeout_outcome = advance_story(
            &slow,
            AdvanceStoryOptions {
                timeout_ms: Some(10_000),
                ..Default::default()
            },
            &cancel,
        )
        .await
        .expect("timeout outcome");
        match timeout_outcome {
            StoryOutcome::Timeout { pages, detail, .. } => {
                assert_eq!(pages, 2);
                assert!(detail.contains("等待剧情结束超时"), "detail: {detail}");
            }
            other => panic!("expected timeout outcome, got {other:?}"),
        }

        let failing = FakeStoryIO::new();
        failing.edit(|s| {
            s.state = Some("Message".to_owned());
            s.dialog_open = true;
            s.lines = vec!["台词一".to_owned()];
            s.story_error = Some("桥断开".to_owned());
        });
        let err = advance_story(&failing, AdvanceStoryOptions::default(), &cancel)
            .await
            .expect_err("expected story failure");
        assert!(err.to_string().contains("翻剧情失败:桥断开"), "err: {err}");
    }

    #[tokio::test]
    async fn advance_story_stops_on_unreadable_change_name_and_respects_cancellation() {
        let cancel = CancellationToken::new();

        let naming = FakeStoryIO::new();
        naming.edit(|s| {
            s.state = Some("ChangeName".to_owned());
            s.text_open = false;
        });
        let outcome = advance_story(&naming, AdvanceStoryOptions::default(), &cancel)
            .await
            .expect("naming outcome");
        match outcome {
            StoryOutcome::Naming { scene, .. } => {
                assert_eq!(scene.name, None);
            }
            other => panic!("expected naming outcome, got {other:?}"),
        }
        assert_eq!(naming.story_calls(), 0);

        let cancelled = CancellationToken::new();
        cancelled.cancel();
        let err = advance_story(&naming, AdvanceStoryOptions::default(), &cancelled)
            .await
            .expect_err("expected cancellation error");
        assert_eq!(err.to_string(), "已取消");
    }
}
