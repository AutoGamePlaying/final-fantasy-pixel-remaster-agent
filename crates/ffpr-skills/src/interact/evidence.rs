//! Action evidence for interactions (`docs/game-split.md` §2.3 `planEntitySnapshot`,
//! `planActionSnapshot`, `planEntityChanges`, `planNearbyInteractives`, `planActionEffects`,
//! `planChestAlreadyOpen/planChestAt/planChestOpened`, §4 `skills/interact/evidence`). Before and
//! after an action this reads live entities, the whole treasure flag table, the bag, position and
//! the story scene, then returns a structured change list. A read that failed is `None` in the
//! snapshot and a diagnostic in `issues`; it never becomes "nothing changed".
//!
//! Corresponds to TypeScript `src/skills/interact/evidence.ts`.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashSet};

use ffpr_data::{Cell, OrderedMap, cell_key};
use ffpr_io::{GameEntity, GameIO, Point, create_game_client};
use tokio_util::sync::CancellationToken;

use crate::progress::{TreasureFlagRead, read_treasure_flags};
use crate::story::{BattleScene, ChoiceScene, DialogScene, StoryScene, read_scene};

use super::types::{
    ActionSnapshot, ChestState, ChestStateKind, ChestStateSource, EntityChangeKind,
    EvidenceContext, EvidenceEffect, InteractionKind, InteractionTarget, NearbyInteractive,
    SnapshotEntity, SnapshotPosition,
};

const ENTITY_QUERY_MAX: u64 = 600;
const DEFAULT_EVIDENCE_DISTANCE: i64 = 3;

fn same_cell(left: Option<Cell>, right: Option<Cell>) -> bool {
    matches!((left, right), (Some(l), Some(r)) if l == r)
}

fn cell_text(cell: Option<Cell>) -> String {
    match cell {
        None => "读不到格子".to_owned(),
        Some([x, y]) => format!("({x}, {y})"),
    }
}

fn manhattan(left: Cell, right: Cell) -> i64 {
    (left[0] - right[0]).abs() + (left[1] - right[1]).abs()
}

fn cmp_utf16(left: &str, right: &str) -> Ordering {
    left.encode_utf16().cmp(right.encode_utf16())
}

fn is_js_blank(text: &str) -> bool {
    text.trim_matches(|ch: char| ch.is_whitespace() || ch == '\u{FEFF}')
        .is_empty()
}

fn strip_property_suffix(text: &str) -> &str {
    text.strip_suffix("Property").unwrap_or(text)
}

async fn position_snapshot(
    io: &dyn GameIO,
    issues: &mut Vec<String>,
    cancel: &CancellationToken,
) -> Option<SnapshotPosition> {
    match create_game_client(io, cancel).pos().await {
        Ok(position) => Some(SnapshotPosition {
            map: position.map,
            cell: position.cell,
            state: position.state,
            dir: position.dir,
            dialog: position.dialog,
            battle: position.battle,
        }),
        Err(error) => {
            issues.push(format!("读位置失败:{error}"));
            None
        }
    }
}

fn entity_key(entity: &GameEntity, index: usize) -> String {
    if let Some(id) = entity.id {
        return format!("id:{id}");
    }
    let kind = entity
        .kind
        .as_deref()
        .or(entity.class.as_deref())
        .unwrap_or("?");
    let name = entity.name.as_deref().unwrap_or("?");
    let cell = entity
        .cell
        .map_or_else(|| "?".to_owned(), |[x, y]| cell_key(x, y));
    format!("{kind}|{name}|{cell}|{index}")
}

fn entity_snapshot(entity: &GameEntity, index: usize) -> SnapshotEntity {
    SnapshotEntity {
        key: entity_key(entity, index),
        id: entity.id,
        kind: entity.kind.clone().or_else(|| entity.class.clone()),
        name: entity.name.clone(),
        cell: entity.cell,
        // Only an explicit false hides an entity; null (unreadable) is not evidence of an open chest.
        active: entity.active != Some(false),
        opened: entity.opened,
        script: entity.script,
        is_already_hit: entity.is_already_hit,
        pos: entity.pos,
    }
}

fn entity_map(entities: &[GameEntity]) -> OrderedMap<String, SnapshotEntity> {
    let mut out = OrderedMap::new();
    for (index, entity) in entities.iter().enumerate() {
        let snapshot = entity_snapshot(entity, index);
        if out.contains_key(&snapshot.key) {
            continue;
        }
        let key = snapshot.key.clone();
        out.insert(key, snapshot);
    }
    out
}

async fn entity_snapshots(
    io: &dyn GameIO,
    issues: &mut Vec<String>,
    cancel: &CancellationToken,
) -> Option<OrderedMap<String, SnapshotEntity>> {
    match create_game_client(io, cancel)
        .entities("All", Some(ENTITY_QUERY_MAX))
        .await
    {
        Ok(reply) => Some(entity_map(&reply.entities)),
        Err(error) => {
            issues.push(format!("读实体失败:{error}"));
            None
        }
    }
}

async fn item_snapshot(
    io: &dyn GameIO,
    issues: &mut Vec<String>,
    cancel: &CancellationToken,
) -> Option<OrderedMap<String, i64>> {
    match create_game_client(io, cancel).items().await {
        Ok(bag) => {
            let mut out = OrderedMap::new();
            let rows = bag.normal.into_iter().chain(bag.important);
            for (index, row) in rows.enumerate() {
                let Some(count) = row.count else {
                    continue;
                };
                let key = row.name.unwrap_or_else(|| format!("#{}", index + 1));
                let previous = out.get(&key).copied().unwrap_or(0);
                out.insert(key, previous + count);
            }
            Some(out)
        }
        Err(error) => {
            issues.push(format!("读背包失败:{error}"));
            None
        }
    }
}

async fn flag_snapshot(
    io: &dyn GameIO,
    issues: &mut Vec<String>,
    cancel: &CancellationToken,
) -> Option<BTreeMap<i64, Option<bool>>> {
    match read_treasure_flags(io, cancel).await {
        TreasureFlagRead::Flags { flags, .. } => Some(flags),
        TreasureFlagRead::Unsupported => {
            issues.push("桥插件不支持宝箱旗标,只能看实体状态".to_owned());
            None
        }
        TreasureFlagRead::NotReady => {
            issues.push("宝箱旗标还没准备好(标题画面或读档中)".to_owned());
            None
        }
        TreasureFlagRead::Error { error } => {
            issues.push(format!("读宝箱旗标失败:{error}"));
            None
        }
    }
}

async fn scene_snapshot(
    io: &dyn GameIO,
    issues: &mut Vec<String>,
    cancel: &CancellationToken,
) -> Option<StoryScene> {
    match read_scene(io, cancel).await {
        Ok(scene) => Some(scene),
        Err(error) => {
            issues.push(format!("读场面失败:{error}"));
            None
        }
    }
}

/// Reads every evidence section; one failed section stays `None` and is named in `issues`.
pub async fn capture_action_snapshot(
    io: &dyn GameIO,
    cancel: &CancellationToken,
) -> ActionSnapshot {
    let mut issues = Vec::new();
    let position = position_snapshot(io, &mut issues, cancel).await;
    let entities = entity_snapshots(io, &mut issues, cancel).await;
    let items = item_snapshot(io, &mut issues, cancel).await;
    let flags = flag_snapshot(io, &mut issues, cancel).await;
    let scene = scene_snapshot(io, &mut issues, cancel).await;
    ActionSnapshot {
        position,
        entities,
        items,
        flags,
        scene,
        issues,
    }
}

fn same_js_f64(left: f64, right: f64) -> bool {
    if !left.is_finite() && !right.is_finite() {
        return true;
    }
    left == right
}

fn same_point(left: Option<Point>, right: Option<Point>) -> bool {
    match (left, right) {
        (None, None) => true,
        (Some(l), Some(r)) => same_js_f64(l[0], r[0]) && same_js_f64(l[1], r[1]),
        _ => false,
    }
}

fn same_entity_signature(first: &SnapshotEntity, second: &SnapshotEntity) -> bool {
    first.cell == second.cell
        && first.active == second.active
        && first.opened == second.opened
        && first.script == second.script
        && first.is_already_hit == second.is_already_hit
        && same_point(first.pos, second.pos)
        && first.kind == second.kind
        && first.name == second.name
}

fn entity_label(entity: &SnapshotEntity) -> &str {
    entity
        .name
        .as_deref()
        .or(entity.kind.as_deref())
        .unwrap_or(&entity.key)
}

fn flag_text(value: Option<bool>) -> &'static str {
    match value {
        Some(true) => "已开",
        Some(false) => "未开",
        None => "读不到",
    }
}

fn same_dialog(before: Option<&StoryScene>, after: &DialogScene) -> bool {
    let Some(StoryScene::Dialog(before)) = before else {
        return false;
    };
    before.dialog.speaker == after.dialog.speaker
        && before.dialog.lines.join("\n") == after.dialog.lines.join("\n")
        && before.dialog.playing == after.dialog.playing
}

fn same_choice(before: Option<&StoryScene>, after: &ChoiceScene) -> bool {
    let Some(StoryScene::Choice(before)) = before else {
        return false;
    };
    before.choice.kind == after.choice.kind
        && before.choice.options.join("\n") == after.choice.options.join("\n")
        && before.choice.default_index == after.choice.default_index
}

fn enemy_names(scene: &BattleScene) -> Vec<String> {
    scene
        .enemies
        .iter()
        .filter_map(|enemy| enemy.name.clone())
        .collect()
}

fn scene_effects(
    before: Option<&StoryScene>,
    after: Option<&StoryScene>,
    pages: i64,
    out: &mut Vec<EvidenceEffect>,
) {
    if pages > 0 {
        out.push(EvidenceEffect::DialogPages {
            pages,
            detail: format!("翻了 {pages} 页对话"),
        });
    }
    let Some(after) = after else {
        return;
    };
    match after {
        StoryScene::Dialog(after_dialog) => {
            if !same_dialog(before, after_dialog) {
                let lines: Vec<String> = after_dialog
                    .dialog
                    .lines
                    .iter()
                    .filter(|line| !is_js_blank(line))
                    .cloned()
                    .collect();
                let detail = if lines.is_empty() {
                    "出现对话窗口(没有读到文字)".to_owned()
                } else {
                    format!("出现对话:{}", lines.join(" / "))
                };
                out.push(EvidenceEffect::Dialog {
                    speaker: after_dialog.dialog.speaker.clone(),
                    lines,
                    playing: after_dialog.dialog.playing,
                    detail,
                });
            }
        }
        StoryScene::Choice(after_choice) => {
            if !same_choice(before, after_choice) {
                let joined = after_choice.choice.options.join(" / ");
                let detail = format!(
                    "出现选项:{}",
                    if joined.is_empty() { "(空)" } else { &joined }
                );
                out.push(EvidenceEffect::Choice {
                    choice_kind: after_choice.choice.kind,
                    options: after_choice.choice.options.clone(),
                    default_index: after_choice.choice.default_index,
                    detail,
                });
            }
        }
        StoryScene::Battle(after_battle) => {
            if !matches!(before, Some(StoryScene::Battle(_))) {
                out.push(EvidenceEffect::Battle {
                    boss: after_battle.boss,
                    enemies: enemy_names(after_battle),
                    detail: if after_battle.boss {
                        "开始了首领战斗".to_owned()
                    } else {
                        "开始了战斗".to_owned()
                    },
                });
            }
        }
        StoryScene::Shop(_) => {
            if !matches!(before, Some(StoryScene::Shop(_))) {
                out.push(EvidenceEffect::Shop {
                    detail: "打开了商店".to_owned(),
                });
            }
        }
        StoryScene::Menu(_) => {
            if !matches!(before, Some(StoryScene::Menu(_))) {
                out.push(EvidenceEffect::Menu {
                    detail: "打开了菜单".to_owned(),
                });
            }
        }
        StoryScene::Naming(_)
        | StoryScene::Gameover(_)
        | StoryScene::Title(_)
        | StoryScene::Loading(_) => {
            let after_kind = after.kind();
            let before_kind = before.map(StoryScene::kind);
            if before_kind != Some(after_kind) {
                out.push(EvidenceEffect::SceneChanged {
                    from: before_kind.map(str::to_owned),
                    to: Some(after_kind.to_owned()),
                    detail: format!("场面变成 {after_kind}"),
                });
            }
        }
        StoryScene::Free(_) => {}
    }
}

fn entity_effects(
    before: &OrderedMap<String, SnapshotEntity>,
    after: &OrderedMap<String, SnapshotEntity>,
    context: &EvidenceContext,
    out: &mut Vec<EvidenceEffect>,
) {
    let distance = context.distance.unwrap_or(DEFAULT_EVIDENCE_DISTANCE);
    let mut seen: HashSet<&str> = HashSet::new();
    let mut keys: Vec<&str> = Vec::new();
    for key in before.keys().chain(after.keys()) {
        if seen.insert(key.as_str()) {
            keys.push(key.as_str());
        }
    }
    keys.sort_by(|left, right| cmp_utf16(left, right));

    for key in keys {
        let key_owned = key.to_owned();
        let first = before.get(&key_owned);
        let second = after.get(&key_owned);
        if let (Some(f), Some(s)) = (first, second)
            && same_entity_signature(f, s)
        {
            continue;
        }
        let first_near = first
            .and_then(|entity| entity.cell)
            .is_some_and(|cell| manhattan(cell, context.cell) <= distance);
        let second_near = second
            .and_then(|entity| entity.cell)
            .is_some_and(|cell| manhattan(cell, context.cell) <= distance);
        if !first_near && !second_near {
            continue;
        }
        let (change, entity) = match (first, second) {
            (None, Some(s)) => (EntityChangeKind::Appeared, s),
            (Some(f), None) => (EntityChangeKind::Gone, f),
            (Some(_), Some(s)) => (EntityChangeKind::Changed, s),
            (None, None) => continue,
        };
        let label = entity_label(entity);
        let detail = match change {
            EntityChangeKind::Appeared => format!("{label} 出现"),
            EntityChangeKind::Gone => format!("{label} 消失"),
            EntityChangeKind::Changed => format!("{label} 状态变化"),
        };
        out.push(EvidenceEffect::EntityChanged {
            change,
            entity_id: entity.id,
            entity_kind: entity.kind.clone(),
            name: entity.name.clone(),
            cell: entity.cell,
            detail,
        });
    }
}

fn item_effects(
    before: &OrderedMap<String, i64>,
    after: &OrderedMap<String, i64>,
    out: &mut Vec<EvidenceEffect>,
) {
    let mut seen: HashSet<&str> = HashSet::new();
    let mut keys: Vec<&str> = Vec::new();
    for key in before.keys().chain(after.keys()) {
        if seen.insert(key.as_str()) {
            keys.push(key.as_str());
        }
    }
    keys.sort_by(|left, right| cmp_utf16(left, right));

    for item in keys {
        let key_owned = item.to_owned();
        let first = before.get(&key_owned).copied().unwrap_or(0);
        let second = after.get(&key_owned).copied().unwrap_or(0);
        let delta = second - first;
        if delta > 0 {
            out.push(EvidenceEffect::ItemGained {
                item: key_owned,
                count: delta,
                detail: format!("得到 {item}×{delta}"),
            });
        } else if delta < 0 {
            let lost = -delta;
            out.push(EvidenceEffect::ItemLost {
                item: key_owned,
                count: lost,
                detail: format!("失去 {item}×{lost}"),
            });
        }
    }
}

fn flag_effects(
    before: &BTreeMap<i64, Option<bool>>,
    after: &BTreeMap<i64, Option<bool>>,
    out: &mut Vec<EvidenceEffect>,
) {
    let mut ids: BTreeSet<i64> = BTreeSet::new();
    ids.extend(before.keys().copied());
    ids.extend(after.keys().copied());

    for flag_id in ids {
        let first = before.get(&flag_id).copied().flatten();
        let second = after.get(&flag_id).copied().flatten();
        if first == second {
            continue;
        }
        out.push(EvidenceEffect::ChestFlag {
            flag_id,
            before: first,
            after: second,
            detail: format!(
                "宝箱旗标 {flag_id} 从{}变成{}",
                flag_text(first),
                flag_text(second)
            ),
        });
    }
}

/// Compares two action snapshots. Entity changes count only within three cells of the pressed
/// cell, and a cell-only position change is reported but deliberately not itself proof of
/// success (E:3433/3621: ordinary entrances and small displacements are not a finished station).
pub fn diff_action_snapshots(
    before: &ActionSnapshot,
    after: &ActionSnapshot,
    context: &EvidenceContext,
) -> Vec<EvidenceEffect> {
    let mut out = Vec::new();
    scene_effects(
        before.scene.as_ref(),
        after.scene.as_ref(),
        context.pages.unwrap_or(0),
        &mut out,
    );
    if let (Some(before_entities), Some(after_entities)) = (&before.entities, &after.entities) {
        entity_effects(before_entities, after_entities, context, &mut out);
    }
    if let (Some(before_flags), Some(after_flags)) = (&before.flags, &after.flags) {
        flag_effects(before_flags, after_flags, &mut out);
    }
    if let (Some(before_items), Some(after_items)) = (&before.items, &after.items) {
        item_effects(before_items, after_items, &mut out);
    }
    if let (Some(before_pos), Some(after_pos)) = (&before.position, &after.position) {
        if before_pos.map != after_pos.map {
            let from_text = before_pos
                .map
                .map_or_else(|| "读不到".to_owned(), |id| id.to_string());
            let to_text = after_pos
                .map
                .map_or_else(|| "读不到".to_owned(), |id| id.to_string());
            out.push(EvidenceEffect::MapChanged {
                from_map: before_pos.map,
                to_map: after_pos.map,
                from_cell: before_pos.cell,
                to_cell: after_pos.cell,
                detail: format!("从地图 {from_text} 到 {to_text}"),
            });
        } else if !same_cell(before_pos.cell, after_pos.cell) {
            out.push(EvidenceEffect::PositionChanged {
                from_cell: before_pos.cell,
                to_cell: after_pos.cell,
                detail: format!(
                    "格子从 {} 到 {}",
                    cell_text(before_pos.cell),
                    cell_text(after_pos.cell)
                ),
            });
        }
    }
    out
}

fn interactive_kind(kind: Option<&str>) -> bool {
    let text = strip_property_suffix(kind.unwrap_or("")).to_lowercase();
    text.contains("runscript")
        || text.contains("npc")
        || text.contains("tresurebox")
        || text.contains("treasurebox")
}

fn interactive_name(name: Option<&str>) -> bool {
    let Some(name) = name else {
        return false;
    };
    name.starts_with("sc_e_")
        || name.starts_with("ev_e_")
        || name.contains("扉")
        || name.contains("スイッチ")
}

/// Interactives one step from a cell, for the "nothing happened" hint. Names are used only for
/// this display hint, never to locate or choose the action target (§7 item 2).
pub fn nearby_interactives(snapshot: &ActionSnapshot, cell: Cell) -> Vec<NearbyInteractive> {
    let Some(entities) = snapshot.entities.as_ref() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for entity in entities.values() {
        if !entity.active {
            continue;
        }
        let Some(entity_cell) = entity.cell else {
            continue;
        };
        if manhattan(entity_cell, cell) != 1 {
            continue;
        }
        if !interactive_kind(entity.kind.as_deref()) && !interactive_name(entity.name.as_deref()) {
            continue;
        }
        let key = format!(
            "{},{}|{}|{}",
            entity_cell[0],
            entity_cell[1],
            entity.kind.as_deref().unwrap_or(""),
            entity.name.as_deref().unwrap_or(""),
        );
        if !seen.insert(key) {
            continue;
        }
        let label = entity
            .name
            .as_deref()
            .or(entity.kind.as_deref())
            .unwrap_or("可交互物");
        out.push(NearbyInteractive {
            cell: entity_cell,
            entity_id: entity.id,
            entity_kind: entity.kind.clone(),
            name: entity.name.clone(),
            detail: format!("{} {label}", cell_text(Some(entity_cell))),
        });
    }
    out.sort_by(|left, right| {
        left.cell[0]
            .cmp(&right.cell[0])
            .then_with(|| left.cell[1].cmp(&right.cell[1]))
    });
    out
}

fn kind_words(kind: InteractionKind) -> &'static [&'static str] {
    match kind {
        InteractionKind::Chest | InteractionKind::HiddenItem => {
            &["tresurebox", "treasurebox", "treasure"]
        }
        InteractionKind::Npc => &["npc"],
        InteractionKind::Event => &["event", "runscript"],
        InteractionKind::Mechanism => &[
            "tolayer",
            "opentrigger",
            "tileanimregion",
            "pointin",
            "switch",
            "collider",
            "gimmick",
        ],
        InteractionKind::RestorePoint => &["event", "npc", "pointin", "restore"],
        InteractionKind::SavePoint => &["event", "npc", "pointin", "save"],
        InteractionKind::Shop => &["npc", "relayinteraction"],
        InteractionKind::Trigger => &["event", "runscript", "gotomap"],
    }
}

fn matches_kind(entity: &SnapshotEntity, target: &InteractionTarget) -> bool {
    let kind = strip_property_suffix(entity.kind.as_deref().unwrap_or("")).to_lowercase();
    kind_words(target.kind)
        .iter()
        .any(|word| kind.contains(word))
}

/// The live entity behind a data-resolved target: by id when the plan supplies one, else by the
/// target cell and data kind. A display name is never compared. When the map's entity read failed
/// the caller must treat this as unknown, which is why this returns `None` rather than guessing.
pub fn find_target_entity<'a>(
    entities: &'a OrderedMap<String, SnapshotEntity>,
    target: &InteractionTarget,
) -> Option<&'a SnapshotEntity> {
    if let Some(entity_id) = target.entity_id()
        && let Some(by_id) = entities
            .values()
            .find(|entity| entity.id == Some(entity_id))
    {
        return Some(by_id);
    }
    let at_cell: Vec<&SnapshotEntity> = entities
        .values()
        .filter(|entity| same_cell(entity.cell, Some(target.cell)))
        .collect();
    at_cell
        .iter()
        .copied()
        .find(|entity| matches_kind(entity, target))
        .or_else(|| at_cell.first().copied())
}

/// Whether one snapshot alone says the target chest is open (flag first, entity fallback).
pub fn is_chest_opened(snapshot: &ActionSnapshot, target: &InteractionTarget) -> bool {
    if let Some(flag_id) = target.flag_id()
        && snapshot
            .flags
            .as_ref()
            .and_then(|flags| flags.get(&flag_id))
            .copied()
            .flatten()
            == Some(true)
    {
        return true;
    }
    let Some(entities) = snapshot.entities.as_ref() else {
        return false;
    };
    find_target_entity(entities, target)
        .is_some_and(|entity| entity.opened == Some(true) || !entity.active)
}

/// Whether the action turned this chest from not-open into open, by flag or entity state.
pub fn chest_turned_open(
    before: &ActionSnapshot,
    after: &ActionSnapshot,
    target: &InteractionTarget,
) -> bool {
    if is_chest_opened(after, target) && !is_chest_opened(before, target) {
        return true;
    }
    if let Some(flags) = after.flags.as_ref()
        && let Some(flag_id) = target.flag_id()
        && flags.get(&flag_id).copied().flatten() == Some(true)
    {
        return true;
    }
    false
}

/// Effects that can prove an interaction happened; position jitter and item loss do not.
pub fn has_meaningful_effect(effects: &[EvidenceEffect]) -> bool {
    effects.iter().any(|effect| match effect {
        EvidenceEffect::ChestFlag { after, .. } => *after == Some(true),
        EvidenceEffect::ItemGained { count, .. } => *count > 0,
        EvidenceEffect::EntityChanged { .. }
        | EvidenceEffect::MapChanged { .. }
        | EvidenceEffect::Dialog { .. }
        | EvidenceEffect::DialogPages { .. }
        | EvidenceEffect::Choice { .. }
        | EvidenceEffect::Battle { .. }
        | EvidenceEffect::Shop { .. }
        | EvidenceEffect::Menu { .. } => true,
        EvidenceEffect::ItemLost { .. }
        | EvidenceEffect::PositionChanged { .. }
        | EvidenceEffect::SceneChanged { .. } => false,
    })
}

async fn read_all_entities(io: &dyn GameIO, cancel: &CancellationToken) -> Option<Vec<GameEntity>> {
    create_game_client(io, cancel)
        .entities("All", Some(ENTITY_QUERY_MAX))
        .await
        .ok()
        .map(|reply| reply.entities)
}

/// Reads one chest's state. The save flag is authoritative (G:3819: the content id is more
/// reliable than a truncated entity name and open state is save progress, not map data); the
/// live entity's opened flag is only the fallback for an older bridge that cannot answer flags.
pub async fn read_chest_state(
    io: &dyn GameIO,
    target: &InteractionTarget,
    cancel: &CancellationToken,
) -> ChestState {
    let mut flag_reason = "目标没有宝箱旗标号".to_owned();
    if let Some(flag_id) = target.flag_id() {
        match read_treasure_flags(io, cancel).await {
            TreasureFlagRead::Flags { flags, .. } => match flags.get(&flag_id).copied().flatten() {
                Some(true) => {
                    return ChestState {
                        kind: ChestStateKind::Open,
                        source: ChestStateSource::Flag,
                        detail: format!("宝箱旗标 {flag_id} 已经是已开"),
                    };
                }
                Some(false) => {
                    return ChestState {
                        kind: ChestStateKind::Closed,
                        source: ChestStateSource::Flag,
                        detail: format!("宝箱旗标 {flag_id} 是未开"),
                    };
                }
                None => {
                    flag_reason = format!("宝箱旗标 {flag_id} 读不到");
                }
            },
            TreasureFlagRead::Unsupported => {
                flag_reason = "桥插件不支持宝箱旗标".to_owned();
            }
            TreasureFlagRead::NotReady => {
                flag_reason = "宝箱旗标还没准备好".to_owned();
            }
            TreasureFlagRead::Error { error } => {
                flag_reason = format!("读宝箱旗标失败:{error}");
            }
        }
    }
    let Some(entities) = read_all_entities(io, cancel).await else {
        return ChestState {
            kind: ChestStateKind::Unknown,
            source: ChestStateSource::Flag,
            detail: format!("{flag_reason};实体也读不到"),
        };
    };
    let mapped = entity_map(&entities);
    let Some(entity) = find_target_entity(&mapped, target) else {
        return ChestState {
            kind: ChestStateKind::Unknown,
            source: ChestStateSource::Flag,
            detail: format!("{flag_reason};目标实体不在"),
        };
    };
    if entity.opened == Some(true) || !entity.active {
        return ChestState {
            kind: ChestStateKind::Open,
            source: ChestStateSource::Entity,
            detail: format!("{flag_reason};实体标记为已开"),
        };
    }
    if entity.opened == Some(false) {
        return ChestState {
            kind: ChestStateKind::Closed,
            source: ChestStateSource::Entity,
            detail: format!("{flag_reason};实体标记为未开"),
        };
    }
    ChestState {
        kind: ChestStateKind::Unknown,
        source: ChestStateSource::Entity,
        detail: format!("{flag_reason};实体状态读不到"),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use ffpr_data::OrderedMap;
    use tokio_util::sync::CancellationToken;

    use super::{
        capture_action_snapshot, chest_turned_open, diff_action_snapshots, find_target_entity,
        has_meaningful_effect, is_chest_opened, nearby_interactives, read_chest_state,
    };
    use crate::interact::types::{
        ActionSnapshot, ChestStateKind, ChestStateSource, EntityChangeKind, EvidenceContext,
        EvidenceEffect, InteractionKind, InteractionTarget, SnapshotEntity, SnapshotPosition,
    };
    use crate::story::{
        BattleScene, ChoiceKind, ChoiceScene, DialogContent, DialogScene, FreeScene, LoadingScene,
        MenuScene, ShopScene, StoryChoice, StoryScene,
    };
    use crate::testing::interact_io::{FakeInteractEntity, FakeInteractIO, FakeInteractItem};

    fn entity() -> SnapshotEntity {
        SnapshotEntity {
            key: "id:1".to_owned(),
            id: Some(1),
            kind: Some("TresureBox".to_owned()),
            name: Some("测试宝箱".to_owned()),
            cell: Some([2, 2]),
            active: true,
            opened: Some(false),
            script: None,
            is_already_hit: false,
            pos: Some([2.0, 2.0]),
        }
    }

    fn target() -> InteractionTarget {
        InteractionTarget {
            entity_id: Some(Some(1)),
            flag_id: Some(Some(12)),
            ..InteractionTarget::new(InteractionKind::Chest, 100, [2, 2])
        }
    }

    #[test]
    fn a_snapshot_diff_separates_flags_bag_entities_dialog_and_position() {
        let before = ActionSnapshot {
            flags: Some(BTreeMap::from([(12, Some(false))])),
            items: Some(OrderedMap::from_iter([("测试药".to_owned(), 1)])),
            entities: Some(OrderedMap::from_iter([("id:1".to_owned(), entity())])),
            scene: Some(StoryScene::Free(FreeScene {
                state: Some("Player".to_owned()),
                map: 100,
                cell: Some([1, 2]),
            })),
            ..Default::default()
        };
        let after = ActionSnapshot {
            flags: Some(BTreeMap::from([(12, Some(true))])),
            items: Some(OrderedMap::from_iter([("测试药".to_owned(), 3)])),
            entities: Some(OrderedMap::from_iter([(
                "id:1".to_owned(),
                SnapshotEntity {
                    opened: Some(true),
                    ..entity()
                },
            )])),
            scene: Some(StoryScene::Dialog(DialogScene {
                state: Some("Event".to_owned()),
                map: Some(100),
                dialog: DialogContent {
                    speaker: Some("测试人物".to_owned()),
                    lines: vec!["测试台词".to_owned()],
                    playing: false,
                },
            })),
            ..Default::default()
        };

        let effects = diff_action_snapshots(
            &before,
            &after,
            &EvidenceContext {
                cell: [2, 2],
                pages: Some(1),
                distance: None,
            },
        );
        assert!(
            effects
                .iter()
                .any(|effect| matches!(effect, EvidenceEffect::ChestFlag { .. }))
        );
        assert!(effects.iter().any(
            |effect| matches!(effect, EvidenceEffect::ItemGained { count, .. } if *count == 2)
        ));
        assert!(
            effects
                .iter()
                .any(|effect| matches!(effect, EvidenceEffect::EntityChanged { .. }))
        );
        assert!(
            effects
                .iter()
                .any(|effect| matches!(effect, EvidenceEffect::Dialog { .. }))
        );
        assert!(effects.iter().any(
            |effect| matches!(effect, EvidenceEffect::DialogPages { pages, .. } if *pages == 1)
        ));
        assert!(has_meaningful_effect(&effects));
    }

    #[test]
    fn a_cell_only_position_change_is_reported_but_is_not_proof_of_success() {
        let before = ActionSnapshot {
            position: Some(SnapshotPosition {
                map: Some(100),
                cell: Some([1, 2]),
                state: Some("Player".to_owned()),
                dir: Some("Down".to_owned()),
                dialog: false,
                battle: false,
            }),
            ..Default::default()
        };
        let after = ActionSnapshot {
            position: Some(SnapshotPosition {
                map: Some(100),
                cell: Some([2, 2]),
                state: Some("Player".to_owned()),
                dir: Some("Down".to_owned()),
                dialog: false,
                battle: false,
            }),
            ..Default::default()
        };

        let effects = diff_action_snapshots(&before, &after, &EvidenceContext::new([2, 2]));
        let kinds: Vec<&str> = effects.iter().map(EvidenceEffect::kind).collect();
        assert_eq!(kinds, vec!["position-changed"]);
        assert!(!has_meaningful_effect(&effects));
    }

    #[tokio::test]
    async fn an_old_bridges_entity_opened_flag_is_the_chest_fallback() {
        let io = FakeInteractIO::new();
        io.edit(|state| {
            state.flags_unsupported = true;
            state.entities = vec![FakeInteractEntity {
                id: Some(1),
                kind: Some("TresureBox".to_owned()),
                name: Some("测试宝箱".to_owned()),
                cell: Some([2, 2]),
                opened: Some(true),
                ..Default::default()
            }];
        });

        let cancel = CancellationToken::new();
        let state = read_chest_state(&io, &target(), &cancel).await;
        assert_eq!(state.kind, ChestStateKind::Open);
        assert_eq!(state.source, ChestStateSource::Entity);
    }

    #[test]
    fn the_target_entity_is_found_by_game_id_not_by_its_display_name() {
        let entities = OrderedMap::from_iter([
            (
                "id:1".to_owned(),
                SnapshotEntity {
                    id: Some(1),
                    name: Some("同名".to_owned()),
                    cell: Some([1, 1]),
                    ..entity()
                },
            ),
            (
                "id:2".to_owned(),
                SnapshotEntity {
                    key: "id:2".to_owned(),
                    id: Some(2),
                    name: Some("同名".to_owned()),
                    cell: Some([3, 3]),
                    ..entity()
                },
            ),
        ]);

        let found = find_target_entity(
            &entities,
            &InteractionTarget {
                entity_id: Some(Some(2)),
                ..target()
            },
        );
        let found = found.expect("target entity");
        assert_eq!(found.id, Some(2));
        assert_eq!(found.cell, Some([3, 3]));
    }

    #[test]
    fn a_nearby_interactive_is_only_a_hint_beside_the_pressed_cell() {
        let state = ActionSnapshot {
            entities: Some(OrderedMap::from_iter([
                ("id:1".to_owned(), entity()),
                (
                    "id:2".to_owned(),
                    SnapshotEntity {
                        key: "id:2".to_owned(),
                        id: Some(2),
                        kind: Some("Npc".to_owned()),
                        name: Some("旁边的人".to_owned()),
                        cell: Some([2, 3]),
                        ..entity()
                    },
                ),
                (
                    "id:3".to_owned(),
                    SnapshotEntity {
                        key: "id:3".to_owned(),
                        id: Some(3),
                        kind: Some("Npc".to_owned()),
                        name: Some("远处的人".to_owned()),
                        cell: Some([4, 4]),
                        ..entity()
                    },
                ),
            ])),
            ..Default::default()
        };

        let nearby = nearby_interactives(&state, [2, 2]);
        let names: Vec<Option<&str>> = nearby.iter().map(|item| item.name.as_deref()).collect();
        assert_eq!(names, vec![Some("旁边的人")]);
    }

    #[tokio::test]
    async fn an_unreadable_entity_active_flag_is_unknown_not_an_opened_chest() {
        let io = FakeInteractIO::new();
        io.edit(|state| {
            state.flags_unsupported = true;
            state.entities = vec![FakeInteractEntity {
                id: Some(1),
                kind: Some("TresureBox".to_owned()),
                name: Some("测试宝箱".to_owned()),
                cell: Some([2, 2]),
                active: None,
                opened: None,
                ..Default::default()
            }];
        });

        let cancel = CancellationToken::new();
        let state = read_chest_state(&io, &target(), &cancel).await;
        assert_eq!(state.kind, ChestStateKind::Unknown);
        assert_ne!(state.detail, "实体标记为已开");
    }

    #[tokio::test]
    async fn capture_action_snapshot_collects_all_sections_and_records_flag_issues() {
        let io = FakeInteractIO::new();
        io.edit(|state| {
            state.map_id = 100;
            state.cell = [1, 2];
            state.entities = vec![FakeInteractEntity {
                id: Some(1),
                kind: Some("TresureBox".to_owned()),
                name: Some("测试宝箱".to_owned()),
                cell: Some([2, 2]),
                opened: Some(false),
                ..Default::default()
            }];
            state.items = vec![
                FakeInteractItem {
                    name: Some("测试药".to_owned()),
                    count: Some(2),
                    important: false,
                },
                FakeInteractItem {
                    name: Some("测试钥匙".to_owned()),
                    count: Some(1),
                    important: true,
                },
            ];
            state.flags_ready = false;
        });

        let cancel = CancellationToken::new();
        let snapshot = capture_action_snapshot(&io, &cancel).await;
        assert_eq!(snapshot.position.as_ref().and_then(|p| p.map), Some(100));
        assert_eq!(snapshot.entities.as_ref().map(OrderedMap::len), Some(1));
        assert_eq!(
            snapshot
                .items
                .as_ref()
                .and_then(|items| items.get(&"测试药".to_owned()))
                .copied(),
            Some(2)
        );
        assert_eq!(
            snapshot
                .items
                .as_ref()
                .and_then(|items| items.get(&"测试钥匙".to_owned()))
                .copied(),
            Some(1)
        );
        assert_eq!(snapshot.flags, None);
        assert_eq!(snapshot.scene.as_ref().map(StoryScene::kind), Some("free"));
        assert_eq!(
            snapshot.issues,
            vec!["宝箱旗标还没准备好(标题画面或读档中)".to_owned()]
        );
    }

    #[test]
    fn diff_covers_scene_variants_entity_lifecycle_item_loss_and_map_change() {
        let before = ActionSnapshot {
            position: Some(SnapshotPosition {
                map: Some(100),
                cell: Some([1, 2]),
                state: Some("Player".to_owned()),
                dir: Some("Down".to_owned()),
                dialog: false,
                battle: false,
            }),
            entities: Some(OrderedMap::from_iter([
                ("id:1".to_owned(), entity()),
                (
                    "id:9".to_owned(),
                    SnapshotEntity {
                        key: "id:9".to_owned(),
                        id: Some(9),
                        name: Some("远处实体".to_owned()),
                        cell: Some([10, 10]),
                        ..entity()
                    },
                ),
            ])),
            items: Some(OrderedMap::from_iter([("测试药".to_owned(), 3)])),
            scene: Some(StoryScene::Free(FreeScene {
                state: Some("Player".to_owned()),
                map: 100,
                cell: Some([1, 2]),
            })),
            ..Default::default()
        };
        let after = ActionSnapshot {
            position: Some(SnapshotPosition {
                map: Some(101),
                cell: Some([0, 0]),
                state: Some("Player".to_owned()),
                dir: Some("Down".to_owned()),
                dialog: false,
                battle: false,
            }),
            entities: Some(OrderedMap::from_iter([(
                "id:2".to_owned(),
                SnapshotEntity {
                    key: "id:2".to_owned(),
                    id: Some(2),
                    name: Some("新实体".to_owned()),
                    cell: Some([2, 3]),
                    ..entity()
                },
            )])),
            items: Some(OrderedMap::from_iter([("测试药".to_owned(), 1)])),
            scene: Some(StoryScene::Choice(ChoiceScene {
                state: Some("Event".to_owned()),
                map: Some(100),
                choice: StoryChoice {
                    kind: ChoiceKind::Select,
                    options: vec!["是".to_owned(), "否".to_owned()],
                    default_index: Some(0),
                    question: None,
                },
            })),
            ..Default::default()
        };

        let effects = diff_action_snapshots(&before, &after, &EvidenceContext::new([2, 2]));
        assert!(effects.iter().any(|e| matches!(
            e,
            EvidenceEffect::Choice { detail, .. } if detail == "出现选项:是 / 否"
        )));
        assert!(effects.iter().any(|e| matches!(
            e,
            EvidenceEffect::EntityChanged {
                change: EntityChangeKind::Gone,
                entity_id: Some(1),
                detail,
                ..
            } if detail == "测试宝箱 消失"
        )));
        assert!(effects.iter().any(|e| matches!(
            e,
            EvidenceEffect::EntityChanged {
                change: EntityChangeKind::Appeared,
                entity_id: Some(2),
                detail,
                ..
            } if detail == "新实体 出现"
        )));
        // Far entity (id:9 at (10,10)) must be ignored.
        assert!(!effects.iter().any(|e| matches!(
            e,
            EvidenceEffect::EntityChanged {
                entity_id: Some(9),
                ..
            }
        )));
        assert!(effects.iter().any(|e| matches!(
            e,
            EvidenceEffect::ItemLost { count: 2, detail, .. } if detail == "失去 测试药×2"
        )));
        assert!(effects.iter().any(|e| matches!(
            e,
            EvidenceEffect::MapChanged {
                from_map: Some(100),
                to_map: Some(101),
                detail,
                ..
            } if detail == "从地图 100 到 101"
        )));

        // Battle, Shop, Menu, and Loading scene transitions.
        let battle_after = ActionSnapshot {
            scene: Some(StoryScene::Battle(BattleScene {
                state: Some("Battle".to_owned()),
                map: Some(100),
                boss: true,
                not_escape: true,
                enemies: Vec::new(),
            })),
            ..Default::default()
        };
        let battle_effects =
            diff_action_snapshots(&before, &battle_after, &EvidenceContext::new([2, 2]));
        assert!(battle_effects.iter().any(|e| matches!(
            e,
            EvidenceEffect::Battle { boss: true, detail, .. } if detail == "开始了首领战斗"
        )));

        let shop_after = ActionSnapshot {
            scene: Some(StoryScene::Shop(ShopScene {
                state: Some("Shop".to_owned()),
                map: Some(100),
            })),
            ..Default::default()
        };
        assert_eq!(
            diff_action_snapshots(&before, &shop_after, &EvidenceContext::new([2, 2]))[0].detail(),
            "打开了商店"
        );

        let menu_after = ActionSnapshot {
            scene: Some(StoryScene::Menu(MenuScene {
                state: Some("Menu".to_owned()),
                map: Some(100),
            })),
            ..Default::default()
        };
        assert_eq!(
            diff_action_snapshots(&before, &menu_after, &EvidenceContext::new([2, 2]))[0].detail(),
            "打开了菜单"
        );

        let loading_after = ActionSnapshot {
            scene: Some(StoryScene::Loading(LoadingScene {
                state: Some("Init".to_owned()),
                map: None,
                scene_name: None,
            })),
            ..Default::default()
        };
        let loading_effects =
            diff_action_snapshots(&before, &loading_after, &EvidenceContext::new([2, 2]));
        assert_eq!(loading_effects[0].kind(), "scene-changed");
        assert!(!has_meaningful_effect(&loading_effects));
    }

    #[test]
    fn chest_opened_and_turned_open_follow_flag_then_entity() {
        let tgt = target();
        let closed = ActionSnapshot {
            flags: Some(BTreeMap::from([(12, Some(false))])),
            entities: Some(OrderedMap::from_iter([("id:1".to_owned(), entity())])),
            ..Default::default()
        };
        let opened = ActionSnapshot {
            flags: Some(BTreeMap::from([(12, Some(true))])),
            entities: Some(OrderedMap::from_iter([("id:1".to_owned(), entity())])),
            ..Default::default()
        };
        assert!(!is_chest_opened(&closed, &tgt));
        assert!(is_chest_opened(&opened, &tgt));
        assert!(chest_turned_open(&closed, &opened, &tgt));
        assert!(!chest_turned_open(&closed, &closed, &tgt));
    }
}
