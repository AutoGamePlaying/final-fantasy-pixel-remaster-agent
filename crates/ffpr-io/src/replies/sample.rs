//! `query("sample")` and its `send("pos")` sibling: one whole game snapshot (`bridge/README.md`
//! `记录格式` sample). Each section is read on its own by the bridge, so one broken read can
//! leave a section `None` while the others stay usable. A failed section is written as
//! `{"error": "..."}`; it is treated as an unreadable section (`None`, or empty `Vec` for the
//! party) and the message is kept in `Sample.errors`, not turned into an empty object. The fields
//! below are the ones the old engine actually read (`game.ts`, `skills/*`, the overview panel).
//!
//! Corresponds to TypeScript `src/io/replies/sample.ts`.

use std::collections::BTreeMap;

use serde::Serialize;
use serde_json::Value;

use super::common::{
    Cell, ReplyError, boolean_or_false, boolean_or_null, cell_or_null, int_or_null, is_reply,
    list_or_empty, list_or_null, name_or_null, number_or_null, record_or_null, reply_member,
    string_or_null, strings_or_empty,
};
use super::gameover::{Gameover, parse_gameover_value};
use super::timer::{GameTimer, parse_timer};

/// Current Unity scene and main-game state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Scene {
    /// Unity scene name (`"Title"`, the field scene ...).
    pub name: Option<String>,
    /// Main-game state (`Player`, `Event`, `Battle`, `Menu` ...); `None` outside the main game.
    pub state: Option<String>,
}

/// User-data counters and location fields from `sample.user`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SampleUser {
    /// Current map id (`CurrentMapId`).
    pub map_id: Option<i64>,
    /// The game's GpsAreaId at the player (`17` in Tycoon Castle); use this for maps/treasures.
    pub area_id: Option<i64>,
    /// The area's message key (`CurrentArea`, e.g. `"MSG_MAP_NAME_18"`), not a numeric area id.
    /// `None` when the game has no current area. 11-24 live: this was wrongly narrowed as a number.
    pub area: Option<String>,
    /// `CurrentAreaType`: `0` on the world map, `1` elsewhere.
    pub area_type: Option<i64>,
    /// The area's display text.
    pub area_text: Option<String>,
    /// The finer location text inside the area.
    pub location_text: Option<String>,
    /// Gil held now (`OwendGil`).
    pub gil: Option<i64>,
    /// FF5 win count.
    pub wins: Option<i64>,
    /// Number of escapes.
    pub escapes: Option<i64>,
    /// Chests opened in this save.
    pub chests: Option<i64>,
    /// `SaveCompleteCount`: how many times this save has been written.
    pub saves: Option<i64>,
}

/// Field-player position and movement state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SampleField {
    /// Player cell (`x` right, `y` down); `None` when the bridge cannot convert the position.
    pub cell: Option<Cell>,
    /// The player's movement state name (`Walk`, `Ship`, `Airship`, ...).
    pub move_state: Option<String>,
}

/// One learned ability on a party member.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PartyAbility {
    /// The ability's display name as the game writes it.
    pub name: Option<String>,
    /// Ability type id (magic school / command kind).
    #[serde(rename = "type")]
    pub r#type: Option<i64>,
    /// MP cost (`Ability.UseValue`).
    pub mp: Option<i64>,
}

/// One party member row from `sample.party`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PartyMember {
    /// Character id.
    pub id: Option<i64>,
    pub name: Option<String>,
    /// Current job id.
    pub job: Option<i64>,
    /// Current job's display name.
    pub job_name: Option<String>,
    /// Confirmed character level.
    pub lv: Option<i64>,
    /// Current HP; `None` when unreadable (never silently `0`, which would mean dead).
    pub hp: Option<i64>,
    pub max_hp: Option<i64>,
    pub mp: Option<i64>,
    pub max_mp: Option<i64>,
    /// Current status names (`毒` poison, `石化` petrify, ...); empty when there are none.
    pub status: Vec<String>,
    /// Learned abilities, in the game's order. `None` when the bridge could not read the list; an
    /// empty `Vec` means it read the list and the character has learned nothing. Callers never
    /// assume a spell from a `None` list; healing only uses spells that are actually here.
    pub abilities: Option<Vec<PartyAbility>>,
}

/// Dialog box state from `sample.dialog`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SampleDialog {
    pub open: bool,
    /// True while the game is typing a page.
    pub playing: bool,
    /// Speaker name; `None` when the box has none.
    pub speaker: Option<String>,
    /// The lines currently shown, one per drawn line.
    pub lines: Vec<String>,
}

/// One choice prompt window (`select` or `multiple`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChoiceWindow {
    pub open: bool,
    /// Option texts from the message list; empty for a system yes/no prompt.
    pub options: Vec<String>,
    /// Labels drawn on screen (fallback when `options` is empty).
    pub labels: Vec<String>,
    /// Highlighted option, counted from the top; `None` when the cursor cannot be read.
    pub cursor: Option<i64>,
}

/// Both choice windows from `sample.choice`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SampleChoice {
    /// The two-option window (`select`).
    pub select: Option<ChoiceWindow>,
    /// The multi-option window (`multiple`).
    pub multiple: Option<ChoiceWindow>,
}

/// A player or enemy combatant row shared by `sample.battle` and `battlemenu`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BattleUnit {
    pub name: Option<String>,
    /// Monster id for an enemy, character id for a player.
    pub id: Option<i64>,
    /// Bestiary number; enemies only.
    pub book: Option<i64>,
    pub hp: Option<i64>,
    pub max_hp: Option<i64>,
    pub mp: Option<i64>,
    /// Status names (`毒` poison, `石化` petrify, ...); empty when none.
    pub status: Vec<String>,
    /// Enemy only: the master's boss flag.
    pub boss: bool,
}

/// Battle snapshot from `sample.battle`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SampleBattle {
    /// True while a battle is running.
    pub active: bool,
    /// The running battle's `MonsterParty.Id` (encounter group); `None` when the bridge omitted it.
    pub group_id: Option<i64>,
    /// The story event that started this battle; `Some(None)` (`null` in JSON) for a random
    /// encounter, `None` (omitted from JSON) when the bridge does not report it (which is not the
    /// same as "random").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event_id: Option<Option<String>>,
    /// FF4–FF6 ATB mode as `wait` / `active`; `None` for turn-based games.
    pub atb: Option<String>,
    /// `None` when the list could not be read; empty `Vec` means the game has no such rows.
    pub enemies: Option<Vec<BattleUnit>>,
    /// `None` when the list could not be read; empty `Vec` means the game has no such rows.
    pub players: Option<Vec<BattleUnit>>,
    /// The game's `MonsterParty.NotEscape`; `None` when the flag could not be read.
    pub not_escape: Option<bool>,
    /// True when any enemy has the master's boss flag; `None` when it could not be read.
    pub boss: Option<bool>,
}

/// The sections that the bridge reads independently and can fail one at a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SampleSection {
    Scene,
    User,
    Field,
    Party,
    Dialog,
    Choice,
    Battle,
    Timer,
    Gameover,
}

/// Full game snapshot returned by `query("sample")`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Sample {
    pub scene: Option<Scene>,
    pub user: Option<SampleUser>,
    pub field: Option<SampleField>,
    /// Empty when the party section failed or the party is empty; see `errors`.
    pub party: Vec<PartyMember>,
    pub dialog: Option<SampleDialog>,
    pub choice: Option<SampleChoice>,
    pub battle: Option<SampleBattle>,
    pub timer: Option<GameTimer>,
    pub gameover: Option<Gameover>,
    /// The bridge's `{error}` text per failed section, so a log can name the failed read.
    pub errors: BTreeMap<SampleSection, String>,
}

const ACTION: &str = "查快照";

/// Parses a `query("sample")` reply.
pub fn parse_sample(reply: &Value) -> Result<Sample, ReplyError> {
    let member = reply_member(reply, "sample", ACTION)?;
    let body = record_or_null(member, "sample", ACTION)?;
    let mut errors = BTreeMap::new();
    let Some(body) = body else {
        return Ok(Sample {
            scene: None,
            user: None,
            field: None,
            party: Vec::new(),
            dialog: None,
            choice: None,
            battle: None,
            timer: None,
            gameover: None,
            errors,
        });
    };
    let scene = parse_section(
        SampleSection::Scene,
        body.get("scene"),
        parse_scene,
        &mut errors,
    )?;
    let user = parse_section(
        SampleSection::User,
        body.get("user"),
        parse_user,
        &mut errors,
    )?;
    let field = parse_section(
        SampleSection::Field,
        body.get("field"),
        parse_field,
        &mut errors,
    )?;
    let party = parse_section(
        SampleSection::Party,
        body.get("party"),
        |value| parse_party(value).map(Some),
        &mut errors,
    )?
    .unwrap_or_default();
    let dialog = parse_section(
        SampleSection::Dialog,
        body.get("dialog"),
        parse_dialog,
        &mut errors,
    )?;
    let choice = parse_section(
        SampleSection::Choice,
        body.get("choice"),
        parse_choice,
        &mut errors,
    )?;
    let battle = parse_section(
        SampleSection::Battle,
        body.get("battle"),
        parse_battle,
        &mut errors,
    )?;
    let timer = parse_section(
        SampleSection::Timer,
        body.get("timer"),
        |value| parse_timer(value, "sample.timer", ACTION),
        &mut errors,
    )?;
    let gameover = parse_section(
        SampleSection::Gameover,
        body.get("gameover"),
        |value| parse_gameover_value(value, "sample.gameover", ACTION),
        &mut errors,
    )?;
    Ok(Sample {
        scene,
        user,
        field,
        party,
        dialog,
        choice,
        battle,
        timer,
        gameover,
        errors,
    })
}

/// A failed section's `{"error": "..."}` text; `None` when the section has no error key.
fn section_error(value: Option<&Value>) -> Result<Option<String>, ReplyError> {
    let Some(raw) = value else {
        return Ok(None);
    };
    if !is_reply(raw) {
        return Ok(None);
    }
    let Some(map) = raw.as_object() else {
        return Ok(None);
    };
    match map.get("error") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(ReplyError::new(format!(
            "{ACTION}失败:分节的 error 不是字符串"
        ))),
    }
}

fn parse_section<T, F>(
    section: SampleSection,
    value: Option<&Value>,
    parse: F,
    errors: &mut BTreeMap<SampleSection, String>,
) -> Result<Option<T>, ReplyError>
where
    F: FnOnce(Option<&Value>) -> Result<Option<T>, ReplyError>,
{
    if let Some(error) = section_error(value)? {
        errors.insert(section, error);
        return Ok(None);
    }
    parse(value)
}

fn parse_party(value: Option<&Value>) -> Result<Vec<PartyMember>, ReplyError> {
    let items = list_or_empty(value, "sample.party", ACTION)?;
    let mut out = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        out.push(parse_party_member(item, &format!("sample.party[{index}]"))?);
    }
    Ok(out)
}

fn parse_scene(value: Option<&Value>) -> Result<Option<Scene>, ReplyError> {
    let Some(body) = record_or_null(value, "sample.scene", ACTION)? else {
        return Ok(None);
    };
    Ok(Some(Scene {
        name: name_or_null(body.get("name"), "sample.scene.name", ACTION)?,
        state: string_or_null(body.get("state"), "sample.scene.state", ACTION)?,
    }))
}

fn parse_user(value: Option<&Value>) -> Result<Option<SampleUser>, ReplyError> {
    let Some(body) = record_or_null(value, "sample.user", ACTION)? else {
        return Ok(None);
    };
    Ok(Some(SampleUser {
        map_id: int_or_null(body.get("mapId"), "sample.user.mapId", ACTION)?,
        area_id: int_or_null(body.get("areaId"), "sample.user.areaId", ACTION)?,
        area: string_or_null(body.get("area"), "sample.user.area", ACTION)?,
        area_type: int_or_null(body.get("areaType"), "sample.user.areaType", ACTION)?,
        area_text: name_or_null(body.get("areaText"), "sample.user.areaText", ACTION)?,
        location_text: name_or_null(body.get("locationText"), "sample.user.locationText", ACTION)?,
        gil: int_or_null(body.get("gil"), "sample.user.gil", ACTION)?,
        wins: int_or_null(body.get("wins"), "sample.user.wins", ACTION)?,
        escapes: int_or_null(body.get("escapes"), "sample.user.escapes", ACTION)?,
        chests: int_or_null(body.get("chests"), "sample.user.chests", ACTION)?,
        saves: int_or_null(body.get("saves"), "sample.user.saves", ACTION)?,
    }))
}

fn parse_field(value: Option<&Value>) -> Result<Option<SampleField>, ReplyError> {
    let Some(body) = record_or_null(value, "sample.field", ACTION)? else {
        return Ok(None);
    };
    Ok(Some(SampleField {
        cell: cell_or_null(body.get("cell"), "sample.field.cell", ACTION)?,
        move_state: string_or_null(body.get("moveState"), "sample.field.moveState", ACTION)?,
    }))
}

fn parse_party_member(value: &Value, path: &str) -> Result<PartyMember, ReplyError> {
    let Some(body) = record_or_null(Some(value), path, ACTION)? else {
        return Err(ReplyError::new(format!("{ACTION}失败:{path} 不是对象")));
    };
    let abilities = match body.get("abilities") {
        None | Some(Value::Null) => None,
        other => {
            let rows = list_or_empty(other, &format!("{path}.abilities"), ACTION)?;
            let mut parsed = Vec::with_capacity(rows.len());
            for (index, item) in rows.iter().enumerate() {
                parsed.push(parse_ability(item, &format!("{path}.abilities[{index}]"))?);
            }
            Some(parsed)
        }
    };
    Ok(PartyMember {
        id: int_or_null(body.get("id"), &format!("{path}.id"), ACTION)?,
        name: name_or_null(body.get("name"), &format!("{path}.name"), ACTION)?,
        job: int_or_null(body.get("job"), &format!("{path}.job"), ACTION)?,
        job_name: name_or_null(body.get("jobName"), &format!("{path}.jobName"), ACTION)?,
        lv: int_or_null(body.get("lv"), &format!("{path}.lv"), ACTION)?,
        hp: int_or_null(body.get("hp"), &format!("{path}.hp"), ACTION)?,
        max_hp: int_or_null(body.get("maxHp"), &format!("{path}.maxHp"), ACTION)?,
        mp: int_or_null(body.get("mp"), &format!("{path}.mp"), ACTION)?,
        max_mp: int_or_null(body.get("maxMp"), &format!("{path}.maxMp"), ACTION)?,
        status: strings_or_empty(body.get("status"), &format!("{path}.status"), ACTION)?,
        abilities,
    })
}

fn parse_ability(value: &Value, path: &str) -> Result<PartyAbility, ReplyError> {
    let Some(body) = record_or_null(Some(value), path, ACTION)? else {
        return Err(ReplyError::new(format!("{ACTION}失败:{path} 不是对象")));
    };
    Ok(PartyAbility {
        name: name_or_null(body.get("name"), &format!("{path}.name"), ACTION)?,
        r#type: int_or_null(body.get("type"), &format!("{path}.type"), ACTION)?,
        mp: int_or_null(body.get("mp"), &format!("{path}.mp"), ACTION)?,
    })
}

fn parse_dialog(value: Option<&Value>) -> Result<Option<SampleDialog>, ReplyError> {
    let Some(body) = record_or_null(value, "sample.dialog", ACTION)? else {
        return Ok(None);
    };
    Ok(Some(SampleDialog {
        open: boolean_or_false(body.get("open"), "sample.dialog.open", ACTION)?,
        playing: boolean_or_false(body.get("playing"), "sample.dialog.playing", ACTION)?,
        speaker: name_or_null(body.get("speaker"), "sample.dialog.speaker", ACTION)?,
        lines: strings_or_empty(body.get("lines"), "sample.dialog.lines", ACTION)?,
    }))
}

fn parse_choice(value: Option<&Value>) -> Result<Option<SampleChoice>, ReplyError> {
    let Some(body) = record_or_null(value, "sample.choice", ACTION)? else {
        return Ok(None);
    };
    Ok(Some(SampleChoice {
        select: parse_choice_window(body.get("select"), "sample.choice.select")?,
        multiple: parse_choice_window(body.get("multiple"), "sample.choice.multiple")?,
    }))
}

fn parse_choice_window(
    value: Option<&Value>,
    path: &str,
) -> Result<Option<ChoiceWindow>, ReplyError> {
    let Some(body) = record_or_null(value, path, ACTION)? else {
        return Ok(None);
    };
    Ok(Some(ChoiceWindow {
        open: boolean_or_false(body.get("open"), &format!("{path}.open"), ACTION)?,
        options: strings_or_empty(body.get("options"), &format!("{path}.options"), ACTION)?,
        labels: strings_or_empty(body.get("labels"), &format!("{path}.labels"), ACTION)?,
        cursor: int_or_null(body.get("cursor"), &format!("{path}.cursor"), ACTION)?,
    }))
}

fn parse_battle(value: Option<&Value>) -> Result<Option<SampleBattle>, ReplyError> {
    let Some(body) = record_or_null(value, "sample.battle", ACTION)? else {
        return Ok(None);
    };
    let event_id = match body.get("eventId") {
        None => None,
        Some(raw) => Some(string_or_null(Some(raw), "sample.battle.eventId", ACTION)?),
    };
    Ok(Some(SampleBattle {
        active: boolean_or_false(body.get("active"), "sample.battle.active", ACTION)?,
        group_id: int_or_null(body.get("party"), "sample.battle.party", ACTION)?,
        event_id,
        atb: string_or_null(body.get("atb"), "sample.battle.atb", ACTION)?,
        enemies: parse_units(body.get("enemies"), "sample.battle.enemies")?,
        players: parse_units(body.get("players"), "sample.battle.players")?,
        not_escape: boolean_or_null(body.get("notEscape"), "sample.battle.notEscape", ACTION)?,
        boss: boolean_or_null(body.get("boss"), "sample.battle.boss", ACTION)?,
    }))
}

fn parse_units(value: Option<&Value>, path: &str) -> Result<Option<Vec<BattleUnit>>, ReplyError> {
    let Some(rows) = list_or_null(value, path, ACTION)? else {
        return Ok(None);
    };
    let mut units = Vec::with_capacity(rows.len());
    for (index, item) in rows.iter().enumerate() {
        let item_path = format!("{path}[{index}]");
        let Some(body) = record_or_null(Some(item), &item_path, ACTION)? else {
            return Err(ReplyError::new(format!(
                "{ACTION}失败:{item_path} 不是对象"
            )));
        };
        // 11-24 live: the bridge sends the monster master's Boss column (an int, e.g. 1), not a
        // boolean (bridge/src/GameState.Battle.cs `o["boss"] = monster?.Boss`); non-zero is a boss.
        let boss = match body.get("boss") {
            Some(Value::Bool(flag)) => *flag,
            other => {
                number_or_null(other, &format!("{item_path}.boss"), ACTION)?.unwrap_or(0.0) != 0.0
            }
        };
        units.push(BattleUnit {
            name: name_or_null(body.get("name"), &format!("{item_path}.name"), ACTION)?,
            id: int_or_null(body.get("id"), &format!("{item_path}.id"), ACTION)?,
            book: int_or_null(body.get("book"), &format!("{item_path}.book"), ACTION)?,
            hp: int_or_null(body.get("hp"), &format!("{item_path}.hp"), ACTION)?,
            max_hp: int_or_null(body.get("maxHp"), &format!("{item_path}.maxHp"), ACTION)?,
            mp: int_or_null(body.get("mp"), &format!("{item_path}.mp"), ACTION)?,
            status: strings_or_empty(body.get("status"), &format!("{item_path}.status"), ACTION)?,
            boss,
        });
    }
    Ok(Some(units))
}
