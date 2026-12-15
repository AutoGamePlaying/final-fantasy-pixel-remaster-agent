//! Structural checks for chapter plan v2. This module deliberately has no game-data input: it
//! checks required fields, action/reference compatibility, reference-key shapes, contiguous
//! indexes and battle-rule syntax. Existence, walkability and trigger conditions belong to the
//! planner's data-backed submit gate. Problems are Chinese and locate the segment/station/field.
//!
//! Corresponds to `src/runner/plan/validate.ts` (`docs/rust-plan.md` §2).

use std::sync::OnceLock;

use ffpr_data::shared::format_js_number;
use ffpr_skills::battle::rules::parse_strategy;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::guide::{
    PLAN_EQUIP_MODES, PLAN_REFERENCE_KINDS, PLAN_ROW_MODES, PLAN_SKIPPED_KINDS,
    PLAN_STATION_ACTION_NAMES, PLAN_STATION_ACTIONS, PLAN_TURN_BACK_THENS,
};
use super::types::PlanStationAction;

/// Result of structural validation without loading game data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChapterValidation {
    pub ok: bool,
    pub problems: Vec<String>,
}

fn action_targets(action: PlanStationAction) -> Vec<&'static str> {
    PLAN_STATION_ACTIONS
        .iter()
        .find(|entry| entry.action == action)
        .map(|entry| entry.targets.iter().map(|kind| kind.as_str()).collect())
        .unwrap_or_default()
}

fn legal_values(values: &[&str]) -> String {
    format!("合法值：{}", values.join("、"))
}

fn js_number_string(value: &serde_json::Number) -> String {
    if let Some(i) = value.as_i64() {
        i.to_string()
    } else if let Some(u) = value.as_u64() {
        u.to_string()
    } else if let Some(f) = value.as_f64() {
        format_js_number(f)
    } else {
        value.to_string()
    }
}

/// Formats an optional JSON value identically to JavaScript's `String(value)`.
fn js_string(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_owned(),
        Some(Value::Null) => "null".to_owned(),
        Some(Value::Bool(flag)) => if *flag { "true" } else { "false" }.to_owned(),
        Some(Value::Number(number)) => js_number_string(number),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| match item {
                Value::Null => String::new(),
                other => js_string(Some(other)),
            })
            .collect::<Vec<_>>()
            .join(","),
        Some(Value::Object(_)) => "[object Object]".to_owned(),
    }
}

/// Formats a JSON value like JavaScript's `JSON.stringify(value)` (compact, JS numbers).
fn js_json_stringify(value: &Value) -> String {
    match value {
        Value::Null => "null".to_owned(),
        Value::Bool(flag) => if *flag { "true" } else { "false" }.to_owned(),
        Value::Number(number) => js_number_string(number),
        Value::String(_) => serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_owned()),
        Value::Array(items) => {
            let inner = items
                .iter()
                .map(js_json_stringify)
                .collect::<Vec<_>>()
                .join(",");
            format!("[{inner}]")
        }
        Value::Object(map) => {
            let inner = map
                .iter()
                .map(|(k, v)| {
                    let key = serde_json::to_string(k).unwrap_or_else(|_| "\"\"".to_owned());
                    format!("{key}:{}", js_json_stringify(v))
                })
                .collect::<Vec<_>>()
                .join(",");
            format!("{{{inner}}}")
        }
    }
}

fn unknown_action_problem(where_label: &str, value: Option<&Value>) -> String {
    let suffix = if value.is_none() {
        "；do 是必填字符串"
    } else {
        ""
    };
    format!(
        "{where_label}.do 不认识:{}{suffix}；{}",
        js_string(value),
        legal_values(&PLAN_STATION_ACTION_NAMES)
    )
}

fn turn_back_regex() -> &'static Regex {
    static REGEX: OnceLock<Regex> = OnceLock::new();
    REGEX.get_or_init(|| {
        // Infallible: constant regex verified by unit tests.
        match Regex::new(
            r"^[\s\u{FEFF}]*(party\.lowest_hp_pct|party\.mp_pct|party\.dead|item\.([^\r\n\u{2028}\u{2029}]+?))[\s\u{FEFF}]*(<=|>=|==|!=|<|>)[\s\u{FEFF}]*(-?[0-9]+(?:\.[0-9]+)?)[\s\u{FEFF}]*$",
        ) {
            Ok(compiled) => compiled,
            Err(_) => unreachable!("valid constant TURN_BACK regex"),
        }
    })
}

fn is_js_whitespace(ch: char) -> bool {
    ch.is_whitespace() || ch == '\u{FEFF}'
}

pub(crate) fn js_trim(input: &str) -> &str {
    input.trim_matches(is_js_whitespace)
}

pub(crate) fn as_js_integer_f64(value: Option<&Value>) -> Option<f64> {
    let number = value?.as_number()?;
    let float = number.as_f64()?;
    (float.is_finite() && float.fract() == 0.0).then_some(float)
}

pub(crate) fn as_safe_non_negative_i64(value: Option<&Value>) -> Option<i64> {
    let number = value?.as_number()?;
    if let Some(i) = number.as_i64() {
        return (i >= 0).then_some(i);
    }
    if let Some(u) = number.as_u64() {
        return i64::try_from(u).ok();
    }
    let float = number.as_f64()?;
    if float.is_finite() && float.fract() == 0.0 && (0.0..=9_007_199_254_740_991.0).contains(&float)
    {
        Some(float as i64)
    } else {
        None
    }
}

pub(crate) fn is_positive_integer(value: Option<&Value>) -> bool {
    as_js_integer_f64(value).is_some_and(|n| n > 0.0)
}

pub(crate) fn is_non_negative_integer(value: Option<&Value>) -> bool {
    as_js_integer_f64(value).is_some_and(|n| n >= 0.0)
}

fn is_positive_number(value: Option<&Value>) -> bool {
    value
        .and_then(Value::as_f64)
        .is_some_and(|n| n.is_finite() && n > 0.0)
}

fn is_non_empty_text(value: Option<&Value>) -> bool {
    value
        .and_then(Value::as_str)
        .is_some_and(|text| !js_trim(text).is_empty())
}

pub(crate) fn equals_i64(value: Option<&Value>, expected: i64) -> bool {
    let Some(number) = value.and_then(Value::as_number) else {
        return false;
    };
    if let Some(i) = number.as_i64() {
        i == expected
    } else if let Some(u) = number.as_u64() {
        i64::try_from(u).ok() == Some(expected)
    } else {
        number.as_f64() == Some(expected as f64)
    }
}

fn is_event_layer_filename(file: &str) -> bool {
    file.strip_suffix(".json")
        .is_some_and(|stem| !stem.is_empty() && !stem.contains('/') && !stem.contains('\\'))
}

fn check_optional_text(value: Option<&Value>, where_label: &str, problems: &mut Vec<String>) {
    if let Some(raw) = value
        && !raw.is_string()
    {
        problems.push(format!("{where_label} 要是字符串"));
    }
}

fn check_display_name(obj: &Map<String, Value>, where_label: &str, problems: &mut Vec<String>) {
    let Some(name) = obj.get("name") else {
        return;
    };
    if !is_non_empty_text(Some(name)) {
        problems.push(format!("{where_label}.name 要是非空字符串"));
    }
}

fn check_integer_field(
    value: Option<&Value>,
    field: &str,
    where_label: &str,
    problems: &mut Vec<String>,
    positive: bool,
) {
    let valid = if positive {
        is_positive_integer(value)
    } else {
        is_non_negative_integer(value)
    };
    if !valid {
        let qualifier = if positive { "正" } else { "0 以上的" };
        problems.push(format!("{where_label}.{field} 要是{qualifier}整数"));
    }
}

fn check_cell(value: Option<&Value>, where_label: &str, problems: &mut Vec<String>) {
    let valid = value.and_then(Value::as_array).is_some_and(|coords| {
        coords.len() == 2
            && coords
                .iter()
                .all(|coord| is_non_negative_integer(Some(coord)))
    });
    if !valid {
        problems.push(format!(
            "{where_label}.cell 要写成两个 0 以上整数组成的 [x,y]"
        ));
    }
}

fn check_reference(
    value: Option<&Value>,
    where_label: &str,
    allowed: &[&str],
    problems: &mut Vec<String>,
) {
    let Some(obj) = value.and_then(Value::as_object) else {
        problems.push(format!("{where_label}要写成游戏数据引用对象"));
        return;
    };
    check_display_name(obj, where_label, problems);
    let kind_val = obj.get("kind");
    let Some(kind) = kind_val
        .and_then(Value::as_str)
        .filter(|kind| PLAN_REFERENCE_KINDS.contains(kind))
    else {
        problems.push(format!(
            "{where_label}.kind 不认识:{}；{}",
            js_string(kind_val),
            legal_values(&PLAN_REFERENCE_KINDS)
        ));
        return;
    };
    if !allowed.contains(&kind) {
        problems.push(format!(
            "{where_label}.kind 不能用 {kind};这里能用:{}",
            allowed.join("、")
        ));
        return;
    }
    match kind {
        "map" => check_integer_field(obj.get("mapId"), "mapId", where_label, problems, true),
        "event" | "npc" => {
            check_integer_field(obj.get("mapId"), "mapId", where_label, problems, true);
            check_integer_field(
                obj.get("entityId"),
                "entityId",
                where_label,
                problems,
                false,
            );
            if !obj
                .get("file")
                .and_then(Value::as_str)
                .is_some_and(is_event_layer_filename)
            {
                problems.push(format!(
                    "{where_label}.file 要写成不带路径的事件层 .json 文件名"
                ));
            }
        }
        "chest" => {
            check_integer_field(obj.get("mapId"), "mapId", where_label, problems, true);
            check_integer_field(obj.get("flagId"), "flagId", where_label, problems, false);
        }
        "hiddenItem" => {
            check_integer_field(obj.get("mapId"), "mapId", where_label, problems, true);
            let has_flag = obj.contains_key("flagId");
            let has_cell = obj.contains_key("cell");
            if has_flag == has_cell {
                problems.push(format!(
                    "{where_label}要在 flagId 和 cell 中恰写一个;无旗标的隐藏道具才用 cell"
                ));
            }
            if has_flag {
                check_integer_field(obj.get("flagId"), "flagId", where_label, problems, false);
            }
            if has_cell {
                check_cell(obj.get("cell"), where_label, problems);
            }
            if let Some(content_id) = obj.get("contentId") {
                if has_flag {
                    problems.push(format!(
                        "{where_label}.contentId 只能和无旗标的 cell 键一起写"
                    ));
                }
                check_integer_field(Some(content_id), "contentId", where_label, problems, true);
            }
        }
        "shop" => check_integer_field(obj.get("shopId"), "shopId", where_label, problems, true),
        "boss" => check_integer_field(obj.get("groupId"), "groupId", where_label, problems, true),
        "exit" => {
            check_integer_field(obj.get("mapId"), "mapId", where_label, problems, true);
            check_cell(obj.get("cell"), where_label, problems);
            if let Some(to_map) = obj.get("toMap") {
                check_integer_field(Some(to_map), "toMap", where_label, problems, true);
            }
            if let Some(to_point) = obj.get("toPoint") {
                check_integer_field(Some(to_point), "toPoint", where_label, problems, false);
                if !obj.contains_key("toMap") {
                    problems.push(format!("{where_label}.toPoint 必须和 toMap 一起写"));
                }
            }
        }
        "savePoint" | "restorePoint" => {
            check_integer_field(obj.get("mapId"), "mapId", where_label, problems, true);
            check_cell(obj.get("cell"), where_label, problems);
        }
        _ => {}
    }
}

/// Returns whether a JSON value is a structurally valid [`StationTarget`](super::StationTarget).
pub fn is_station_target(value: &Value) -> bool {
    let mut problems = Vec::new();
    check_reference(Some(value), "target", &PLAN_REFERENCE_KINDS, &mut problems);
    problems.is_empty()
}

fn check_map_list(value: Option<&Value>, where_label: &str, problems: &mut Vec<String>) {
    let Some(maps) = value.and_then(Value::as_array) else {
        problems.push(format!("{where_label}.maps 要写成数组"));
        return;
    };
    for (index, map_id) in maps.iter().enumerate() {
        if !is_positive_integer(Some(map_id)) {
            problems.push(format!("{where_label}.maps[{index}] 要是正整数地图号"));
        }
    }
}

fn check_tables(value: Option<&Value>, where_label: &str, problems: &mut Vec<String>) {
    let Some(tables) = value.and_then(Value::as_array) else {
        problems.push(format!("{where_label}.tables 要写成数组"));
        return;
    };
    if tables.is_empty() || tables.len() > 3 {
        problems.push(format!(
            "{where_label}.tables 要有 1 到 3 套规则表,实际 {} 套",
            tables.len()
        ));
    }
    for (index, table) in tables.iter().enumerate() {
        if let Err(table_problems) = parse_strategy(table) {
            for problem in table_problems {
                problems.push(format!("{where_label}.tables[{index}]:{problem}"));
            }
        }
    }
}

fn check_purchases(value: Option<&Value>, where_label: &str, problems: &mut Vec<String>) {
    let Some(items) = value.and_then(Value::as_array) else {
        problems.push(format!("{where_label}要写成数组"));
        return;
    };
    for (index, raw) in items.iter().enumerate() {
        let label = format!("{where_label}[{index}]");
        let Some(obj) = raw.as_object() else {
            problems.push(format!("{label}不是对象"));
            continue;
        };
        if !is_non_empty_text(obj.get("item")) {
            problems.push(format!("{label}.item 要是非空字符串"));
        }
        if !is_positive_integer(obj.get("count")) {
            problems.push(format!("{label}.count 要是正整数"));
        }
    }
}

/// Departure purchases must name their shop; the optional clerk must be an NPC reference.
fn check_prep_purchases(value: Option<&Value>, where_label: &str, problems: &mut Vec<String>) {
    let Some(items) = value.and_then(Value::as_array) else {
        problems.push(format!("{where_label}要写成数组"));
        return;
    };
    for (index, raw) in items.iter().enumerate() {
        let label = format!("{where_label}[{index}]");
        let Some(obj) = raw.as_object() else {
            problems.push(format!("{label}不是对象"));
            continue;
        };
        if !is_non_empty_text(obj.get("item")) {
            problems.push(format!("{label}.item 要是非空字符串"));
        }
        if !is_positive_integer(obj.get("count")) {
            problems.push(format!("{label}.count 要是正整数"));
        }
        check_reference(
            obj.get("shop"),
            &format!("{label}.shop"),
            &["shop"],
            problems,
        );
        if let Some(clerk) = obj.get("clerk") {
            check_reference(Some(clerk), &format!("{label}.clerk"), &["npc"], problems);
        }
    }
}

fn check_prep(value: Option<&Value>, where_label: &str, problems: &mut Vec<String>) {
    let Some(obj) = value.and_then(Value::as_object) else {
        problems.push(format!("{where_label}.prep 要写成对象"));
        return;
    };
    match obj.get("jobs").and_then(Value::as_array) {
        None => problems.push(format!("{where_label}.prep.jobs 要写成数组")),
        Some(jobs) => {
            for (index, raw) in jobs.iter().enumerate() {
                let label = format!("{where_label}.prep.jobs[{index}]");
                let Some(job) = raw.as_object() else {
                    problems.push(format!("{label}不是对象"));
                    continue;
                };
                if !is_non_empty_text(job.get("member")) {
                    problems.push(format!("{label}.member 要是非空字符串"));
                }
                if !is_non_empty_text(job.get("job")) {
                    problems.push(format!("{label}.job 要是非空字符串"));
                }
                if let Some(abilities) = job.get("abilities") {
                    let valid = abilities.as_array().is_some_and(|list| {
                        list.iter().all(|entry| is_non_empty_text(Some(entry)))
                    });
                    if !valid {
                        problems.push(format!("{label}.abilities 要是非空字符串的数组"));
                    }
                }
            }
        }
    }
    let equip = obj.get("equip");
    if !matches!(equip.and_then(Value::as_str), Some("optimize" | "keep")) {
        problems.push(format!(
            "{where_label}.prep.equip 只能是 optimize 或 keep；收到 {}；{}",
            js_string(equip),
            legal_values(&PLAN_EQUIP_MODES)
        ));
    }
    check_prep_purchases(obj.get("buy"), &format!("{where_label}.prep.buy"), problems);
    match obj.get("rows").and_then(Value::as_array) {
        None => problems.push(format!("{where_label}.prep.rows 要写成数组")),
        Some(rows) => {
            for (index, raw) in rows.iter().enumerate() {
                let label = format!("{where_label}.prep.rows[{index}]");
                let Some(row_obj) = raw.as_object() else {
                    problems.push(format!("{label}不是对象"));
                    continue;
                };
                if !is_non_empty_text(row_obj.get("member")) {
                    problems.push(format!("{label}.member 要是非空字符串"));
                }
                let row_val = row_obj.get("row");
                if !matches!(row_val.and_then(Value::as_str), Some("front" | "back")) {
                    problems.push(format!(
                        "{label}.row 只能是 front 或 back；收到 {}；{}",
                        js_string(row_val),
                        legal_values(&PLAN_ROW_MODES)
                    ));
                }
            }
        }
    }
}

fn check_id_array(value: Option<&Value>, where_label: &str, problems: &mut Vec<String>) -> usize {
    let Some(ids) = value
        .and_then(Value::as_array)
        .filter(|arr| !arr.is_empty())
    else {
        problems.push(format!("{where_label} 要写成非空数组"));
        return 0;
    };
    for (index, id) in ids.iter().enumerate() {
        if !is_positive_integer(Some(id)) {
            problems.push(format!("{where_label}[{index}] 要是正整数编号"));
        }
    }
    1
}

fn check_until(value: Option<&Value>, where_label: &str, problems: &mut Vec<String>) {
    let Some(obj) = value.and_then(Value::as_object) else {
        problems.push(format!("{where_label}.until 要写成对象"));
        return;
    };
    let mut targets = 0usize;
    if let Some(bestiary) = obj.get("bestiary") {
        targets += check_id_array(
            Some(bestiary),
            &format!("{where_label}.until.bestiary"),
            problems,
        );
    }
    if let Some(blue_magic) = obj.get("blueMagic") {
        targets += check_id_array(
            Some(blue_magic),
            &format!("{where_label}.until.blueMagic"),
            problems,
        );
    }
    if let Some(battles) = obj.get("battles") {
        if !is_positive_integer(Some(battles)) {
            problems.push(format!("{where_label}.until.battles 要是正整数"));
        } else {
            targets += 1;
        }
    }
    if let Some(minutes) = obj.get("minutes") {
        if !is_positive_number(Some(minutes)) {
            problems.push(format!("{where_label}.until.minutes 要是正数"));
        } else {
            targets += 1;
        }
    }
    if targets == 0 {
        problems.push(format!(
            "{where_label}.until 至少要写 bestiary、blueMagic、battles、minutes 中的一项"
        ));
    }
}

fn action_of(value: Option<&Value>) -> Option<PlanStationAction> {
    value
        .and_then(Value::as_str)
        .and_then(PlanStationAction::parse)
}

fn check_station(value: &Value, where_label: &str, index: i64, problems: &mut Vec<String>) {
    let Some(obj) = value.as_object() else {
        problems.push(format!("{where_label}不是对象"));
        return;
    };
    if !equals_i64(obj.get("index"), index) {
        problems.push(format!(
            "{where_label}.index 要是 {index},实际 {}",
            js_string(obj.get("index"))
        ));
    }
    let action = action_of(obj.get("do"));
    if action.is_none() {
        problems.push(unknown_action_problem(where_label, obj.get("do")));
    }
    let allowed: Vec<&str> = match action {
        None => PLAN_REFERENCE_KINDS.to_vec(),
        Some(act) => action_targets(act),
    };
    check_reference(
        obj.get("target"),
        &format!("{where_label}.target"),
        &allowed,
        problems,
    );
    check_optional_text(obj.get("why"), &format!("{where_label}.why"), problems);
    if obj.contains_key("choose") && action != Some(PlanStationAction::Choose) {
        problems.push(format!("{where_label}.choose 只有 do=choose 才能写"));
    }
    if action == Some(PlanStationAction::Choose) {
        let choose = obj.get("choose");
        let valid = is_non_negative_integer(choose) || is_non_empty_text(choose);
        if !valid {
            problems.push(format!(
                "{where_label}.choose 要写 0 开始的选项序号或非空选项文字"
            ));
        }
    }
    if obj.contains_key("until") && action != Some(PlanStationAction::Grind) {
        problems.push(format!("{where_label}.until 只有 do=grind 才能写"));
    }
    if action == Some(PlanStationAction::Grind) {
        check_until(obj.get("until"), where_label, problems);
    }
    if action == Some(PlanStationAction::Buy) {
        match obj.get("items").and_then(Value::as_array) {
            Some(items) if !items.is_empty() => {
                check_purchases(obj.get("items"), &format!("{where_label}.items"), problems);
            }
            _ => problems.push(format!("{where_label}.items 在 do=buy 时要写成非空数组")),
        }
    } else if obj.contains_key("items") {
        problems.push(format!("{where_label}.items 只有 do=buy 才能写"));
    }
    if let Some(optional) = obj.get("optional")
        && !optional.is_boolean()
    {
        problems.push(format!("{where_label}.optional 要是布尔值"));
    }
    if let Some(book) = obj.get("book") {
        match book.as_object() {
            None => problems.push(format!("{where_label}.book 要写成 {{section,index}}")),
            Some(book_obj) => {
                if !is_non_empty_text(book_obj.get("section")) {
                    problems.push(format!("{where_label}.book.section 要是非空字符串"));
                }
                check_integer_field(
                    book_obj.get("index"),
                    "index",
                    &format!("{where_label}.book"),
                    problems,
                    false,
                );
            }
        }
    }
}

fn check_battles(value: Option<&Value>, where_label: &str, problems: &mut Vec<String>) {
    let Some(battles) = value.and_then(Value::as_array) else {
        problems.push(format!("{where_label}.battle 要写成数组"));
        return;
    };
    for (index, raw) in battles.iter().enumerate() {
        let label = format!("{where_label}.battle[{index}]");
        let Some(obj) = raw.as_object() else {
            problems.push(format!("{label}不是对象"));
            continue;
        };
        check_map_list(obj.get("maps"), &label, problems);
        check_tables(obj.get("tables"), &label, problems);
    }
}

fn check_bosses(value: Option<&Value>, where_label: &str, problems: &mut Vec<String>) {
    let Some(bosses) = value.and_then(Value::as_array) else {
        problems.push(format!("{where_label}.bosses 要写成数组"));
        return;
    };
    for (index, raw) in bosses.iter().enumerate() {
        let label = format!("{where_label}.bosses[{index}]");
        let Some(obj) = raw.as_object() else {
            problems.push(format!("{label}不是对象"));
            continue;
        };
        check_reference(
            obj.get("target"),
            &format!("{label}.target"),
            &["boss"],
            problems,
        );
        if !obj.get("healFirst").is_some_and(Value::is_boolean) {
            problems.push(format!("{label}.healFirst 要是布尔值"));
        }
        if !matches!(obj.get("saveFirst"), Some(Value::Null)) {
            check_reference(
                obj.get("saveFirst"),
                &format!("{label}.saveFirst"),
                &["savePoint"],
                problems,
            );
        }
        check_tables(obj.get("tables"), &label, problems);
        check_optional_text(obj.get("notes"), &format!("{label}.notes"), problems);
    }
}

fn check_turn_back(value: Option<&Value>, where_label: &str, problems: &mut Vec<String>) {
    let Some(entries) = value.and_then(Value::as_array) else {
        problems.push(format!("{where_label}.turnBack 要写成数组"));
        return;
    };
    for (index, raw) in entries.iter().enumerate() {
        let label = format!("{where_label}.turnBack[{index}]");
        let Some(obj) = raw.as_object() else {
            problems.push(format!("{label}不是对象"));
            continue;
        };
        let when_val = obj.get("when");
        match when_val.and_then(Value::as_str) {
            Some(when) if !js_trim(when).is_empty() => match turn_back_regex().captures(when) {
                None => {
                    problems.push(format!(
                        "{label}.when 看不懂:{when}；要写成「左值 比较符 数字」，左值只能是 \
party.lowest_hp_pct、party.mp_pct、party.dead 或 item.道具名，比较符为 \
<=、>=、==、!=、<、>；例如 party.lowest_hp_pct < 30。turnBack 只用于回头治疗，\
不能写 station-error，也不能跳过失败站"
                    ));
                }
                Some(captures) => {
                    let kind = captures.get(1).map(|m| m.as_str()).unwrap_or("");
                    let number = captures
                        .get(4)
                        .and_then(|m| m.as_str().parse::<f64>().ok())
                        .unwrap_or(f64::NAN);
                    if (kind == "party.lowest_hp_pct" || kind == "party.mp_pct")
                        && !(0.0..=100.0).contains(&number)
                    {
                        problems.push(format!("{label}.when 的百分比要在 0 到 100 之间"));
                    }
                    if kind == "party.dead"
                        && (!number.is_finite() || number.fract() != 0.0 || number < 0.0)
                    {
                        problems.push(format!("{label}.when 的倒下人数要是 0 以上的整数"));
                    }
                    if kind.starts_with("item.") && number < 0.0 {
                        problems.push(format!("{label}.when 的道具数量不能是负数"));
                    }
                }
            },
            _ => problems.push(format!("{label}.when 要是非空字符串")),
        }
        let then_val = obj.get("then");
        if then_val.and_then(Value::as_str) != Some("heal-and-continue") {
            problems.push(format!(
                "{label}.then 只能是 heal-and-continue；收到 {}；{}；整章执行不会重规划",
                js_string(then_val),
                legal_values(&PLAN_TURN_BACK_THENS)
            ));
        }
    }
}

fn check_dropped(value: Option<&Value>, where_label: &str, problems: &mut Vec<String>) {
    let Some(raw_dropped) = value else {
        return;
    };
    let Some(entries) = raw_dropped.as_array() else {
        problems.push(format!("{where_label}.dropped 要写成数组"));
        return;
    };
    for (index, raw) in entries.iter().enumerate() {
        let label = format!("{where_label}.dropped[{index}]");
        let Some(obj) = raw.as_object() else {
            problems.push(format!("{label}不是对象"));
            continue;
        };
        let action = action_of(obj.get("do"));
        if action.is_none() {
            problems.push(unknown_action_problem(&label, obj.get("do")));
        }
        let allowed: Vec<&str> = match action {
            None => PLAN_REFERENCE_KINDS.to_vec(),
            Some(act) => action_targets(act),
        };
        check_reference(
            obj.get("target"),
            &format!("{label}.target"),
            &allowed,
            problems,
        );
        if !is_non_empty_text(obj.get("why")) {
            problems.push(format!("{label}.why 要写清楚为什么不做这一站"));
        }
    }
}

const SEGMENT_REQUIRED_FIELDS: [(&str, &str); 9] = [
    ("version", "数值 2"),
    ("index", "从 0 连续的整数段下标"),
    ("section", "非空字符串"),
    ("goal", "非空字符串"),
    ("prep", "对象"),
    ("stations", "数组"),
    ("battle", "数组"),
    ("bosses", "数组"),
    ("turnBack", "数组"),
];

fn check_segment(value: &Value, index: i64, problems: &mut Vec<String>) {
    let where_label = format!("第 {} 段", index + 1);
    let Some(obj) = value.as_object() else {
        problems.push(format!("{where_label}不是对象"));
        return;
    };
    let missing: Vec<String> = SEGMENT_REQUIRED_FIELDS
        .iter()
        .filter(|(field, _)| !obj.contains_key(*field))
        .map(|(field, kind)| format!("{field}（{kind}）"))
        .collect();
    if !missing.is_empty() {
        problems.push(format!(
            "{where_label}缺 {}，每段的结构见 submit_chapter_plan 工具说明",
            missing.join("、")
        ));
    }
    if let Some(version) = obj.get("version")
        && !equals_i64(Some(version), 2)
    {
        problems.push(format!("{where_label}.version 要是 2"));
    }
    if let Some(seg_index) = obj.get("index")
        && !equals_i64(Some(seg_index), index)
    {
        problems.push(format!(
            "{where_label}.index 要是 {index},实际 {}",
            js_json_stringify(seg_index)
        ));
    }
    if let Some(section) = obj.get("section")
        && !is_non_empty_text(Some(section))
    {
        problems.push(format!("{where_label}.section 要是非空字符串"));
    }
    if let Some(goal) = obj.get("goal")
        && !is_non_empty_text(Some(goal))
    {
        problems.push(format!("{where_label}.goal 要是非空字符串"));
    }
    check_optional_text(obj.get("notes"), &format!("{where_label}.notes"), problems);
    if let Some(prep) = obj.get("prep") {
        check_prep(Some(prep), &where_label, problems);
    }
    if let Some(stations) = obj.get("stations") {
        match stations.as_array() {
            None => problems.push(format!("{where_label}.stations 要写成数组")),
            Some(list) => {
                for (station_index, raw) in list.iter().enumerate() {
                    let station_i64 = station_index as i64;
                    check_station(
                        raw,
                        &format!("{where_label}第 {} 站", station_index + 1),
                        station_i64,
                        problems,
                    );
                }
            }
        }
    }
    if let Some(battle) = obj.get("battle") {
        check_battles(Some(battle), &where_label, problems);
    }
    if let Some(bosses) = obj.get("bosses") {
        check_bosses(Some(bosses), &where_label, problems);
    }
    if let Some(turn_back) = obj.get("turnBack") {
        check_turn_back(Some(turn_back), &where_label, problems);
    }
    check_dropped(obj.get("dropped"), &where_label, problems);
}

fn check_growth(value: Option<&Value>, segment_count: usize, problems: &mut Vec<String>) {
    let Some(entries) = value.and_then(Value::as_array) else {
        problems.push("growth 要写成数组".to_owned());
        return;
    };
    let upper = segment_count.saturating_sub(1);
    for (index, raw) in entries.iter().enumerate() {
        let where_label = format!("growth[{index}]");
        let Some(obj) = raw.as_object() else {
            problems.push(format!("{where_label}不是对象"));
            continue;
        };
        let valid_before = as_js_integer_f64(obj.get("before"))
            .is_some_and(|n| n >= 0.0 && n < segment_count as f64);
        if !valid_before {
            problems.push(format!("{where_label}.before 要在 0 到 {upper} 之间"));
        }
        if !obj.contains_key("level") && !obj.contains_key("gil") {
            problems.push(format!("{where_label}至少要写 level 或 gil 一个目标"));
        }
        if let Some(level) = obj.get("level")
            && !is_positive_integer(Some(level))
        {
            problems.push(format!("{where_label}.level 要是正整数"));
        }
        if let Some(gil) = obj.get("gil")
            && !is_positive_integer(Some(gil))
        {
            problems.push(format!("{where_label}.gil 要是正整数"));
        }
        check_reference(
            obj.get("where"),
            &format!("{where_label}.where"),
            &["map"],
            problems,
        );
        if !is_non_empty_text(obj.get("why")) {
            problems.push(format!("{where_label}.why 要写清楚为什么刷"));
        }
        if !is_positive_number(obj.get("maxMinutes")) {
            problems.push(format!("{where_label}.maxMinutes 要是正数"));
        }
    }
}

fn check_fallback(value: Option<&Value>, problems: &mut Vec<String>) {
    let Some(obj) = value.and_then(Value::as_object) else {
        problems.push("fallback 要写成对象".to_owned());
        return;
    };
    if !as_js_integer_f64(obj.get("retries")).is_some_and(|n| (0.0..=3.0).contains(&n)) {
        problems.push("fallback.retries 要是 0 到 3 的整数".to_owned());
    }
    match obj.get("bossLost").and_then(Value::as_object) {
        None => problems.push("fallback.bossLost 要写成对象".to_owned()),
        Some(boss_lost) => {
            if !is_positive_integer(boss_lost.get("levels")) {
                problems.push("fallback.bossLost.levels 要是正整数".to_owned());
            }
            if !matches!(boss_lost.get("where"), Some(Value::Null)) {
                check_reference(
                    boss_lost.get("where"),
                    "fallback.bossLost.where",
                    &["map"],
                    problems,
                );
            }
            if !as_js_integer_f64(boss_lost.get("tries")).is_some_and(|n| (0.0..=3.0).contains(&n))
            {
                problems.push("fallback.bossLost.tries 要是 0 到 3 的整数".to_owned());
            }
        }
    }
    if !obj.get("skipOptional").is_some_and(Value::is_boolean) {
        problems.push("fallback.skipOptional 要是布尔值".to_owned());
    }
    if !obj
        .get("healBelowPct")
        .and_then(Value::as_f64)
        .is_some_and(|n| n.is_finite() && (10.0..=60.0).contains(&n))
    {
        problems.push("fallback.healBelowPct 要是 10 到 60 之间的数".to_owned());
    }
}

fn check_skipped(value: Option<&Value>, problems: &mut Vec<String>) {
    let Some(raw_skipped) = value else {
        return;
    };
    let Some(entries) = raw_skipped.as_array() else {
        problems.push("skipped 要写成数组".to_owned());
        return;
    };
    for (index, raw) in entries.iter().enumerate() {
        let where_label = format!("skipped[{index}]");
        let Some(obj) = raw.as_object() else {
            problems.push(format!("{where_label}不是对象"));
            continue;
        };
        if !is_non_empty_text(obj.get("why")) {
            problems.push(format!("{where_label}.why 要写清楚为什么跳过"));
        }
        check_display_name(obj, &where_label, problems);
        let kind_val = obj.get("kind");
        match kind_val.and_then(Value::as_str) {
            Some("bestiary") => check_integer_field(
                obj.get("monsterId"),
                "monsterId",
                &where_label,
                problems,
                true,
            ),
            Some("blueMagic") => check_integer_field(
                obj.get("contentId"),
                "contentId",
                &where_label,
                problems,
                true,
            ),
            Some("hidden") => check_reference(
                obj.get("target"),
                &format!("{where_label}.target"),
                &["hiddenItem"],
                problems,
            ),
            Some("chest") => check_reference(
                obj.get("target"),
                &format!("{where_label}.target"),
                &["chest"],
                problems,
            ),
            Some("shop") => check_reference(
                obj.get("target"),
                &format!("{where_label}.target"),
                &["shop"],
                problems,
            ),
            Some("boss") => check_reference(
                obj.get("target"),
                &format!("{where_label}.target"),
                &["boss"],
                problems,
            ),
            _ => problems.push(format!(
                "{where_label}.kind 不认识:{}；{}",
                js_string(kind_val),
                legal_values(&PLAN_SKIPPED_KINDS)
            )),
        }
    }
}

/// Validates a single segment JSON value against its expected 0-based `index`.
pub fn validate_segment_plan(plan: &Value, index: i64) -> ChapterValidation {
    let mut problems = Vec::new();
    if index < 0 {
        problems.push("段下标要是 0 以上的整数".to_owned());
    } else {
        check_segment(plan, index, &mut problems);
    }
    ChapterValidation {
        ok: problems.is_empty(),
        problems,
    }
}

/// Returns whether a JSON value is a structurally valid [`SegmentPlan`](super::SegmentPlan).
pub fn is_segment_plan(value: &Value) -> bool {
    let Some(obj) = value.as_object() else {
        return false;
    };
    let Some(index) = as_safe_non_negative_i64(obj.get("index")) else {
        return false;
    };
    validate_segment_plan(value, index).ok
}

/// Validate only what can be decided without loading any game data.
pub fn validate_chapter_plan(plan: &Value) -> ChapterValidation {
    let Some(obj) = plan.as_object() else {
        return ChapterValidation {
            ok: false,
            problems: vec!["章计划要是 JSON 对象".to_owned()],
        };
    };
    let mut problems = Vec::new();
    if !equals_i64(obj.get("version"), 2) {
        problems.push("version 要是 2".to_owned());
    }
    if !is_positive_integer(obj.get("chapter")) {
        problems.push("chapter 要是正整数".to_owned());
    }
    if !is_non_empty_text(obj.get("goal")) {
        problems.push("goal 要是非空字符串".to_owned());
    }
    check_reference(obj.get("endEvent"), "endEvent", &["event"], &mut problems);
    check_optional_text(obj.get("notes"), "notes", &mut problems);
    let segment_count = match obj.get("segments").and_then(Value::as_array) {
        None => {
            problems.push("segments 要写成数组".to_owned());
            0
        }
        Some(segments) => {
            if segments.is_empty() {
                problems.push("segments 至少要有一段".to_owned());
            }
            for (index, segment) in segments.iter().enumerate() {
                check_segment(segment, index as i64, &mut problems);
            }
            segments.len()
        }
    };
    check_growth(obj.get("growth"), segment_count, &mut problems);
    check_fallback(obj.get("fallback"), &mut problems);
    check_skipped(obj.get("skipped"), &mut problems);
    ChapterValidation {
        ok: problems.is_empty(),
        problems,
    }
}

/// Returns whether a JSON value is a structurally valid [`ChapterPlan`](super::ChapterPlan).
pub fn is_chapter_plan(value: &Value) -> bool {
    validate_chapter_plan(value).ok
}

#[cfg(test)]
mod tests {
    use serde_json::{Map, Value, json};

    use super::{
        ChapterValidation, is_segment_plan, is_station_target, validate_chapter_plan,
        validate_segment_plan,
    };
    use crate::plan::guide::{
        PLAN_REFERENCE_KINDS, PLAN_SKIPPED_KINDS, PLAN_STATION_ACTION_NAMES,
        chapter_plan_structure_guide, minimal_chapter_plan_example,
    };
    use crate::plan::testing::{segment_of_mut, station_of_mut, valid_plan_value};

    fn problems_of(plan: &Value) -> Vec<String> {
        validate_chapter_plan(plan).problems
    }

    fn assert_problem(plan: &Value, expected: &str) {
        let problems = problems_of(plan);
        assert!(
            problems.iter().any(|problem| problem.contains(expected)),
            "没有找到「{expected}」:\n{}",
            problems.join("\n")
        );
    }

    fn array_record_mut(value: &mut Value, index: usize) -> &mut Map<String, Value> {
        value
            .as_array_mut()
            .and_then(|arr| arr.get_mut(index))
            .and_then(Value::as_object_mut)
            .expect("array element must be object")
    }

    #[test]
    fn valid_crafted_v2_chapter_plan_passes_structural_validation() {
        let plan = valid_plan_value();
        assert_eq!(
            validate_chapter_plan(&plan),
            ChapterValidation {
                ok: true,
                problems: Vec::new(),
            }
        );
    }

    #[test]
    fn non_object_and_chapter_required_fields_report_chinese_problems() {
        assert_eq!(problems_of(&Value::Null), vec!["章计划要是 JSON 对象"]);
        let mut plan = valid_plan_value();
        let obj = plan.as_object_mut().expect("plan object");
        obj.insert("version".to_owned(), json!(1));
        obj.insert("chapter".to_owned(), json!(0));
        obj.insert("goal".to_owned(), json!(""));
        obj.insert("notes".to_owned(), json!(3));
        for field in [
            "version 要是 2",
            "chapter 要是正整数",
            "goal 要是非空字符串",
            "notes 要是字符串",
        ] {
            assert_problem(&plan, field);
        }
    }

    #[test]
    fn chapter_plan_must_include_end_event_reference() {
        let mut plan = valid_plan_value();
        plan.as_object_mut()
            .expect("plan object")
            .remove("endEvent");
        assert_problem(&plan, "endEvent要写成游戏数据引用对象");
        plan.as_object_mut().expect("plan object").insert(
            "endEvent".to_owned(),
            json!({ "kind": "boss", "groupId": 9 }),
        );
        assert_problem(&plan, "endEvent.kind 不能用 boss");
    }

    #[test]
    fn segment_and_station_indexes_must_be_contiguous_from_zero() {
        let mut plan = valid_plan_value();
        segment_of_mut(&mut plan, 1).insert("index".to_owned(), json!(2));
        station_of_mut(&mut plan, 1, 0).insert("index".to_owned(), json!(0));
        assert_problem(&plan, "第 2 段.index 要是 1");
        assert_problem(&plan, "第 1 段第 2 站.index 要是 1");
    }

    #[test]
    fn station_actions_and_reference_kinds_must_be_valid_and_compatible() {
        let mut plan = valid_plan_value();
        station_of_mut(&mut plan, 0, 0).insert("do".to_owned(), json!("switch"));
        station_of_mut(&mut plan, 1, 0).insert(
            "target".to_owned(),
            json!({ "kind": "npc", "mapId": 9001, "file": "ev_test.json", "entityId": 1 }),
        );
        assert_problem(&plan, "第 1 段第 1 站.do 不认识:switch");
        assert_problem(&plan, "第 1 段第 2 站.target.kind 不能用 npc");
    }

    #[test]
    fn every_reference_kind_validates_its_own_ids_and_file_format() {
        let cases = [
            (
                "地图号",
                0usize,
                json!({ "kind": "map", "mapId": 0 }),
                "mapId",
            ),
            (
                "事件层文件",
                2,
                json!({ "kind": "event", "mapId": 9001, "file": "../ev_test.json", "entityId": 7 }),
                "file",
            ),
            (
                "NPC 实体号",
                6,
                json!({ "kind": "npc", "mapId": 9001, "file": "ev_test.json", "entityId": -1 }),
                "entityId",
            ),
            (
                "宝箱旗标",
                3,
                json!({ "kind": "chest", "mapId": 9002, "flagId": -1 }),
                "flagId",
            ),
            (
                "隐藏道具键二选一",
                4,
                json!({ "kind": "hiddenItem", "mapId": 9002, "flagId": 8, "cell": [4, 6] }),
                "恰写一个",
            ),
            (
                "无旗标隐藏道具的内容号",
                5,
                json!({ "kind": "hiddenItem", "mapId": 9002, "cell": [4, 6], "contentId": 0 }),
                "contentId",
            ),
            (
                "商店号",
                8,
                json!({ "kind": "shop", "shopId": 0 }),
                "shopId",
            ),
            (
                "遇敌组号",
                13,
                json!({ "kind": "boss", "groupId": 0 }),
                "groupId",
            ),
            (
                "出口格子",
                1,
                json!({ "kind": "exit", "mapId": 9001, "cell": [10, -1] }),
                "cell",
            ),
            (
                "出口落点必须依附目标地图",
                1,
                json!({ "kind": "exit", "mapId": 9001, "cell": [10, 20], "toPoint": 2 }),
                "toPoint 必须和 toMap 一起写",
            ),
            (
                "存档点地图",
                10,
                json!({ "kind": "savePoint", "mapId": 0, "cell": [8, 9] }),
                "mapId",
            ),
            (
                "回复点格子",
                9,
                json!({ "kind": "restorePoint", "mapId": 9002, "cell": [3] }),
                "cell",
            ),
        ];
        for (name, station, target, field) in cases {
            let mut plan = valid_plan_value();
            station_of_mut(&mut plan, station, 0).insert("target".to_owned(), target);
            assert_problem(&plan, &format!("第 1 段第 {} 站", station + 1));
            assert_problem(&plan, field);
            let _ = name;
        }
    }

    #[test]
    fn choose_buy_and_optional_fields_match_their_actions() {
        let mut plan = valid_plan_value();
        station_of_mut(&mut plan, 0, 0).insert("choose".to_owned(), json!(0));
        station_of_mut(&mut plan, 7, 0).insert("choose".to_owned(), json!(-1));
        station_of_mut(&mut plan, 0, 0).insert("items".to_owned(), json!([]));
        station_of_mut(&mut plan, 8, 0)
            .insert("items".to_owned(), json!([{ "item": "", "count": 0 }]));
        station_of_mut(&mut plan, 0, 0).insert("optional".to_owned(), json!("yes"));
        assert_problem(&plan, "第 1 段第 1 站.choose 只有 do=choose 才能写");
        assert_problem(
            &plan,
            "第 1 段第 8 站.choose 要写 0 开始的选项序号或非空选项文字",
        );
        assert_problem(&plan, "第 1 段第 1 站.items 只有 do=buy 才能写");
        assert_problem(&plan, "第 1 段第 9 站.items[0].count 要是正整数");
        assert_problem(&plan, "第 1 段第 1 站.optional 要是布尔值");
    }

    #[test]
    fn grind_station_must_have_parseable_stop_condition() {
        let mut plan = valid_plan_value();
        station_of_mut(&mut plan, 12, 0).insert(
            "until".to_owned(),
            json!({ "bestiary": [], "battles": 0, "minutes": -1 }),
        );
        station_of_mut(&mut plan, 0, 0).insert("until".to_owned(), json!({ "battles": 1 }));
        assert_problem(&plan, "第 1 段第 13 站.until.bestiary 要写成非空数组");
        assert_problem(&plan, "第 1 段第 13 站.until.battles 要是正整数");
        assert_problem(&plan, "第 1 段第 13 站.until.minutes 要是正数");
        assert_problem(&plan, "第 1 段第 1 站.until 只有 do=grind 才能写");
    }

    #[test]
    fn normal_battle_tables_reuse_strategy_parser_and_report_segment_location() {
        let mut plan = valid_plan_value();
        let battle = segment_of_mut(&mut plan, 0)
            .get_mut("battle")
            .expect("battle field");
        let first_battle = array_record_mut(battle, 0);
        let tables = first_battle.get_mut("tables").expect("tables field");
        let first_table = array_record_mut(tables, 0);
        first_table.insert(
            "rules".to_owned(),
            json!([{ "who": "all", "if": "self.hass(毒)", "do": "攻击" }]),
        );
        assert_problem(&plan, "第 1 段.battle[0].tables[0]");
        assert_problem(&plan, "不认识的方法 hass");
    }

    #[test]
    fn boss_reference_prep_flags_and_boss_tables_validate_structure() {
        let mut plan = valid_plan_value();
        let bosses = segment_of_mut(&mut plan, 0)
            .get_mut("bosses")
            .expect("bosses field");
        let boss = array_record_mut(bosses, 0);
        boss.insert("target".to_owned(), json!({ "kind": "map", "mapId": 9002 }));
        boss.insert("healFirst".to_owned(), json!("yes"));
        boss.insert("tables".to_owned(), json!([]));
        assert_problem(&plan, "第 1 段.bosses[0].target.kind 不能用 map");
        assert_problem(&plan, "第 1 段.bosses[0].healFirst 要是布尔值");
        assert_problem(&plan, "第 1 段.bosses[0].tables 要有 1 到 3 套规则表");
    }

    #[test]
    fn prep_jobs_purchases_and_rows_validate_fields() {
        let mut plan = valid_plan_value();
        let prep = segment_of_mut(&mut plan, 0)
            .get_mut("prep")
            .and_then(Value::as_object_mut)
            .expect("prep object");
        let jobs = prep.get_mut("jobs").expect("jobs field");
        let job = array_record_mut(jobs, 0);
        job.insert("job".to_owned(), json!(""));
        job.insert("abilities".to_owned(), json!([""]));
        prep.insert("equip".to_owned(), json!("auto"));
        prep.insert(
            "buy".to_owned(),
            json!([{ "item": "测试药水", "count": -1 }]),
        );
        assert_problem(&plan, "第 1 段.prep.jobs[0].job 要是非空字符串");
        assert_problem(&plan, "第 1 段.prep.jobs[0].abilities 要是非空字符串的数组");
        assert_problem(&plan, "第 1 段.prep.equip 只能是 optimize 或 keep");
        assert_problem(&plan, "第 1 段.prep.buy[0].count 要是正整数");
    }

    #[test]
    fn turn_back_conditions_and_dropped_station_reasons_validate_statically() {
        let mut plan = valid_plan_value();
        segment_of_mut(&mut plan, 0).insert(
            "turnBack".to_owned(),
            json!([{ "when": "party.lowest_hp_pct < 101", "then": "replan" }]),
        );
        let dropped = segment_of_mut(&mut plan, 1)
            .get_mut("dropped")
            .expect("dropped field");
        array_record_mut(dropped, 0).insert("why".to_owned(), json!(""));
        assert_problem(&plan, "第 1 段.turnBack[0].when 的百分比要在 0 到 100 之间");
        assert_problem(&plan, "第 1 段.turnBack[0].then 只能是 heal-and-continue");
        assert_problem(&plan, "第 2 段.dropped[0].why 要写清楚为什么不做这一站");
    }

    #[test]
    fn growth_targets_and_fallback_only_accept_executable_values_and_map_references() {
        let mut plan = valid_plan_value();
        {
            let growth = plan.get_mut("growth").expect("growth field");
            let entry = array_record_mut(growth, 0);
            entry.insert("before".to_owned(), json!(9));
            entry.insert(
                "where".to_owned(),
                json!({ "kind": "exit", "mapId": 9003, "index": 0 }),
            );
            entry.insert("maxMinutes".to_owned(), json!(0));
        }
        {
            let fallback = plan
                .get_mut("fallback")
                .and_then(Value::as_object_mut)
                .expect("fallback object");
            fallback.insert("retries".to_owned(), json!(4));
            fallback.insert("healBelowPct".to_owned(), json!(80));
            let boss_lost = fallback
                .get_mut("bossLost")
                .and_then(Value::as_object_mut)
                .expect("bossLost object");
            boss_lost.insert("where".to_owned(), json!({ "kind": "shop", "shopId": 91 }));
        }
        assert_problem(&plan, "growth[0].before 要在 0 到 1 之间");
        assert_problem(&plan, "growth[0].where.kind 不能用 exit");
        assert_problem(&plan, "growth[0].maxMinutes 要是正数");
        assert_problem(&plan, "fallback.retries 要是 0 到 3 的整数");
        assert_problem(&plan, "fallback.healBelowPct 要是 10 到 60 之间的数");
        assert_problem(&plan, "fallback.bossLost.where.kind 不能用 shop");
    }

    #[test]
    fn each_skipped_item_has_valid_kind_reference_and_chinese_reason() {
        let mut plan = valid_plan_value();
        let skipped = plan.get_mut("skipped").expect("skipped field");
        let entry = array_record_mut(skipped, 2);
        entry.insert("why".to_owned(), json!(" "));
        entry.insert(
            "target".to_owned(),
            json!({ "kind": "chest", "mapId": 9002, "flagId": 9 }),
        );
        assert_problem(&plan, "skipped[2].why 要写清楚为什么跳过");
        assert_problem(&plan, "skipped[2].target.kind 不能用 chest");
    }

    #[test]
    fn prep_purchases_require_shop_reference_and_clerk_must_be_npc() {
        let mut plan = valid_plan_value();
        let prep = segment_of_mut(&mut plan, 0)
            .get_mut("prep")
            .and_then(Value::as_object_mut)
            .expect("prep object");
        prep.insert(
            "buy".to_owned(),
            json!([
                { "item": "测试药水", "count": 1 },
                {
                    "item": "测试药水",
                    "count": 1,
                    "shop": { "kind": "shop", "shopId": 91 },
                    "clerk": { "kind": "shop", "shopId": 91 },
                }
            ]),
        );
        assert_problem(&plan, "第 1 段.prep.buy[0].shop要写成游戏数据引用对象");
        assert_problem(&plan, "第 1 段.prep.buy[1].clerk.kind 不能用 shop");
    }

    #[test]
    fn boss_save_first_must_be_null_or_save_point_reference() {
        let mut plan = valid_plan_value();
        {
            let bosses = segment_of_mut(&mut plan, 0)
                .get_mut("bosses")
                .expect("bosses field");
            array_record_mut(bosses, 0).insert(
                "saveFirst".to_owned(),
                json!({ "kind": "restorePoint", "mapId": 9002, "cell": [3, 4] }),
            );
        }
        assert_problem(
            &plan,
            "第 1 段.bosses[0].saveFirst.kind 不能用 restorePoint",
        );
        {
            let bosses = segment_of_mut(&mut plan, 0)
                .get_mut("bosses")
                .expect("bosses field");
            array_record_mut(bosses, 0).insert("saveFirst".to_owned(), json!("true"));
        }
        assert_problem(&plan, "第 1 段.bosses[0].saveFirst要写成游戏数据引用对象");
    }

    #[test]
    fn embedded_minimal_example_in_guide_passes_structural_validation() {
        let example = minimal_chapter_plan_example();
        let example_value = serde_json::to_value(&example).expect("serialize minimal example");
        assert_eq!(
            validate_chapter_plan(&example_value),
            ChapterValidation {
                ok: true,
                problems: Vec::new(),
            }
        );
        let formatted = serde_json::to_string_pretty(&example).expect("pretty minimal example");
        assert!(chapter_plan_structure_guide().contains(&formatted));
    }

    #[test]
    fn missing_required_segment_fields_merge_into_one_problem_with_types() {
        let mut plan = valid_plan_value();
        plan.as_object_mut()
            .expect("plan object")
            .insert("segments".to_owned(), json!([{}]));
        let segment_problems: Vec<String> = problems_of(&plan)
            .into_iter()
            .filter(|problem| problem.starts_with("第 1 段"))
            .collect();
        assert_eq!(segment_problems.len(), 1);
        let problem = &segment_problems[0];
        assert!(problem.contains("第 1 段缺 version（数值 2）、index（从 0 连续的整数段下标）"));
        assert!(problem.contains("section（非空字符串）、goal（非空字符串）、prep（对象）"));
        assert!(
            problem.contains("stations（数组）、battle（数组）、bosses（数组）、turnBack（数组）")
        );
        assert!(problem.contains("submit_chapter_plan 工具说明"));
    }

    #[test]
    fn enum_rejections_list_all_legal_values_and_missing_do_notes_required_string() {
        let mut plan = valid_plan_value();
        station_of_mut(&mut plan, 0, 0).remove("do");
        station_of_mut(&mut plan, 1, 0).insert("target".to_owned(), json!({ "kind": "unknown" }));
        {
            let prep = segment_of_mut(&mut plan, 0)
                .get_mut("prep")
                .and_then(Value::as_object_mut)
                .expect("prep object");
            prep.insert("equip".to_owned(), json!("auto"));
            prep.insert(
                "rows".to_owned(),
                json!([{ "member": "角色甲", "row": "middle" }]),
            );
        }
        segment_of_mut(&mut plan, 0).insert(
            "turnBack".to_owned(),
            json!([{ "when": "party.dead > 0", "then": "replan" }]),
        );
        plan.as_object_mut().expect("plan object").insert(
            "skipped".to_owned(),
            json!([{ "kind": "other", "why": "测试" }]),
        );

        let problems = problems_of(&plan);
        for action in PLAN_STATION_ACTION_NAMES {
            assert!(
                problems.iter().any(|problem| {
                    problem.contains("do 不认识:undefined") && problem.contains(action)
                }),
                "missing action {action} in do error"
            );
        }
        assert_problem(&plan, "do 是必填字符串");
        for kind in PLAN_REFERENCE_KINDS {
            assert_problem(&plan, kind);
        }
        assert_problem(&plan, "prep.equip 只能是 optimize 或 keep");
        assert_problem(&plan, "row 只能是 front 或 back");
        assert_problem(&plan, "then 只能是 heal-and-continue");
        for kind in PLAN_SKIPPED_KINDS {
            assert!(
                problems.iter().any(|problem| {
                    problem.starts_with("skipped[0].kind 不认识:other") && problem.contains(kind)
                }),
                "missing skipped kind {kind}"
            );
        }
    }

    #[test]
    fn turn_back_condition_error_explains_syntax_and_forbids_station_error() {
        let mut plan = valid_plan_value();
        segment_of_mut(&mut plan, 0).insert(
            "turnBack".to_owned(),
            json!([{ "when": "station-error", "then": "heal-and-continue" }]),
        );
        assert_problem(
            &plan,
            "左值只能是 party.lowest_hp_pct、party.mp_pct、party.dead 或 item.道具名",
        );
        assert_problem(&plan, "不能写 station-error，也不能跳过失败站");
    }

    #[test]
    fn validate_segment_plan_is_segment_plan_and_is_station_target_edge_cases() {
        assert!(!validate_segment_plan(&json!({}), -1).ok);
        assert_eq!(
            validate_segment_plan(&json!({}), -1).problems,
            vec!["段下标要是 0 以上的整数"]
        );

        let plan = valid_plan_value();
        let seg0 = &plan["segments"][0];
        assert!(is_segment_plan(seg0));
        assert!(!is_segment_plan(&json!({ "index": -1 })));
        assert!(is_station_target(&json!({ "kind": "map", "mapId": 1 })));
        assert!(!is_station_target(&json!({ "kind": "map", "mapId": 0 })));
        assert!(!is_station_target(&json!({
            "kind": "hiddenItem",
            "mapId": 1,
            "flagId": 5,
            "contentId": 10
        })));
    }

    #[test]
    fn turn_back_numeric_bounds_check_dead_and_item_counts() {
        let mut plan = valid_plan_value();
        segment_of_mut(&mut plan, 0).insert(
            "turnBack".to_owned(),
            json!([
                { "when": "party.dead >= 1.5", "then": "heal-and-continue" },
                { "when": "item.恢复药 < -1", "then": "heal-and-continue" },
                { "when": "party.mp_pct <= -5", "then": "heal-and-continue" },
            ]),
        );
        assert_problem(
            &plan,
            "第 1 段.turnBack[0].when 的倒下人数要是 0 以上的整数",
        );
        assert_problem(&plan, "第 1 段.turnBack[1].when 的道具数量不能是负数");
        assert_problem(&plan, "第 1 段.turnBack[2].when 的百分比要在 0 到 100 之间");
    }
}
