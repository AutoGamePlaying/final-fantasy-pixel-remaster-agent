//! Task 135 (11-11): reading the bridge's whole-game treasure flag table. The old `entities`
//! read only covered the loaded map, so a client restart forgot that a town's chests were open
//! and kept planning the same section. Bridge 0.14.8 answers every master flag at once; an older
//! bridge answers "unknown op", which must fall back to the entity read silently, and the title
//! screen or a save load answers "not ready" instead of an error.
//!
//! Corresponds to TypeScript `src/skills/progress/treasure-flags.ts`
//! (`docs/migration-plan.md` §3, §6 M5).

use std::collections::BTreeMap;

use ffpr_io::GameIO;
use ffpr_io::replies::{TreasureFlags, parse_treasure_flags};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

/// What one treasure-flag read means to the caller.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum TreasureFlagRead {
    Flags {
        /// Flag id -> true/false; `None` means the game threw while reading that one flag.
        flags: BTreeMap<i64, Option<bool>>,
        total: i64,
    },
    /// The title screen or a save load: the master data or the party is not ready yet.
    NotReady,
    /// A bridge older than 0.14.8: the caller keeps its entity-based fallback.
    Unsupported,
    Error {
        error: String,
    },
}

fn is_js_whitespace(ch: char) -> bool {
    ch.is_whitespace() || ch == '\u{FEFF}'
}

fn starts_with_op(text: &str) -> bool {
    let mut chars = text.chars();
    matches!(chars.next(), Some('o' | 'O')) && matches!(chars.next(), Some('p' | 'P'))
}

fn strip_ascii_prefix_ignore_case<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let len = prefix.len();
    let head = text.get(..len)?;
    head.eq_ignore_ascii_case(prefix).then(|| &text[len..])
}

/// What an old bridge calls an op it does not know (`未知的 op:treasureflags`),
/// mirroring `/未知的\s*op|unknown\s+op/iu`.
fn is_unknown_op(message: &str) -> bool {
    for (byte_index, _) in message.char_indices() {
        let slice = &message[byte_index..];
        if let Some(rest) = slice.strip_prefix("未知的") {
            let after_ws = rest.trim_start_matches(is_js_whitespace);
            if starts_with_op(after_ws) {
                return true;
            }
        }
        if let Some(rest) = strip_ascii_prefix_ignore_case(slice, "unknown") {
            let after_ws = rest.trim_start_matches(is_js_whitespace);
            if after_ws.len() < rest.len() && starts_with_op(after_ws) {
                return true;
            }
        }
    }
    false
}

/// Turns one typed reply into the caller's three-way choice; never errors.
pub fn classify_treasure_flags(read: TreasureFlags) -> TreasureFlagRead {
    if !read.ready {
        return TreasureFlagRead::NotReady;
    }
    TreasureFlagRead::Flags {
        flags: read.flags,
        total: read.total,
    }
}

/// Reads the flag table through the `GameIO` query interface. A broken reply or a bridge error is
/// returned as [`TreasureFlagRead::Error`], an older bridge's unknown op as
/// [`TreasureFlagRead::Unsupported`], so this never fails at the caller.
pub async fn read_treasure_flags(io: &dyn GameIO, cancel: &CancellationToken) -> TreasureFlagRead {
    let reply = match io.query("treasureflags", None, cancel).await {
        Ok(reply) => reply,
        Err(error) => return classify_error(&error.to_string()),
    };
    match parse_treasure_flags(&Value::Object(reply)) {
        Ok(parsed) => classify_treasure_flags(parsed),
        Err(error) => classify_error(&error.to_string()),
    }
}

fn classify_error(message: &str) -> TreasureFlagRead {
    if is_unknown_op(message) {
        TreasureFlagRead::Unsupported
    } else {
        TreasureFlagRead::Error {
            error: message.to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use ffpr_io::replies::TreasureFlags;
    use serde_json::json;
    use tokio_util::sync::CancellationToken;

    use super::{TreasureFlagRead, classify_treasure_flags, read_treasure_flags};
    use crate::testing::progress_data::fake_io::{FakeQueryIo, QueryCall, QueryStep};

    #[tokio::test]
    async fn a_flag_table_keeps_true_false_and_an_unreadable_null() {
        let pilot = FakeQueryIo::new().on_query(
            "treasureflags",
            QueryStep::value(json!({
                "ok": true,
                "treasureflags": {
                    "ready": true,
                    "flags": { "12": true, "13": false, "14": null },
                    "total": 3,
                },
            })),
        );
        let cancel = CancellationToken::new();
        let read = read_treasure_flags(&pilot, &cancel).await;
        assert_eq!(
            read,
            TreasureFlagRead::Flags {
                flags: BTreeMap::from([(12, Some(true)), (13, Some(false)), (14, None)]),
                total: 3,
            }
        );
    }

    #[test]
    fn the_title_screen_or_a_loading_save_is_not_an_error() {
        assert_eq!(
            classify_treasure_flags(TreasureFlags {
                ready: false,
                flags: BTreeMap::new(),
                total: 0,
            }),
            TreasureFlagRead::NotReady
        );
    }

    #[tokio::test]
    async fn an_old_bridges_unknown_op_asks_for_the_entity_fallback_not_an_error() {
        let cancel = CancellationToken::new();
        let unknown = FakeQueryIo::new().on_query(
            "treasureflags",
            QueryStep::error("bridge_error:未知的 op:treasureflags"),
        );
        let english = FakeQueryIo::new().on_query(
            "treasureflags",
            QueryStep::error("bridge_error:Unknown op:treasureflags"),
        );
        assert_eq!(
            read_treasure_flags(&unknown, &cancel).await,
            TreasureFlagRead::Unsupported
        );
        assert_eq!(
            read_treasure_flags(&english, &cancel).await,
            TreasureFlagRead::Unsupported
        );
    }

    #[tokio::test]
    async fn a_broken_reply_is_an_error_not_a_silently_empty_table() {
        let pilot = FakeQueryIo::new().on_query(
            "treasureflags",
            QueryStep::value(json!({
                "ok": true,
                "treasureflags": { "ready": true, "flags": [] },
            })),
        );
        let cancel = CancellationToken::new();
        let read = read_treasure_flags(&pilot, &cancel).await;
        match read {
            TreasureFlagRead::Error { error } => {
                assert!(error.contains("查宝箱旗标失败"), "got: {error}");
            }
            other => panic!("expected Error, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn the_typed_client_reads_the_flag_table_through_one_query() {
        let pilot = FakeQueryIo::new().on_query(
            "treasureflags",
            QueryStep::value(json!({
                "ok": true,
                "treasureflags": { "ready": true, "flags": { "1": false }, "total": 1 },
            })),
        );
        let cancel = CancellationToken::new();
        let _ = read_treasure_flags(&pilot, &cancel).await;
        assert_eq!(
            pilot.calls(),
            vec![QueryCall {
                q: "treasureflags".to_owned(),
                fields: None,
            }]
        );
    }
}
