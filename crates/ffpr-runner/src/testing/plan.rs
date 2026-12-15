//! Chapter plan helpers for runner tests (`test/runner/chapter/plan.ts`).

use ffpr_skills::battle::rules::Strategy;

use crate::plan::{
    BossReference, ChapterBossLostFallback, ChapterFallback, ChapterPlan, ChestReference,
    EventReference, MapReference, PlanBoss, PlanEquipMode, PlanPrep, PlanStation,
    PlanStationAction, RestorePointReference, SavePointReference, SegmentPlan, StationTarget,
};

pub fn boss_target() -> StationTarget {
    StationTarget::Boss(BossReference {
        group_id: 900,
        name: None,
    })
}

pub fn chest_target() -> StationTarget {
    StationTarget::Chest(ChestReference {
        map_id: 10,
        flag_id: 11,
        name: None,
    })
}

pub fn restore_target() -> StationTarget {
    StationTarget::RestorePoint(RestorePointReference {
        map_id: 10,
        cell: [3, 3],
        name: None,
    })
}

pub fn save_target() -> StationTarget {
    StationTarget::SavePoint(SavePointReference {
        map_id: 10,
        cell: [1, 3],
        name: None,
    })
}

pub fn road_target() -> StationTarget {
    StationTarget::Map(MapReference {
        map_id: 12,
        name: None,
    })
}

pub fn boss_table() -> Strategy {
    Strategy {
        version: 2,
        summary: None,
        roles: Default::default(),
        reactions: Vec::new(),
        phases: Vec::new(),
        rules: Vec::new(),
    }
}

pub fn prep() -> PlanPrep {
    PlanPrep {
        jobs: Vec::new(),
        equip: PlanEquipMode::Keep,
        buy: Vec::new(),
        rows: Vec::new(),
    }
}

pub fn station(index: i64, action: PlanStationAction, target: StationTarget) -> PlanStation {
    PlanStation {
        index,
        target,
        do_action: action,
        why: None,
        choose: None,
        until: None,
        items: None,
        optional: None,
        book: None,
    }
}

pub fn boss(value: Option<StationTarget>) -> PlanBoss {
    let group_id = match value {
        Some(StationTarget::Boss(reference)) => reference.group_id,
        _ => 900,
    };
    PlanBoss {
        target: BossReference {
            group_id,
            name: None,
        },
        heal_first: false,
        save_first: None,
        tables: vec![boss_table()],
        notes: None,
    }
}

pub fn segment(index: i64, section: &str, stations: Vec<PlanStation>) -> SegmentPlan {
    SegmentPlan {
        version: 2,
        index,
        section: section.to_owned(),
        goal: format!("跑完{section}"),
        prep: prep(),
        stations,
        battle: Vec::new(),
        bosses: vec![boss(None)],
        turn_back: Vec::new(),
        notes: None,
        dropped: None,
    }
}

pub fn fallback(extra: Option<ChapterFallback>) -> ChapterFallback {
    match extra {
        Some(value) => value,
        None => ChapterFallback {
            retries: 1,
            boss_lost: ChapterBossLostFallback {
                levels: 1,
                where_map: Some(MapReference {
                    map_id: 12,
                    name: None,
                }),
                tries: 1,
            },
            skip_optional: true,
            heal_below_pct: 30.0,
        },
    }
}

pub fn chapter(segments: Vec<SegmentPlan>) -> ChapterPlan {
    ChapterPlan {
        version: 2,
        chapter: 1,
        goal: "在假游戏里跑完测试章".to_owned(),
        end_event: Some(EventReference {
            map_id: 10,
            file: "ev_boss.json".to_owned(),
            entity_id: 6,
            name: None,
        }),
        segments,
        growth: Vec::new(),
        fallback: fallback(None),
        skipped: None,
        notes: None,
    }
}
