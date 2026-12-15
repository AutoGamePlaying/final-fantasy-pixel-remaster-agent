//! Fold a battle's turns into its summary and per-rule statistics. These are pure functions over
//! finished records, shared by the sidebar, boss rewrite facts, and summary report.

use super::types::{
    BattleGap, BattleRecord, BattleRuleHit, BattleSummary, BattleTurnRecord, ItemCounts, RuleSkip,
    RuleStat, UnitSide,
};

pub fn summarize(turns: &[BattleTurnRecord]) -> BattleSummary {
    let mut rules: Vec<BattleRuleHit> = Vec::new();
    let mut items = ItemCounts::default();
    let mut damage_taken = 0;
    let mut damage_dealt = 0;
    for turn in turns {
        if let Some(hit) = rules
            .iter_mut()
            .find(|hit| hit.actor == turn.actor && hit.rule == turn.rule)
        {
            hit.count += 1;
        } else {
            rules.push(BattleRuleHit {
                actor: turn.actor.clone(),
                rule: turn.rule,
                count: 1,
            });
        }
        if let Some(item) = turn.item.as_deref().filter(|item| !item.is_empty()) {
            items.increment(item);
        }
        for change in &turn.changes {
            let Some(hp) = change.hp else {
                continue;
            };
            let delta = hp.from - hp.to;
            if delta <= 0 {
                continue;
            }
            if change.side == UnitSide::Party {
                damage_taken += delta;
            } else {
                damage_dealt += delta;
            }
        }
    }
    BattleSummary {
        rules,
        items,
        damage_taken,
        damage_dealt,
        gaps: None,
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RuleStats(Vec<(String, RuleStat)>);

impl RuleStats {
    pub fn get(&self, key: &str) -> Option<&RuleStat> {
        self.0
            .iter()
            .find(|(candidate, _)| candidate == key)
            .map(|(_, stat)| stat)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &RuleStat)> {
        self.0.iter().map(|(key, stat)| (key.as_str(), stat))
    }

    fn entry(&mut self, key: String) -> &mut RuleStat {
        if let Some(index) = self.0.iter().position(|(candidate, _)| *candidate == key) {
            return &mut self.0[index].1;
        }
        self.0.push((
            key,
            RuleStat {
                hits: 0,
                skips: Vec::new(),
            },
        ));
        let index = self.0.len() - 1;
        &mut self.0[index].1
    }
}

pub fn rule_stats(records: &[BattleRecord], map_id: i64, table: i64) -> RuleStats {
    let mut counts = RuleStats::default();
    for record in records {
        if record.table
            != (super::types::BattleTable::Map {
                map_id: Some(map_id),
                table: Some(table),
            })
        {
            continue;
        }
        for turn in &record.turns {
            if turn.rule > 0 {
                counts.entry(format!("{}\0{}", turn.actor, turn.rule)).hits += 1;
            }
            for skip in &turn.skipped {
                let stat = counts.entry(format!("{}\0{}", turn.actor, skip.rule));
                if let Some(reason) = stat.skips.iter_mut().find(|reason| reason.why == skip.why) {
                    reason.count += 1;
                } else {
                    stat.skips.push(RuleSkip {
                        why: skip.why.clone(),
                        count: 1,
                    });
                }
            }
        }
    }
    counts
}

pub fn gap_text(gaps: &[BattleGap]) -> String {
    gaps.iter()
        .map(|gap| {
            format!(
                "缺口:{} {} 个,{} 跳过了 {} 次",
                gap.item, gap.held, gap.basis, gap.skips
            )
        })
        .collect::<Vec<_>>()
        .join(";")
}

#[cfg(test)]
mod tests {
    use super::{gap_text, rule_stats, summarize};
    use crate::battle::record::tests::{battle, turn};
    use crate::battle::record::types::{
        BattleGap, BattleSkipped, BattleTable, NumberChange, UnitChange, UnitSide,
    };

    #[test]
    fn the_summary_counts_items_separately_from_damage() {
        let mut first = turn("角色乙", 1);
        first.item = Some("测试药".to_owned());
        first.changes = vec![
            UnitChange {
                side: UnitSide::Party,
                name: "角色甲".to_owned(),
                id: Some(9001),
                hp: Some(NumberChange { from: 30, to: 60 }),
                mp: None,
                status: None,
            },
            UnitChange {
                side: UnitSide::Enemy,
                name: "测试小怪".to_owned(),
                id: Some(9101),
                hp: Some(NumberChange { from: 200, to: 180 }),
                mp: None,
                status: None,
            },
        ];
        let mut second = turn("角色乙", 1);
        second.item = Some("测试药".to_owned());
        second.changes = vec![UnitChange {
            side: UnitSide::Party,
            name: "角色甲".to_owned(),
            id: Some(9001),
            hp: Some(NumberChange { from: 60, to: 50 }),
            mp: None,
            status: None,
        }];

        let summary = summarize(&[first, second]);
        assert_eq!(summary.items.get("测试药"), Some(2));
        assert_eq!(summary.damage_dealt, 20);
        assert_eq!(summary.damage_taken, 10);
        assert_eq!(summary.rules[0].count, 2);
    }

    #[test]
    fn rule_stats_include_hits_and_skips_only_for_the_selected_map_table() {
        let mut record = battle();
        record.table = BattleTable::Map {
            map_id: Some(9001),
            table: Some(2),
        };
        let mut hit = turn("角色甲", 2);
        hit.skipped.push(BattleSkipped {
            rule: 1,
            condition: "ally.hp_pct(50) < 90".to_owned(),
            why: "没有这个指令".to_owned(),
            basis: None,
            text: None,
        });
        record.turns.push(hit);
        record.turns.push(turn("角色甲", 0));

        let stats = rule_stats(&[record], 9001, 2);
        assert_eq!(
            stats
                .get(concat!("角色甲", "\0", "2"))
                .map(|stat| stat.hits),
            Some(1)
        );
        assert_eq!(
            stats
                .get(concat!("角色甲", "\0", "0"))
                .map(|stat| stat.hits),
            None
        );
        let skips = stats
            .get(concat!("角色甲", "\0", "1"))
            .map(|stat| stat.skips.as_slice());
        assert_eq!(skips.map(|skips| skips.len()), Some(1));
        assert_eq!(
            skips.and_then(|skips| skips.first()).map(|skip| &skip.why),
            Some(&"没有这个指令".to_owned())
        );
    }

    #[test]
    fn gap_text_formats_each_item_shortage() {
        let text = gap_text(&[BattleGap {
            item: "解毒药".to_owned(),
            held: 0,
            basis: "规则 3".to_owned(),
            skips: 2,
            error: None,
        }]);
        assert_eq!(text, "缺口:解毒药 0 个,规则 3 跳过了 2 次");
    }
}
