//! After a battle: judging how it went, the wipe report that decides whether the game really
//! went to the title screen, and the field patch-up (task 14; tasks 91/175 in the old plan).
//! The old code kept the party rows as raw replies and narrowed them itself; the typed sample
//! party is used here. Task 19 removed the duplicate heal/select/verify implementation: the
//! healing itself is `heal_party` in `skills/recovery/field.rs`, and `patch_up` only waits for
//! the battle scene to end.
//!
//! Corresponds to TypeScript `src/skills/battle/fight/after.ts` (`docs/migration-plan.md` §3 and
//! §6 M5).

use ffpr_io::replies::{PartyMember, Sample};
use ffpr_io::types::GameIO;
use serde_json::{Map, Value};
use tokio_util::sync::CancellationToken;

use crate::battle::rules::statuses;
use crate::menu::{MenuError, load_game, menu_context, show};
use crate::recovery::{HealPartyOptions, HealPartyResult, LogCallback, heal_party};

use super::state::is_abort_error;
use super::types::{PatchUpOptions, Say};

/// How the battle went, from the party afterwards: `lost`, `hard` (someone down or under 40%),
/// `ok`.
pub async fn judge(
    io: &dyn GameIO,
    cancel: &CancellationToken,
) -> Result<(String, String), MenuError> {
    let context = menu_context(io, cancel);
    Ok(judge_players(&context.sample().await?.party))
}

/// The same verdict from rows the fight already read, so recording needs no extra query.
pub fn judge_players(party: &[PartyMember]) -> (String, String) {
    if party.is_empty() {
        return ("ok".to_owned(), "读不到队伍".to_owned());
    }
    let down: Vec<String> = party
        .iter()
        .filter(|member| member.hp.unwrap_or(0) <= 0)
        .map(|member| show(&member.name))
        .collect();
    let total: i64 = party.iter().map(|member| member.hp.unwrap_or(0)).sum();
    let raw_top: i64 = party.iter().map(|member| member.max_hp.unwrap_or(0)).sum();
    let top = if raw_top == 0 { 1 } else { raw_top };
    if down.len() == party.len() {
        return ("lost".to_owned(), "全员倒下".to_owned());
    }
    if !down.is_empty() {
        return ("hard".to_owned(), format!("{}倒下", down.join("、")));
    }
    let percent = ((100.0 * total as f64) / top as f64).floor() as i64;
    if (total as f64) / (top as f64) < 0.4 {
        return ("hard".to_owned(), format!("全队 HP 只剩 {percent}%"));
    }
    ("ok".to_owned(), format!("全队 HP {percent}%"))
}

/// 11-03: in FF5 a wipe does not always end the game. The party is put back at the entrance of
/// the map (or the boss's map), and the title screen does not come back. Say where they are and
/// leave the save alone; only a real title screen is loaded.
pub async fn wipe_report(
    io: &dyn GameIO,
    names: &str,
    slot: Option<i64>,
    cancel: &CancellationToken,
) -> Result<String, MenuError> {
    let slot = slot.unwrap_or(20);
    let context = menu_context(io, cancel);
    let who = if names.is_empty() {
        "未知敌人"
    } else {
        names
    };
    let pos = context.pos().await?;
    let state = pos.state.as_deref().unwrap_or("");
    let mut sample: Option<Sample> = None;
    let mut read_error = String::new();
    match context.sample().await {
        Ok(read) => sample = Some(read),
        Err(error) => {
            // Cancellation belongs to the host, not to a failed reading: let the tool boundary
            // see it.
            if is_abort_error(context.cancel) {
                return Err(error);
            }
            read_error = error.to_string();
        }
    }
    let sample_battle = sample.as_ref().and_then(|s| s.battle.as_ref());
    if pos.battle || state == "Battle" || sample_battle.is_some_and(|battle| battle.active) {
        let shown_state = if state.is_empty() { "读不到" } else { state };
        return Ok(format!(
            "全灭(敌人:{who}),按了确认还是停在战斗画面(状态 {}),没有读档",
            show(&shown_state)
        ));
    }
    if state == "GotoTitle" || state == "Init" || is_title_scene(sample.as_ref()) {
        let loaded = load_game(io, Some(slot), None, cancel).await?;
        return Ok(format!("全灭(敌人:{who}),游戏回到了标题画面;{loaded}"));
    }
    let map_id = pos.map.or_else(|| {
        sample
            .as_ref()
            .and_then(|s| s.user.as_ref())
            .and_then(|user| user.map_id)
    });
    if let (Some(map_id), Some(cell)) = (map_id, pos.cell) {
        let party = sample
            .as_ref()
            .map(|s| s.party.as_slice())
            .unwrap_or(&[])
            .iter()
            .map(|member| {
                let row = Value::Object(Map::from_iter([(
                    "status".to_owned(),
                    Value::Array(member.status.iter().cloned().map(Value::String).collect()),
                )]));
                let marks = statuses(&row);
                let status = if marks.is_empty() {
                    String::new()
                } else {
                    format!("[{}]", marks.join("、"))
                };
                format!(
                    "{} {}/{}{status}",
                    show(&member.name),
                    show(&member.hp),
                    show(&member.max_hp)
                )
            })
            .collect::<Vec<_>>()
            .join("、");
        let team = if party.is_empty() {
            "读不到队伍"
        } else {
            &party
        };
        let read = if read_error.is_empty() {
            String::new()
        } else {
            format!("(读不到场景:{read_error})")
        };
        return Ok(format!(
            "全灭(敌人:{who}),游戏把队伍放回了地图 {} 的 ({},{}){read};{team}。没有读档,先把队伍回复,再考虑回城补给、换策略或练级。",
            show(&map_id),
            cell[0],
            cell[1],
        ));
    }
    let read = if read_error.is_empty() {
        String::new()
    } else {
        format!(";读不到场景:{read_error}")
    };
    let shown_state = if state.is_empty() { "读不到" } else { state };
    Ok(format!(
        "全灭(敌人:{who}),按了确认但没有回到地图(状态 {}{read}),也没有读档",
        show(&shown_state)
    ))
}

/// 10-29: on the title screen the bridge reports scene `"Title"` with a null state.
fn is_title_scene(sample: Option<&Sample>) -> bool {
    sample.and_then(|s| s.scene.as_ref()).is_some_and(|scene| {
        scene.name.as_deref() == Some("Title") && scene.state.as_deref().is_none_or(str::is_empty)
    })
}

/// Task 91: after a battle bring the party back over the HP threshold. Task 19: this only waits
/// for the battle scene to end and hands the healing to `heal_party`; the old thresholds map to
/// its options. Task 66: the structured `HealPartyResult` is returned as is, so a caller can
/// tell whether anyone was healed; it writes the Chinese display text itself.
///
/// The dated experience for the healing rules (10-27 eye drops, 11-11 Siren, 11-12 Ether and the
/// boss 95% line) lives with those rules in `crates/ffpr-skills/src/recovery/field.rs`.
pub async fn patch_up(
    io: &dyn GameIO,
    say: Option<Say<'_>>,
    casts: Option<i64>,
    report: Option<LogCallback<'_>>,
    options: PatchUpOptions,
    cancel: &CancellationToken,
) -> Result<HealPartyResult, MenuError> {
    let context = menu_context(io, cancel);
    // The bridge waits up to 30 s; the transport may take 40 s (old patchUp's numbers).
    // heal_party must not wait again (wait_for_battle_end: Some(false)), so the battle end is
    // polled exactly once.
    context.wait(Some(30_000), Some(40_000)).await?;
    let mut say_wrapped;
    let heal_say: Option<LogCallback<'_>> = match say {
        Some(callback) => {
            say_wrapped = move |line: String| callback(format!("  {line}"));
            Some(&mut say_wrapped)
        }
        None => None,
    };
    let mut report_wrapped;
    let heal_report: Option<LogCallback<'_>> = match report {
        Some(callback) => {
            report_wrapped = move |message: String| callback(message);
            Some(&mut report_wrapped)
        }
        None => None,
    };
    heal_party(
        io,
        HealPartyOptions {
            full_hp_percent: Some(options.hp_target.unwrap_or(70)),
            mp_reserve_percent: Some(options.mp_reserve_percent.unwrap_or(30)),
            item_hp_percent: Some(options.item_hp_percent.unwrap_or(40)),
            allow_tent: Some(options.allow_tent == Some(true)),
            attempts: Some(casts.unwrap_or(4)),
            wait_for_battle_end: Some(false),
            say: heal_say,
            report: heal_report,
            ..Default::default()
        },
        cancel,
    )
    .await
}
