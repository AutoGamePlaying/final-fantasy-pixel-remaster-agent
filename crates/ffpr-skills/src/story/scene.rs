//! A typed reading of the current story scene. Map 0 and title/loading states are never exposed
//! as a playable map. Choices carry the visible question, but this module never selects an answer.
//!
//! Corresponds to TypeScript `src/skills/story/scene.ts` (`docs/game-split.md` §1, §2.2
//! `storyScreen`/`planScene`, and §4).

use ffpr_io::{BattleUnit, Cell, ChoiceWindow, GameIO, Sample, SampleDialog};
use serde::ser::SerializeMap;
use serde::{Serialize, Serializer};
use tokio_util::sync::CancellationToken;

use super::screens::{focused_field_name, read_optional_text_input};
use super::{StoryError, read_pos, read_sample};

/// Visible text inside a dialog window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DialogContent {
    pub speaker: Option<String>,
    pub lines: Vec<String>,
    pub playing: bool,
}

/// Which bridge choice window produced a [`StoryChoice`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ChoiceKind {
    Select,
    Multiple,
}

/// An open dialog choice together with the visible question above it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StoryChoice {
    pub kind: ChoiceKind,
    pub options: Vec<String>,
    /// Zero-based highlighted/default option; `None` when the bridge cannot read it.
    pub default_index: Option<i64>,
    /// The dialog still visible above the choice, including its actual question.
    pub question: Option<DialogContent>,
}

/// Free playable field scene (`kind: "free"`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FreeScene {
    pub state: Option<String>,
    pub map: i64,
    pub cell: Option<Cell>,
}

impl Serialize for FreeScene {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(4))?;
        map.serialize_entry("state", &self.state)?;
        map.serialize_entry("map", &self.map)?;
        map.serialize_entry("kind", "free")?;
        map.serialize_entry("cell", &self.cell)?;
        map.end()
    }
}

/// Open dialog or `FieldHelp` scene (`kind: "dialog"`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DialogScene {
    pub state: Option<String>,
    /// A positive map id; title, loading and map 0 are `None`.
    pub map: Option<i64>,
    pub dialog: DialogContent,
}

impl Serialize for DialogScene {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(4))?;
        map.serialize_entry("state", &self.state)?;
        map.serialize_entry("map", &self.map)?;
        map.serialize_entry("kind", "dialog")?;
        map.serialize_entry("dialog", &self.dialog)?;
        map.end()
    }
}

/// Open choice window scene (`kind: "choice"`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChoiceScene {
    pub state: Option<String>,
    pub map: Option<i64>,
    pub choice: StoryChoice,
}

impl Serialize for ChoiceScene {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(4))?;
        map.serialize_entry("state", &self.state)?;
        map.serialize_entry("map", &self.map)?;
        map.serialize_entry("kind", "choice")?;
        map.serialize_entry("choice", &self.choice)?;
        map.end()
    }
}

/// Active battle scene (`kind: "battle"`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BattleScene {
    pub state: Option<String>,
    pub map: Option<i64>,
    pub boss: bool,
    pub not_escape: bool,
    pub enemies: Vec<BattleUnit>,
}

impl Serialize for BattleScene {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(6))?;
        map.serialize_entry("state", &self.state)?;
        map.serialize_entry("map", &self.map)?;
        map.serialize_entry("kind", "battle")?;
        map.serialize_entry("boss", &self.boss)?;
        map.serialize_entry("notEscape", &self.not_escape)?;
        map.serialize_entry("enemies", &self.enemies)?;
        map.end()
    }
}

/// Open main menu scene (`kind: "menu"`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuScene {
    pub state: Option<String>,
    pub map: Option<i64>,
}

impl Serialize for MenuScene {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(3))?;
        map.serialize_entry("state", &self.state)?;
        map.serialize_entry("map", &self.map)?;
        map.serialize_entry("kind", "menu")?;
        map.end()
    }
}

/// Open shop scene (`kind: "shop"`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShopScene {
    pub state: Option<String>,
    pub map: Option<i64>,
}

impl Serialize for ShopScene {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(3))?;
        map.serialize_entry("state", &self.state)?;
        map.serialize_entry("map", &self.map)?;
        map.serialize_entry("kind", "shop")?;
        map.end()
    }
}

/// Open naming box scene (`kind: "naming"`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamingScene {
    pub state: Option<String>,
    pub map: Option<i64>,
    /// Existing default text; `None` when state is `ChangeName` but no focused field is readable.
    pub name: Option<String>,
}

impl Serialize for NamingScene {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(4))?;
        map.serialize_entry("state", &self.state)?;
        map.serialize_entry("map", &self.map)?;
        map.serialize_entry("kind", "naming")?;
        map.serialize_entry("name", &self.name)?;
        map.end()
    }
}

/// Game-over prompt scene (`kind: "gameover"`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameoverScene {
    pub state: Option<String>,
    pub map: Option<i64>,
}

impl Serialize for GameoverScene {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(3))?;
        map.serialize_entry("state", &self.state)?;
        map.serialize_entry("map", &self.map)?;
        map.serialize_entry("kind", "gameover")?;
        map.end()
    }
}

/// Title screen scene (`kind: "title"`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TitleScene {
    pub state: Option<String>,
    pub map: Option<i64>,
}

impl Serialize for TitleScene {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(3))?;
        map.serialize_entry("state", &self.state)?;
        map.serialize_entry("map", &self.map)?;
        map.serialize_entry("kind", "title")?;
        map.end()
    }
}

/// Transition / cutscene / loading scene (`kind: "loading"`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadingScene {
    pub state: Option<String>,
    pub map: Option<i64>,
    pub scene_name: Option<String>,
}

impl Serialize for LoadingScene {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(4))?;
        map.serialize_entry("state", &self.state)?;
        map.serialize_entry("map", &self.map)?;
        map.serialize_entry("kind", "loading")?;
        map.serialize_entry("sceneName", &self.scene_name)?;
        map.end()
    }
}

/// Classified snapshot of the current story screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoryScene {
    Free(FreeScene),
    Dialog(DialogScene),
    Choice(ChoiceScene),
    Battle(BattleScene),
    Menu(MenuScene),
    Shop(ShopScene),
    Naming(NamingScene),
    Gameover(GameoverScene),
    Title(TitleScene),
    Loading(LoadingScene),
}

impl StoryScene {
    /// Discriminant name matching TypeScript `scene.kind`.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Free(_) => "free",
            Self::Dialog(_) => "dialog",
            Self::Choice(_) => "choice",
            Self::Battle(_) => "battle",
            Self::Menu(_) => "menu",
            Self::Shop(_) => "shop",
            Self::Naming(_) => "naming",
            Self::Gameover(_) => "gameover",
            Self::Title(_) => "title",
            Self::Loading(_) => "loading",
        }
    }

    /// Main-game state name reported with this scene.
    pub fn state(&self) -> Option<&str> {
        match self {
            Self::Free(scene) => scene.state.as_deref(),
            Self::Dialog(scene) => scene.state.as_deref(),
            Self::Choice(scene) => scene.state.as_deref(),
            Self::Battle(scene) => scene.state.as_deref(),
            Self::Menu(scene) => scene.state.as_deref(),
            Self::Shop(scene) => scene.state.as_deref(),
            Self::Naming(scene) => scene.state.as_deref(),
            Self::Gameover(scene) => scene.state.as_deref(),
            Self::Title(scene) => scene.state.as_deref(),
            Self::Loading(scene) => scene.state.as_deref(),
        }
    }

    /// Positive map id; `None` at title, loading, or map 0.
    pub fn map(&self) -> Option<i64> {
        match self {
            Self::Free(scene) => Some(scene.map),
            Self::Dialog(scene) => scene.map,
            Self::Choice(scene) => scene.map,
            Self::Battle(scene) => scene.map,
            Self::Menu(scene) => scene.map,
            Self::Shop(scene) => scene.map,
            Self::Naming(scene) => scene.map,
            Self::Gameover(scene) => scene.map,
            Self::Title(scene) => scene.map,
            Self::Loading(scene) => scene.map,
        }
    }
}

impl Serialize for StoryScene {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Free(scene) => scene.serialize(serializer),
            Self::Dialog(scene) => scene.serialize(serializer),
            Self::Choice(scene) => scene.serialize(serializer),
            Self::Battle(scene) => scene.serialize(serializer),
            Self::Menu(scene) => scene.serialize(serializer),
            Self::Shop(scene) => scene.serialize(serializer),
            Self::Naming(scene) => scene.serialize(serializer),
            Self::Gameover(scene) => scene.serialize(serializer),
            Self::Title(scene) => scene.serialize(serializer),
            Self::Loading(scene) => scene.serialize(serializer),
        }
    }
}

impl From<FreeScene> for StoryScene {
    fn from(scene: FreeScene) -> Self {
        Self::Free(scene)
    }
}

impl From<DialogScene> for StoryScene {
    fn from(scene: DialogScene) -> Self {
        Self::Dialog(scene)
    }
}

impl From<ChoiceScene> for StoryScene {
    fn from(scene: ChoiceScene) -> Self {
        Self::Choice(scene)
    }
}

impl From<BattleScene> for StoryScene {
    fn from(scene: BattleScene) -> Self {
        Self::Battle(scene)
    }
}

impl From<MenuScene> for StoryScene {
    fn from(scene: MenuScene) -> Self {
        Self::Menu(scene)
    }
}

impl From<ShopScene> for StoryScene {
    fn from(scene: ShopScene) -> Self {
        Self::Shop(scene)
    }
}

impl From<NamingScene> for StoryScene {
    fn from(scene: NamingScene) -> Self {
        Self::Naming(scene)
    }
}

impl From<GameoverScene> for StoryScene {
    fn from(scene: GameoverScene) -> Self {
        Self::Gameover(scene)
    }
}

impl From<TitleScene> for StoryScene {
    fn from(scene: TitleScene) -> Self {
        Self::Title(scene)
    }
}

impl From<LoadingScene> for StoryScene {
    fn from(scene: LoadingScene) -> Self {
        Self::Loading(scene)
    }
}

/// Extracts visible dialog content when the dialog box is open or currently typing.
pub fn dialog_content(dialog: Option<&SampleDialog>) -> Option<DialogContent> {
    let dialog = dialog?;
    if !dialog.open && !dialog.playing {
        return None;
    }
    Some(DialogContent {
        speaker: dialog.speaker.clone(),
        lines: dialog
            .lines
            .iter()
            .filter(|line| !line.trim().is_empty())
            .cloned()
            .collect(),
        playing: dialog.playing,
    })
}

/// Extracts the open choice window (checking `select` before `multiple`) from a sample snapshot.
pub fn choice_from_sample(sample: &Sample) -> Option<StoryChoice> {
    let windows: [(ChoiceKind, Option<&ChoiceWindow>); 2] = [
        (
            ChoiceKind::Select,
            sample
                .choice
                .as_ref()
                .and_then(|choice| choice.select.as_ref()),
        ),
        (
            ChoiceKind::Multiple,
            sample
                .choice
                .as_ref()
                .and_then(|choice| choice.multiple.as_ref()),
        ),
    ];
    for (kind, window) in windows {
        let Some(window) = window else {
            continue;
        };
        if !window.open {
            continue;
        }
        let options = if !window.options.is_empty() {
            window.options.clone()
        } else {
            window.labels.clone()
        };
        return Some(StoryChoice {
            kind,
            options,
            default_index: window.cursor,
            question: dialog_content(sample.dialog.as_ref()),
        });
    }
    None
}

/// Reads position, snapshot, and naming focus without retaining any scene state between calls.
pub async fn read_scene(
    io: &dyn GameIO,
    cancel: &CancellationToken,
) -> Result<StoryScene, StoryError> {
    let (pos, sample, input) = tokio::try_join!(
        read_pos(io, cancel),
        read_sample(io, cancel),
        read_optional_text_input(io, cancel),
    )?;
    let state = pos
        .state
        .or_else(|| sample.scene.as_ref().and_then(|scene| scene.state.clone()));
    // 11-09 (task 78): Title has map 0 and no playable scene; never report it as a field map.
    let map = pos.map.filter(|&id| id > 0);
    if sample
        .gameover
        .as_ref()
        .is_some_and(|gameover| gameover.open)
    {
        return Ok(StoryScene::Gameover(GameoverScene { state, map }));
    }
    if sample
        .scene
        .as_ref()
        .and_then(|scene| scene.name.as_deref())
        == Some("Title")
        || matches!(state.as_deref(), Some("Title" | "GotoTitle"))
    {
        return Ok(StoryScene::Title(TitleScene { state, map }));
    }
    let focused = input
        .as_ref()
        .filter(|text_input| text_input.open)
        .and_then(|text_input| text_input.fields.iter().find(|field| field.focused));
    if focused.is_some() || state.as_deref() == Some("ChangeName") {
        let name = focused.map(|field| focused_field_name(field).to_owned());
        return Ok(StoryScene::Naming(NamingScene { state, map, name }));
    }
    if let Some(choice) = choice_from_sample(&sample) {
        return Ok(StoryScene::Choice(ChoiceScene { state, map, choice }));
    }
    let battle = sample.battle.as_ref();
    if pos.battle
        || state.as_deref() == Some("Battle")
        || battle.is_some_and(|b| b.active)
        || battle.and_then(|b| b.boss) == Some(true)
        || battle
            .and_then(|b| b.enemies.as_ref())
            .is_some_and(|enemies| !enemies.is_empty())
    {
        return Ok(StoryScene::Battle(BattleScene {
            state,
            map,
            boss: battle.and_then(|b| b.boss) == Some(true),
            not_escape: battle.and_then(|b| b.not_escape) != Some(false),
            enemies: battle.and_then(|b| b.enemies.clone()).unwrap_or_default(),
        }));
    }
    if state.as_deref() == Some("Shop") {
        return Ok(StoryScene::Shop(ShopScene { state, map }));
    }
    if state.as_deref() == Some("Menu") {
        return Ok(StoryScene::Menu(MenuScene { state, map }));
    }
    let dialog = dialog_content(sample.dialog.as_ref());
    if dialog.is_some() || matches!(state.as_deref(), Some("Message" | "FieldHelp")) {
        return Ok(StoryScene::Dialog(DialogScene {
            state,
            map,
            dialog: dialog.unwrap_or(DialogContent {
                speaker: None,
                lines: Vec::new(),
                playing: false,
            }),
        }));
    }
    if state.as_deref() == Some("Player")
        && let Some(map_id) = map
    {
        let cell = pos
            .cell
            .or_else(|| sample.field.as_ref().and_then(|field| field.cell));
        return Ok(StoryScene::Free(FreeScene {
            state,
            map: map_id,
            cell,
        }));
    }
    Ok(StoryScene::Loading(LoadingScene {
        state,
        map,
        scene_name: sample.scene.and_then(|scene| scene.name),
    }))
}

#[cfg(test)]
mod tests {
    use tokio_util::sync::CancellationToken;

    use super::{FreeScene, LoadingScene, StoryScene, TitleScene, read_scene};
    use crate::testing::story::{FakeStoryEnemy, FakeStoryIO};

    #[tokio::test]
    async fn read_scene_reports_a_playable_field_with_its_real_map_and_cell() {
        let world = FakeStoryIO::new();
        let cancel = CancellationToken::new();
        let scene = read_scene(&world, &cancel).await.expect("read_scene");
        assert_eq!(
            scene,
            StoryScene::Free(FreeScene {
                state: Some("Player".to_owned()),
                map: 3,
                cell: Some([2, 4]),
            })
        );
        assert_eq!(
            serde_json::to_string(&scene).expect("serialize free scene"),
            r#"{"state":"Player","map":3,"kind":"free","cell":[2,4]}"#
        );
    }

    #[tokio::test]
    async fn read_scene_never_treats_title_or_map_zero_as_a_playable_map() {
        let cancel = CancellationToken::new();

        let title = FakeStoryIO::new();
        title.edit(|s| {
            s.state = Some("GotoTitle".to_owned());
            s.map = Some(0);
            s.scene_name = Some("Title".to_owned());
        });
        let title_scene = read_scene(&title, &cancel).await.expect("title scene");
        assert_eq!(
            title_scene,
            StoryScene::Title(TitleScene {
                state: Some("GotoTitle".to_owned()),
                map: None,
            })
        );
        assert_eq!(
            serde_json::to_string(&title_scene).expect("serialize title scene"),
            r#"{"state":"GotoTitle","map":null,"kind":"title"}"#
        );

        let loading = FakeStoryIO::new();
        loading.edit(|s| {
            s.state = Some("Init".to_owned());
            s.map = Some(0);
            s.scene_name = None;
        });
        let loading_scene = read_scene(&loading, &cancel).await.expect("loading scene");
        assert_eq!(
            loading_scene,
            StoryScene::Loading(LoadingScene {
                state: Some("Init".to_owned()),
                map: None,
                scene_name: None,
            })
        );
        assert_eq!(
            serde_json::to_string(&loading_scene).expect("serialize loading scene"),
            r#"{"state":"Init","map":null,"kind":"loading","sceneName":null}"#
        );
    }

    #[tokio::test]
    async fn read_scene_distinguishes_dialog_choice_battle_menu_shop_and_naming() {
        let world = FakeStoryIO::new();
        let cancel = CancellationToken::new();

        world.edit(|s| {
            s.state = Some("Message".to_owned());
            s.dialog_open = true;
            s.speaker = Some("说话人甲".to_owned());
            s.lines = vec!["台词一".to_owned()];
        });
        let dialog = read_scene(&world, &cancel).await.expect("dialog scene");
        match dialog {
            StoryScene::Dialog(scene) => {
                assert_eq!(scene.dialog.lines, vec!["台词一".to_owned()]);
            }
            other => panic!("expected dialog scene, got {other:?}"),
        }

        world.edit(|s| {
            s.choice_open = true;
            s.options = vec!["选项甲".to_owned(), "选项乙".to_owned()];
            s.cursor = Some(1);
        });
        let choice = read_scene(&world, &cancel).await.expect("choice scene");
        match choice {
            StoryScene::Choice(scene) => {
                assert_eq!(scene.choice.default_index, Some(1));
                assert_eq!(
                    scene.choice.question.map(|q| q.lines),
                    Some(vec!["台词一".to_owned()])
                );
            }
            other => panic!("expected choice scene, got {other:?}"),
        }

        world.edit(|s| {
            s.choice_open = false;
            s.dialog_open = false;
            s.state = Some("Battle".to_owned());
            s.battle_active = true;
            s.boss = true;
            s.enemies = vec![FakeStoryEnemy::with_boss("敌人甲", true)];
        });
        let battle = read_scene(&world, &cancel).await.expect("battle scene");
        match battle {
            StoryScene::Battle(scene) => {
                assert!(scene.boss);
                assert_eq!(
                    scene.enemies.first().and_then(|e| e.name.as_deref()),
                    Some("敌人甲")
                );
            }
            other => panic!("expected battle scene, got {other:?}"),
        }

        world.edit(|s| {
            s.battle_active = false;
            s.boss = false;
            s.enemies.clear();
            s.state = Some("Menu".to_owned());
        });
        assert_eq!(
            read_scene(&world, &cancel).await.expect("menu").kind(),
            "menu"
        );

        world.edit(|s| {
            s.state = Some("Shop".to_owned());
        });
        assert_eq!(
            read_scene(&world, &cancel).await.expect("shop").kind(),
            "shop"
        );

        world.edit(|s| {
            s.state = Some("Event".to_owned());
            s.text_open = true;
            s.text_text = Some("角色甲".to_owned());
        });
        let naming = read_scene(&world, &cancel).await.expect("naming scene");
        match naming {
            StoryScene::Naming(scene) => {
                assert_eq!(scene.name.as_deref(), Some("角色甲"));
            }
            other => panic!("expected naming scene, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn read_scene_reports_game_over_before_an_event_cutscene() {
        let world = FakeStoryIO::new();
        let cancel = CancellationToken::new();
        world.edit(|s| {
            s.state = Some("Event".to_owned());
            s.gameover_open = true;
        });
        assert_eq!(
            read_scene(&world, &cancel)
                .await
                .expect("gameover scene")
                .kind(),
            "gameover"
        );
    }
}
