//! Chinese lines drawn from battle records: live cards, recent summaries, turn/event timelines,
//! and rule hits. Formatting is pure and does not access files or the bridge.

use ffpr_data::shared::format_js_number;

use super::summary::gap_text;
use super::types::{
    BattleEventView, BattleKind, BattleLiveView, BattleRecord, BattleRecordEvent,
    BattleRecordEventKind, BattleRecordView, BattleSummaryView, BattleTable, BattleTurnRecord,
    BattleTurnView, BattleUnit, BattleUnitView, UnitChange,
};

pub fn unit_view(unit: &BattleUnit) -> BattleUnitView {
    BattleUnitView {
        name: unit.name.clone(),
        id_text: unit.id.map_or_else(String::new, |id| format!("#{id}")),
        hp: unit.hp,
        max_hp: unit.max_hp,
        hp_text: format!("{}/{}", unit.hp, unit.max_hp),
        mp_text: unit.mp.map_or_else(String::new, |mp| format!("MP {mp}")),
        status_text: unit.status.join("、"),
    }
}

pub fn turn_view(turn: &BattleTurnRecord) -> BattleTurnView {
    let at_text = format!("{} 秒", format_js_number(turn.at));
    let target = if turn.target.is_empty() {
        String::new()
    } else {
        format!(" → {}", turn.target)
    };
    let base = turn.basis.clone().unwrap_or_else(|| {
        if turn.rule == 0 {
            "兜底".to_owned()
        } else {
            format!("规则 {}", turn.rule)
        }
    });
    let basis = if turn.condition.is_empty() {
        base
    } else {
        format!("{base}:{}", turn.condition)
    };
    let skipped_text = if turn.skipped.is_empty() {
        String::new()
    } else {
        format!(
            "跳过:{}",
            turn.skipped
                .iter()
                .map(|skip| {
                    format!(
                        "{}({})",
                        skip.basis
                            .clone()
                            .unwrap_or_else(|| format!("规则 {}", skip.rule)),
                        skip.why
                    )
                })
                .collect::<Vec<_>>()
                .join(";")
        )
    };
    BattleTurnView {
        line: format!(
            "{at_text} {} → {}{target}{}",
            turn.actor,
            turn.action,
            change_text(&turn.changes, &turn.target)
        ),
        at_text,
        basis,
        skipped_text,
    }
}

pub fn event_view(event: &BattleRecordEvent) -> BattleEventView {
    let amount = match event.value {
        None | Some(0) => String::new(),
        Some(value) => format!(" {}{value}", if event.heal { "+" } else { "-" }),
    };
    let target = if event.target.is_empty() {
        String::new()
    } else {
        format!(" → {}{amount}", event.target)
    };
    let counter = if event.counter { "（反击）" } else { "" };
    let detail = if event.kind == BattleRecordEventKind::Hit {
        event
            .detail
            .as_deref()
            .map_or_else(String::new, |detail| format!(" ({detail})"))
    } else {
        String::new()
    };
    let at_text = event_clock(event.at);
    BattleEventView {
        line: format!(
            "{at_text} {} → {}{target}{detail}{counter}",
            event.actor, event.action
        ),
        at_text,
        counter: event.counter,
    }
}

pub fn live_title(kind: BattleKind, map_id: Option<i64>, map_name: &str) -> String {
    let battle_kind = if kind == BattleKind::Boss {
        "首领战"
    } else {
        "普通战斗"
    };
    [battle_kind.to_owned(), map_text(map_id, map_name)]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

pub struct BattleLiveViewInput<'a> {
    pub id: i64,
    pub kind: BattleKind,
    pub map_id: Option<i64>,
    pub map_name: &'a str,
    pub enemies: &'a [BattleUnit],
    pub party: &'a [BattleUnit],
    pub turns: &'a [BattleTurnRecord],
    pub events: &'a [BattleRecordEvent],
}

pub fn live_view(view: BattleLiveViewInput<'_>) -> BattleLiveView {
    BattleLiveView {
        id: view.id,
        title: live_title(view.kind, view.map_id, view.map_name),
        enemies: view.enemies.iter().map(unit_view).collect(),
        party: view.party.iter().map(unit_view).collect(),
        turns: view.turns[view.turns.len().saturating_sub(10)..]
            .iter()
            .map(turn_view)
            .collect(),
        events: view.events[view.events.len().saturating_sub(20)..]
            .iter()
            .map(event_view)
            .collect(),
    }
}

pub fn summary_view(record: &BattleRecord) -> BattleSummaryView {
    let result_text = record.result.text();
    let items = item_text(record);
    let at_text = clock(&record.started_at);
    let item_suffix = if items.is_empty() {
        String::new()
    } else {
        format!(" 道具:{items}")
    };
    BattleSummaryView {
        id: record.id,
        line: format!(
            "{at_text} {} {result_text} {} 秒{item_suffix}",
            enemy_label(&record.enemies),
            record.seconds
        ),
        at_text,
        result: record.result,
        result_text: result_text.to_owned(),
        seconds: record.seconds,
    }
}

pub fn record_view(record: &BattleRecord) -> BattleRecordView {
    let result_text = record.result.text();
    let items = item_text(record);
    let gaps = gap_text(record.summary.gaps.as_deref().unwrap_or(&[]));
    let gap_suffix = if gaps.is_empty() {
        String::new()
    } else {
        format!(";{gaps}")
    };
    BattleRecordView {
        id: record.id,
        title: format!(
            "第 {} 场 · {} · {} · {result_text} · {} 秒",
            record.id,
            clock(&record.started_at),
            enemy_label(&record.enemies),
            record.seconds
        ),
        result: record.result,
        result_text: result_text.to_owned(),
        table_text: table_label(&record.table),
        summary_text: format!(
            "{};共 {} 回合,造成伤害 {},受到伤害 {},道具:{}{gap_suffix}",
            record.detail,
            record.turns.len(),
            record.summary.damage_dealt,
            record.summary.damage_taken,
            if items.is_empty() { "无" } else { &items }
        ),
        turns: record.turns.iter().map(turn_view).collect(),
        events: record.events.iter().map(event_view).collect(),
        hits: record
            .summary
            .rules
            .iter()
            .map(|hit| {
                format!(
                    "{} {}:{} 次",
                    hit.actor,
                    if hit.rule == 0 {
                        "兜底".to_owned()
                    } else {
                        format!("规则 {}", hit.rule)
                    },
                    hit.count
                )
            })
            .collect(),
    }
}

fn item_text(record: &BattleRecord) -> String {
    record
        .summary
        .items
        .entries()
        .into_iter()
        .map(|(name, count)| format!("{name}×{count}"))
        .collect::<Vec<_>>()
        .join("、")
}

fn change_text(changes: &[UnitChange], target: &str) -> String {
    let mut ordered = changes.to_vec();
    ordered.sort_by_key(|change| std::cmp::Reverse(change.name == target));
    let mut notes = Vec::new();
    for change in ordered {
        let mut parts = Vec::new();
        if let Some(hp) = change.hp {
            parts.push(format!("HP {}", signed(hp.to - hp.from)));
        }
        if let Some(mp) = change.mp {
            parts.push(format!("MP {}", signed(mp.to - mp.from)));
        }
        if let Some(status) = change.status {
            parts.push(format!(
                "状态 {}→{}",
                status_text(&status.from),
                status_text(&status.to)
            ));
        }
        if parts.is_empty() {
            continue;
        }
        let joined = parts.join(" ");
        notes.push(if change.name == target {
            joined
        } else {
            format!("{} {joined}", change.name)
        });
    }
    if notes.is_empty() {
        String::new()
    } else {
        format!("({})", notes.join("; "))
    }
}

fn status_text(statuses: &[String]) -> String {
    if statuses.is_empty() {
        "无".to_owned()
    } else {
        statuses.join("、")
    }
}

fn signed(value: i64) -> String {
    if value > 0 {
        format!("+{value}")
    } else {
        value.to_string()
    }
}

fn map_text(map_id: Option<i64>, name: &str) -> String {
    let where_text = map_id.map_or_else(String::new, |id| format!("地图 {id}"));
    [where_text, name.to_owned()]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn table_label(table: &BattleTable) -> String {
    match table {
        BattleTable::Map { map_id, table } => {
            let where_text = format!(
                "地图 {}",
                map_id.map_or_else(|| "?".to_owned(), |id| id.to_string())
            );
            table.map_or_else(
                || format!("{where_text} 的策略"),
                |table| format!("{where_text} 第 {table} 套"),
            )
        }
        BattleTable::Default { .. } => "默认规则".to_owned(),
        BattleTable::Boss { .. } => "首领表".to_owned(),
        BattleTable::Manual { .. } => "手动规则表".to_owned(),
    }
}

fn enemy_label(enemies: &[BattleUnit]) -> String {
    let mut counts: Vec<(&str, i64)> = Vec::new();
    for enemy in enemies {
        if let Some((_, count)) = counts.iter_mut().find(|(name, _)| *name == enemy.name) {
            *count += 1;
        } else {
            counts.push((&enemy.name, 1));
        }
    }
    if counts.is_empty() {
        return "未知敌人".to_owned();
    }
    counts
        .into_iter()
        .map(|(name, count)| {
            if count > 1 {
                format!("{name}×{count}")
            } else {
                name.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("、")
}

fn event_clock(seconds: f64) -> String {
    let total = if seconds.is_finite() {
        seconds.trunc().max(0.0) as i64
    } else {
        0
    };
    format!("{:02}:{:02}", total / 60, total % 60)
}

#[derive(Debug, Clone, Copy)]
struct DateTimeFields {
    year: i64,
    month: i64,
    day: i64,
    hour: i64,
    minute: i64,
    second: i64,
}

fn clock(iso: &str) -> String {
    let Some((fields, offset_seconds)) = parse_iso_date(iso) else {
        return "--:--:--".to_owned();
    };
    let Some(offset_seconds) = offset_seconds else {
        return format!(
            "{:02}:{:02}:{:02}",
            fields.hour, fields.minute, fields.second
        );
    };
    let days = days_from_civil(fields.year, fields.month, fields.day);
    let epoch =
        days * 86_400 + fields.hour * 3_600 + fields.minute * 60 + fields.second - offset_seconds;
    local_clock(epoch).unwrap_or_else(|| "--:--:--".to_owned())
}

fn parse_iso_date(text: &str) -> Option<(DateTimeFields, Option<i64>)> {
    if text.len() < 10 {
        return None;
    }
    if text.as_bytes().get(4) != Some(&b'-') || text.as_bytes().get(7) != Some(&b'-') {
        return None;
    }
    let year = parse_digits(text.get(0..4)?)?;
    let month = parse_digits(text.get(5..7)?)?;
    let day = parse_digits(text.get(8..10)?)?;
    if !(1..=12).contains(&month) || day < 1 || day > days_in_month(year, month) {
        return None;
    }
    if text.len() == 10 {
        return Some((
            DateTimeFields {
                year,
                month,
                day,
                hour: 0,
                minute: 0,
                second: 0,
            },
            Some(0),
        ));
    }
    if !matches!(text.as_bytes().get(10), Some(b'T' | b' ')) || text.len() < 19 {
        return None;
    }
    if text.as_bytes().get(13) != Some(&b':') || text.as_bytes().get(16) != Some(&b':') {
        return None;
    }
    let hour = parse_digits(text.get(11..13)?)?;
    let minute = parse_digits(text.get(14..16)?)?;
    let second = parse_digits(text.get(17..19)?)?;
    if hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let mut position = 19;
    if text.as_bytes().get(position) == Some(&b'.') {
        position += 1;
        let fraction_start = position;
        while text
            .as_bytes()
            .get(position)
            .is_some_and(u8::is_ascii_digit)
        {
            position += 1;
        }
        if position == fraction_start {
            return None;
        }
    }
    let zone = text.get(position..)?;
    let offset_seconds = if zone.is_empty() {
        None
    } else if zone == "Z" {
        Some(0)
    } else {
        if zone.len() != 6 || !matches!(zone.as_bytes().first(), Some(b'+' | b'-')) {
            return None;
        }
        let zone_hour = parse_digits(zone.get(1..3)?)?;
        let zone_minute = parse_digits(zone.get(4..6)?)?;
        if zone.as_bytes().get(3) != Some(&b':') || zone_hour > 23 || zone_minute > 59 {
            return None;
        }
        let sign = if zone.starts_with('-') { -1 } else { 1 };
        Some(sign * (zone_hour * 3_600 + zone_minute * 60))
    };
    Some((
        DateTimeFields {
            year,
            month,
            day,
            hour,
            minute,
            second,
        },
        offset_seconds,
    ))
}

fn parse_digits(text: &str) -> Option<i64> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        _ => 0,
    }
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let adjusted_year = year - i64::from(month <= 2);
    let era = adjusted_year.div_euclid(400);
    let year_of_era = adjusted_year - era * 400;
    let adjusted_month = month + if month > 2 { -3 } else { 9 };
    let day_of_year = (153 * adjusted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

#[cfg(unix)]
fn local_clock(epoch: i64) -> Option<String> {
    use std::os::raw::{c_char, c_int, c_long};

    #[repr(C)]
    struct Tm {
        tm_sec: c_int,
        tm_min: c_int,
        tm_hour: c_int,
        tm_mday: c_int,
        tm_mon: c_int,
        tm_year: c_int,
        tm_wday: c_int,
        tm_yday: c_int,
        tm_isdst: c_int,
        tm_gmtoff: c_long,
        tm_zone: *const c_char,
    }

    unsafe extern "C" {
        fn localtime_r(time: *const i64, result: *mut Tm) -> *mut Tm;
    }

    let mut output = std::mem::MaybeUninit::<Tm>::uninit();
    // SAFETY: both pointers remain valid for the call and `Tm` follows the Unix C layout.
    let result = unsafe { localtime_r(&epoch, output.as_mut_ptr()) };
    if result.is_null() {
        return None;
    }
    // SAFETY: a non-null `localtime_r` result points to the initialized `output` above.
    let output = unsafe { output.assume_init() };
    Some(format!(
        "{:02}:{:02}:{:02}",
        output.tm_hour, output.tm_min, output.tm_sec
    ))
}

#[cfg(windows)]
fn local_clock(epoch: i64) -> Option<String> {
    use std::os::raw::c_int;

    #[repr(C)]
    struct Tm {
        tm_sec: c_int,
        tm_min: c_int,
        tm_hour: c_int,
        tm_mday: c_int,
        tm_mon: c_int,
        tm_year: c_int,
        tm_wday: c_int,
        tm_yday: c_int,
        tm_isdst: c_int,
    }

    unsafe extern "C" {
        #[link_name = "_localtime64_s"]
        fn localtime_s(result: *mut Tm, time: *const i64) -> c_int;
    }

    let mut output = std::mem::MaybeUninit::<Tm>::uninit();
    // SAFETY: both pointers remain valid for the call and `Tm` follows the Windows C layout.
    let status = unsafe { localtime_s(output.as_mut_ptr(), &epoch) };
    if status != 0 {
        return None;
    }
    // SAFETY: a zero `_localtime64_s` status means `output` was initialized.
    let output = unsafe { output.assume_init() };
    Some(format!(
        "{:02}:{:02}:{:02}",
        output.tm_hour, output.tm_min, output.tm_sec
    ))
}

#[cfg(not(any(unix, windows)))]
fn local_clock(_epoch: i64) -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::{
        BattleLiveViewInput, clock, event_view, live_view, record_view, summary_view, turn_view,
    };
    use crate::battle::record::tests::{battle, turn, unit};
    use crate::battle::record::types::{
        BattleRecordEvent, BattleRecordEventKind, BattleRuleHit, BattleTable, BattleTurnRecord,
        NumberChange, UnitChange, UnitSide,
    };

    #[test]
    fn turn_view_puts_the_target_hp_change_next_to_the_target_name() {
        let mut record = turn("角色甲", 2);
        record.changes = vec![
            UnitChange {
                side: UnitSide::Party,
                name: "角色甲".to_owned(),
                id: Some(9001),
                hp: Some(NumberChange { from: 50, to: 48 }),
                mp: None,
                status: None,
            },
            UnitChange {
                side: UnitSide::Enemy,
                name: "测试小怪".to_owned(),
                id: Some(9101),
                hp: Some(NumberChange { from: 200, to: 190 }),
                mp: None,
                status: None,
            },
        ];
        let view = turn_view(&record);
        assert_eq!(view.at_text, "1 秒");
        assert_eq!(
            view.line,
            "1 秒 角色甲 → 攻击 → 测试小怪(HP -10; 角色甲 HP -2)"
        );
        assert_eq!(view.basis, "规则 2");
        assert_eq!(view.skipped_text, "");
    }

    #[test]
    fn battle_hit_is_shown_with_amount_detail_and_counter() {
        let event = BattleRecordEvent {
            at: 12.5,
            kind: BattleRecordEventKind::Hit,
            actor: "测试首领".to_owned(),
            action: "攻击".to_owned(),
            target: "角色甲".to_owned(),
            detail: Some("Hit·毒".to_owned()),
            counter: true,
            value: Some(3),
            heal: false,
            magic: None,
        };
        let view = event_view(&event);
        assert_eq!(
            view.line,
            "00:12 测试首领 → 攻击 → 角色甲 -3 (Hit·毒)（反击）"
        );
        assert!(view.counter);
    }

    #[test]
    fn an_event_without_a_time_uses_the_pilot_clock_format_and_magic_is_optional() {
        let event = BattleRecordEvent {
            at: 65.0,
            kind: BattleRecordEventKind::Act,
            actor: "测试首领".to_owned(),
            action: "测试治疗术".to_owned(),
            target: "测试首领".to_owned(),
            detail: Some("不应显示".to_owned()),
            counter: false,
            value: None,
            heal: true,
            magic: Some(true),
        };
        assert_eq!(
            event_view(&event).line,
            "01:05 测试首领 → 测试治疗术 → 测试首领"
        );
    }

    #[test]
    fn record_and_summary_views_include_result_items_damage_and_rule_hits() {
        let mut record = battle();
        record.enemies = vec![
            unit(Some(Some(9101)), "测试小怪"),
            unit(Some(Some(9101)), "测试小怪"),
        ];
        record.table = BattleTable::Map {
            map_id: Some(9001),
            table: Some(2),
        };
        record.turns = vec![turn("角色甲", 2), turn("角色乙", 1)];
        record.summary.rules = vec![
            BattleRuleHit {
                actor: "角色甲".to_owned(),
                rule: 2,
                count: 1,
            },
            BattleRuleHit {
                actor: "角色乙".to_owned(),
                rule: 1,
                count: 1,
            },
        ];
        record.summary.items.increment("测试药");
        record.summary.damage_dealt = 20;
        record.summary.damage_taken = 2;
        record.seconds = 3;

        let view = record_view(&record);
        assert!(view.title.contains("第 1 场"));
        assert!(view.title.contains("测试小怪×2"));
        assert_eq!(view.table_text, "地图 9001 第 2 套");
        assert!(view.summary_text.contains("造成伤害 20,受到伤害 2"));
        assert!(view.summary_text.contains("道具:测试药×1"));
        assert_eq!(view.hits, ["角色甲 规则 2:1 次", "角色乙 规则 1:1 次"]);
        assert!(summary_view(&record).line.contains("测试小怪×2 赢 3 秒"));
    }

    #[test]
    fn live_view_keeps_only_the_last_ten_turns_and_twenty_events() {
        let turns: Vec<BattleTurnRecord> = (0..12).map(|_| turn("角色甲", 2)).collect();
        let events: Vec<BattleRecordEvent> = (0..22)
            .map(|index| BattleRecordEvent {
                at: f64::from(index),
                kind: BattleRecordEventKind::Act,
                actor: "测试小怪".to_owned(),
                action: "攻击".to_owned(),
                target: String::new(),
                detail: None,
                counter: false,
                value: None,
                heal: false,
                magic: None,
            })
            .collect();
        let view = live_view(BattleLiveViewInput {
            id: 1,
            kind: battle().kind,
            map_id: Some(9001),
            map_name: "测试山道",
            enemies: &[],
            party: &[],
            turns: &turns,
            events: &events,
        });
        assert_eq!(view.title, "普通战斗 · 地图 9001 测试山道");
        assert_eq!(view.turns.len(), 10);
        assert_eq!(view.events.len(), 20);
        assert_eq!(view.events[0].at_text, "00:02");
    }

    #[test]
    fn invalid_started_at_uses_the_placeholder_clock() {
        assert_eq!(clock("not a date"), "--:--:--");
    }
}
