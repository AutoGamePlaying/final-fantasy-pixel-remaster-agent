//! Chinese display text for travel results and data gaps (`docs/game-split.md` §3.2
//! `goalEntranceHint/explainNoPath/travelText`, §4 `skills/travel/diagnostics`). Control flow
//! never parses these lines; every reason is also a structured field on the result.
//!
//! Corresponds to TypeScript `src/skills/travel/diagnostics.ts`.

use ffpr_data::Cell;

use super::graph::MapPathResult;
use super::types::{HopKind, TravelResult};

fn cell_text(cell: Option<Cell>) -> String {
    match cell {
        None => "读不到格子".to_owned(),
        Some([x, y]) => format!("({x}, {y})"),
    }
}

fn how_text(kind: HopKind) -> &'static str {
    match kind {
        HopKind::Ride => "坐电梯",
        HopKind::Script => "用脚本换图",
        HopKind::Exit => "走出口",
    }
}

/// One multi-line description of a planned map path.
pub fn map_path_text(result: &MapPathResult) -> String {
    match result {
        MapPathResult::Found { hops, .. } => {
            if hops.is_empty() {
                return "已经在这张图的目标区里,不用换图".to_owned();
            }
            let mut lines = vec![format!("走 {} 跳:", hops.len())];
            for hop in hops {
                let landing = match hop.landing {
                    None => "(落点没记过)".to_owned(),
                    Some(cell) => format!(",落点 {}", cell_text(Some(cell))),
                };
                lines.push(format!(
                    "  地图 {} {} {} → 地图 {}{landing}",
                    hop.from,
                    cell_text(Some(hop.cell)),
                    how_text(hop.kind),
                    hop.to
                ));
            }
            lines.join("\n")
        }
        MapPathResult::Failed { reason } => {
            let mut lines = vec![reason.detail.clone()];
            for gap in &reason.gaps {
                lines.push(format!("  {}", gap.detail));
            }
            lines.join("\n")
        }
    }
}

/// The old `travelText`: one multi-line result for the report, not a control-flow input.
pub fn travel_text(result: &TravelResult) -> String {
    let mut parts: Vec<String> = Vec::new();
    if result.hops.is_empty() {
        if result.reached {
            let where_text = match result.map_id {
                None => "目标".to_owned(),
                Some(map_id) => format!("地图 {map_id}"),
            };
            parts.push(format!("跳数:0(已经在{where_text})"));
        } else {
            parts.push("没有换图".to_owned());
        }
    } else {
        parts.push(format!("走了 {} 跳:", result.hops.len()));
        for hop in &result.hops {
            let landing = match hop.landing {
                None => String::new(),
                Some(cell) => format!(",落点 {}", cell_text(Some(cell))),
            };
            parts.push(format!(
                "  地图 {} {} {} → 地图 {}{landing}",
                hop.from,
                cell_text(Some(hop.cell)),
                how_text(hop.kind),
                hop.actual
            ));
            if hop.changed {
                parts.push(format!("    (记录里写的是地图 {})", hop.to));
            }
        }
    }
    let where_text = match result.map_id {
        None => "地图读不到".to_owned(),
        Some(map_id) => {
            if let Some(cell) = result.cell {
                format!("地图 {map_id} {}", cell_text(Some(cell)))
            } else {
                format!("地图 {map_id}")
            }
        }
    };
    parts.push(format!("停在:{where_text}"));
    parts.push(result.detail.clone());
    if let super::types::TravelStop::NoPath { gaps, .. } = &result.stop {
        for gap in gaps {
            parts.push(format!("  数据缺口:{gap}"));
        }
    }
    if !result.blocked.is_empty() {
        let blocked = result
            .blocked
            .iter()
            .map(|blocked| {
                format!(
                    "地图 {} {}→地图 {}",
                    blocked.from,
                    cell_text(Some(blocked.cell)),
                    blocked.to
                )
            })
            .collect::<Vec<_>>()
            .join("、");
        parts.push(format!("没走通的出口:{blocked}"));
    }
    if let Some(notes) = &result.notes {
        for note in notes {
            parts.push(format!("注意:{note}"));
        }
    }
    parts.join("\n")
}
