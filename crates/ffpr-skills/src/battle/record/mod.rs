//! Battle bookkeeping types, summaries, views, paths, and the save-local bestiary.
//! Corresponds to `src/skills/battle/record/` (`docs/rust-plan.md` §2).

pub mod bestiary;
pub mod elements;
pub mod events;
pub mod paths;
pub mod session;
pub mod summary;
pub mod types;
pub mod units;
pub mod views;

pub use bestiary::{
    BestiaryBackfill, BestiaryError, BestiarySave, BestiarySnapshot, hit_kill, record_kills,
};
pub use elements::{ElementLearner, ElementPriorEntry, Elements, ElementsError};
pub use events::{BattleStreamEvent, parse_battle_event};
pub use paths::{battle_log_path, bestiary_save_path, elements_path};
pub use session::{BattleLog, BattleLogError, BattleSession};
pub use summary::{RuleStats, gap_text, rule_stats, summarize};
pub use types::*;
pub use units::{battle_units, changes_for};
pub use views::{
    BattleLiveViewInput, event_view, live_title, live_view, record_view, summary_view, turn_view,
    unit_view,
};

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::types::{
        BattleKind, BattleRecord, BattleResult, BattleSummary, BattleTable, BattleTurnRecord,
        BattleUnit, ItemCounts,
    };

    pub(crate) fn unit(book: Option<Option<i64>>, name: &str) -> BattleUnit {
        BattleUnit {
            name: name.to_owned(),
            id: book.flatten(),
            book,
            max_hp: 10,
            hp: 0,
            mp: None,
            status: Vec::new(),
            boss: false,
        }
    }

    pub(crate) fn turn(actor: &str, rule: i64) -> BattleTurnRecord {
        BattleTurnRecord {
            at: 1.0,
            actor: actor.to_owned(),
            rule,
            condition: String::new(),
            basis: None,
            text: None,
            action: "攻击".to_owned(),
            target: "测试小怪".to_owned(),
            item: None,
            done: "攻击→测试小怪".to_owned(),
            skipped: Vec::new(),
            changes: Vec::new(),
        }
    }

    pub(crate) fn battle() -> BattleRecord {
        BattleRecord {
            id: 1,
            game: "ff5".to_owned(),
            started_at: "2026-11-03T10:00:00.000Z".to_owned(),
            ended_at: "2026-11-03T10:01:00.000Z".to_owned(),
            map_id: Some(9001),
            map_name: "测试山道".to_owned(),
            kind: BattleKind::Regular,
            enemies: Vec::new(),
            table: BattleTable::Default { map_id: None },
            rewrites: Vec::new(),
            result: BattleResult::Ok,
            detail: "测试".to_owned(),
            seconds: 60,
            turns: Vec::new(),
            summary: BattleSummary {
                rules: Vec::new(),
                items: ItemCounts::default(),
                damage_taken: 0,
                damage_dealt: 0,
                gaps: None,
            },
            events: Vec::new(),
        }
    }

    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    pub(crate) struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        pub(crate) fn new(label: &str) -> io::Result<Self> {
            let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "ffpr-skills-record-{label}-{}-{id}",
                std::process::id()
            ));
            fs::create_dir_all(&path)?;
            Ok(Self { path })
        }

        pub(crate) fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}
