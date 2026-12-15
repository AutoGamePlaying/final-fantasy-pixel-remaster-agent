//! A regular battle and the patching up after it (task 14). The map's table fights it when the
//! chapter plan wrote one, else the default table (healers heal).
//!
//! 11-03: a wipe in FF5 is not always a game over. In the `北山` (North Mountain) cave (map 229)
//! four members wiped to three `风筝猫` (Gaelicat) and the scene stayed Battle; one or two confirms
//! put them back at (20,12), HP at 30-50% and still poisoned. The west valley goblins sent them to
//! (15,68) at full HP, and `玛基莎` (Magissa)'s boss battle to map 232 (38,13), full HP and cured.
//! Saves and gil did not change and the title never came back, so a wipe must not load: look at
//! where the game actually went (`wipe_report`) before deciding.
//!
//! Corresponds to TypeScript `src/skills/battle/fight/regular.ts` (`docs/migration-plan.md` §3 and
//! §6 M5).

use ffpr_data::shared::{format_js_number, py_round, truthy};
use ffpr_io::replies::{BattleUnit, PartyMember, Sample};
use ffpr_io::types::GameIO;
use serde_json::{Map, Value};
use tokio_util::sync::CancellationToken;

use crate::battle::record::{BattleResult, BattleStart, BattleTable, battle_units, gap_text};
use crate::battle::rules::{default_catalog, default_table};
use crate::menu::{menu_context, show};
use crate::recovery::LogCallback;

use super::after::{judge, patch_up, wipe_report};
use super::fight::fight;
use super::flee::{FLEE_CLOSE_MENU, FLEE_TIMEOUT_MS, flee_with};
use super::state::enemy_names;
use super::types::{BattleHooks, FightError, FightOptions, FleeOptions, RegularOptions, Say};

/// A regular battle and the recovery after it; returns one human-readable line.
pub async fn regular(
    io: &dyn GameIO,
    hooks: &BattleHooks,
    say: Option<Say<'_>>,
    slot: Option<i64>,
    options: RegularOptions,
    cancel: &CancellationToken,
) -> Result<String, FightError> {
    let slot = slot.unwrap_or(20);
    let context = menu_context(io, cancel);
    let started = io.now();
    let sample = context.sample().await?;
    let map_id = sample.user.as_ref().and_then(|user| user.map_id);
    let battle = sample.battle.as_ref();
    let enemies = battle.and_then(|b| b.enemies.as_deref()).unwrap_or(&[]);
    let names = enemy_names(enemies);
    // Unknown boss/notEscape means "cannot flee" (task 38); only an explicit false allows it.
    let boss = battle.and_then(|b| b.boss) != Some(false) || enemies.iter().any(|enemy| enemy.boss);
    let not_escape = battle.and_then(|b| b.not_escape) != Some(false);
    let table = hooks.table_for.as_ref().and_then(|f| f(map_id));
    let has_table = table.as_ref().is_some_and(truthy);
    let which = if has_table {
        "这张地图的策略"
    } else {
        "默认规则"
    };
    let index = hooks.table_index_for.as_ref().and_then(|f| f(map_id));
    let session = hooks.recorder.as_ref().map(|recorder| {
        recorder.start(BattleStart {
            map_id,
            map_name: place_name(Some(&sample)),
            boss: false,
            enemies: battle_units(enemies),
            party: battle_units(&party_rows(&sample.party)),
            table: if has_table {
                BattleTable::Map {
                    map_id,
                    table: index.map(|i| i + 1),
                }
            } else {
                BattleTable::Default { map_id }
            },
            started_at: None,
            started_ms: Some(started as i64),
        })
    });

    // 11-05: on the way through a map the party runs first; a boss or a notEscape formation is
    // fought with the rule table as usual.
    let mut flee_note = String::new();
    if options.flee == Some(true) {
        if boss {
            flee_note = "这场逃不了(首领战)".to_owned();
        } else if not_escape {
            flee_note = "这场逃不了(遇敌组 notEscape)".to_owned();
        } else {
            let attempt = flee_with(
                &context,
                Some(FLEE_TIMEOUT_MS),
                FleeOptions {
                    close_menu: Some(FLEE_CLOSE_MENU),
                },
            )
            .await?;
            if attempt.fled {
                let detail = format!("逃跑成功(用了 {} 秒)", seconds_text(attempt.seconds));
                if let Some(session) = &session {
                    session
                        .finish(io.now(), BattleResult::Ok, detail.clone(), &[])
                        .await?;
                }
                let note = call_report(hooks, map_id, "ok", &detail).await?;
                return Ok(format_flee_line(&detail, &names, &note));
            }
            flee_note = format!("逃跑没成功({})", attempt.reason);
        }
    }

    let plan = match table {
        Some(value) if has_table => value,
        _ => default_table_value(&sample.party),
    };
    let result = fight(
        io,
        &plan,
        Some(300.0),
        None,
        hooks.elements.as_deref(),
        FightOptions {
            record: session.clone(),
            instinct: hooks.instinct,
            ..Default::default()
        },
        cancel,
    )
    .await?;
    let fought_at = io.now();
    if result.fled == Some(true) {
        let detail = format!(
            "逃跑成功(用了 {} 秒)",
            seconds_text(result.fled_seconds.unwrap_or(0.0))
        );
        if let Some(session) = &session {
            session
                .finish(fought_at, BattleResult::Ok, detail.clone(), &[])
                .await?;
        }
        let note = call_report(hooks, map_id, "ok", &detail).await?;
        return Ok(format_flee_line(&detail, &names, &note));
    }
    if result.error.as_deref() == Some("wiped") {
        if let Some(session) = &session {
            session
                .finish(fought_at, BattleResult::Wipe, "全员倒下", &[])
                .await?;
        }
        let note = call_report(hooks, map_id, "lost", "全员倒下").await?;
        let where_text = wipe_report(io, &names, Some(slot), cancel).await?;
        return Ok(append_note(where_text, &note));
    }
    let (verdict, judge_detail) = judge(io, cancel).await?;
    let gaps = gap_text(&result.gaps);
    let detail = if gaps.is_empty() {
        judge_detail
    } else {
        format!("{judge_detail};{gaps}")
    };
    let outcome = if result.error.as_deref() == Some("timeout") {
        BattleResult::Timeout
    } else if verdict == "lost" {
        BattleResult::Wipe
    } else if verdict == "hard" {
        BattleResult::Hard
    } else {
        BattleResult::Ok
    };
    if let Some(session) = &session {
        let session_detail = if result.error.as_deref() == Some("timeout") {
            "战斗超时"
        } else {
            detail.as_str()
        };
        session
            .finish(fought_at, outcome, session_detail, &[])
            .await?;
    }
    let note = call_report(hooks, map_id, &verdict, &detail).await?;
    if verdict == "lost" {
        let where_text = wipe_report(io, &names, Some(slot), cancel).await?;
        return Ok(append_note(where_text, &note));
    }
    let mut incident_wrapped;
    let on_incident: Option<LogCallback<'_>> = match hooks.on_incident.as_deref() {
        Some(callback) => {
            incident_wrapped = move |message: String| callback(message);
            Some(&mut incident_wrapped)
        }
        None => None,
    };
    let healed = patch_up(
        io,
        say,
        Some(4),
        on_incident,
        hooks.heal.unwrap_or_default(),
        cancel,
    )
    .await?;
    let healed_lines: Vec<&str> = healed
        .actions()
        .iter()
        .map(|action| action.detail.as_str())
        .collect();
    let elapsed = py_round((io.now() - started) / 1000.0, 0);
    let mut message = format!("按{which}打完 {} 秒(敌人:{names};{detail})", show(&elapsed));
    if !result.ok {
        message = format!("战斗没打完:{}", show(&result.error));
    }
    if !flee_note.is_empty() {
        message = format!("{flee_note},{message}");
    }
    if !result.learned.is_empty() {
        message.push(';');
        message.push_str(&result.learned.join(";"));
    }
    if !healed_lines.is_empty() {
        message.push(',');
        message.push_str(&healed_lines.join(";"));
    }
    if !gaps.is_empty() {
        message.push(';');
        message.push_str(&gaps);
    }
    Ok(append_note(message, &note))
}

async fn call_report(
    hooks: &BattleHooks,
    map_id: Option<i64>,
    verdict: &str,
    detail: &str,
) -> Result<String, FightError> {
    match &hooks.report {
        Some(report) => report(map_id, verdict.to_owned(), detail.to_owned()).await,
        None => Ok(String::new()),
    }
}

fn format_flee_line(detail: &str, names: &str, note: &str) -> String {
    let mut out = detail.to_owned();
    if !names.is_empty() {
        out.push_str(&format!("(敌人:{names})"));
    }
    append_note(out, note)
}

fn append_note(mut base: String, note: &str) -> String {
    if !note.is_empty() {
        base.push(';');
        base.push_str(note);
    }
    base
}

fn seconds_text(seconds: f64) -> String {
    format_js_number(py_round(seconds, 1))
}

/// The same "area, then location" naming the old status helper used.
fn place_name(sample: Option<&Sample>) -> String {
    let user = sample.and_then(|s| s.user.as_ref());
    let parts: Vec<&str> = [
        user.and_then(|u| u.area_text.as_deref()).unwrap_or(""),
        user.and_then(|u| u.location_text.as_deref()).unwrap_or(""),
    ]
    .into_iter()
    .filter(|value| !value.is_empty())
    .collect();
    parts.join(" ")
}

/// The sample party as the record's battle units; the party side has no bestiary or boss.
fn party_rows(party: &[PartyMember]) -> Vec<BattleUnit> {
    party
        .iter()
        .map(|member| BattleUnit {
            name: member.name.clone(),
            id: member.id,
            book: None,
            hp: member.hp,
            max_hp: member.max_hp,
            mp: member.mp,
            status: member.status.clone(),
            boss: false,
        })
        .collect()
}

fn default_table_value(party: &[PartyMember]) -> Value {
    let party_values: Vec<Value> = party
        .iter()
        .filter_map(|member| serde_json::to_value(member).ok())
        .collect();
    let table = default_table(&party_values, default_catalog());
    let mut map = Map::new();
    for (actor, rules) in table.iter() {
        let rows: Vec<Value> = rules.iter().cloned().map(Value::Object).collect();
        map.insert(actor.to_owned(), Value::Array(rows));
    }
    Value::Object(map)
}
