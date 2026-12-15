//! `query("treasureflags")`: every master `TreasureBox` flag at once (bridge 0.14.8). `flags` is
//! keyed by the game's flag id as a decimal string; a flag whose read threw is `None`. At the
//! title screen or while loading a save the reply is `{ready:false}` instead.
//!
//! Corresponds to TypeScript `src/io/replies/treasureflags.ts`.

use std::collections::BTreeMap;

use serde::Serialize;
use serde_json::Value;

use super::common::{ReplyError, boolean_or_false, int_or_null, record_or_null, reply_member};

/// Reply payload of `query("treasureflags")`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TreasureFlags {
    /// True when the bridge sent the flag table. The 0.14.11 success reply omits `ready` and only
    /// carries `flags`; `{ready:false}` has no table. 11-24 live: treating a missing `ready` as
    /// false made every successful read look not-ready.
    pub ready: bool,
    /// Flag id -> opened (`Some(true)`/`Some(false)`) or `None` when the game threw reading that
    /// flag.
    pub flags: BTreeMap<i64, Option<bool>>,
    /// Number of distinct flags the bridge reported.
    pub total: i64,
}

const ACTION: &str = "查宝箱旗标";

/// Parses a `query("treasureflags")` reply.
pub fn parse_treasure_flags(reply: &Value) -> Result<TreasureFlags, ReplyError> {
    let member = reply_member(reply, "treasureflags", ACTION)?;
    let Some(body) = record_or_null(member, "treasureflags", ACTION)? else {
        return Ok(TreasureFlags {
            ready: false,
            flags: BTreeMap::new(),
            total: 0,
        });
    };
    let raw = record_or_null(body.get("flags"), "treasureflags.flags", ACTION)?;
    // 11-24 live: C# writes `{flags,total}` on success and `{ready:false}` when not ready.
    let ready = match body.get("ready") {
        None | Some(Value::Null) => raw.is_some(),
        other => boolean_or_false(other, "treasureflags.ready", ACTION)?,
    };
    let mut flags = BTreeMap::new();
    if let Some(raw) = raw {
        for (key, item) in raw {
            let Some(id) = parse_js_int_base10(key) else {
                continue;
            };
            if id < 0 {
                continue;
            }
            let opened = match item {
                Value::Bool(flag) => Some(*flag),
                Value::Null => None,
                _ => {
                    return Err(ReplyError::new(format!(
                        "{ACTION}失败:treasureflags.flags[{key}] 不是布尔值或 null"
                    )));
                }
            };
            flags.insert(id, opened);
        }
    }
    let total = int_or_null(body.get("total"), "treasureflags.total", ACTION)?
        .unwrap_or(flags.len() as i64);
    Ok(TreasureFlags {
        ready,
        flags,
        total,
    })
}

/// Mirrors JavaScript `Number.parseInt(key, 10)` for flag-id keys.
fn parse_js_int_base10(input: &str) -> Option<i64> {
    let trimmed = input.trim_start_matches(|ch: char| ch.is_whitespace() || ch == '\u{FEFF}');
    let mut chars = trimmed.chars().peekable();
    let negative = match chars.peek().copied() {
        Some('-') => {
            chars.next();
            true
        }
        Some('+') => {
            chars.next();
            false
        }
        _ => false,
    };
    let mut digits = 0usize;
    let mut acc: i64 = 0;
    for ch in chars {
        let Some(digit) = ch.to_digit(10) else {
            break;
        };
        digits += 1;
        acc = acc.checked_mul(10)?.checked_add(i64::from(digit))?;
    }
    if digits == 0 {
        return None;
    }
    if negative {
        acc.checked_neg()
    } else {
        Some(acc)
    }
}
