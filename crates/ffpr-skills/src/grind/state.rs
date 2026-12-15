//! One grind snapshot and the stop/budget arithmetic (docs/game-split.md §3.3 `readSnapshot`,
//! `needsRest`, `stopReason`, `finish`, §4 `skills/grind/state` and §5 task I). A failed party or
//! position read is `unknown`, not a full party; the loop must not keep walking on it.
//!
//! Corresponds to TypeScript `src/skills/grind/state.ts`.

use ffpr_data::Cell;
use ffpr_data::shared::{format_js_number, js_round};
use ffpr_io::replies::PartyMember;
use ffpr_io::{GameIO, create_game_client};
use serde::{Deserialize, Serialize, Serializer};
use tokio_util::sync::CancellationToken;

const MAX_SAFE_INT_F64: f64 = 9_007_199_254_740_991.0;

/// Serializes an `f64` matching JavaScript's JSON output: whole numbers emit without `.0`.
pub(crate) struct JsF64(pub f64);

impl Serialize for JsF64 {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let value = self.0;
        if value == 0.0 {
            return serializer.serialize_i64(0);
        }
        if value.is_finite()
            && value.fract() == 0.0
            && (-MAX_SAFE_INT_F64..=MAX_SAFE_INT_F64).contains(&value)
        {
            return serializer.serialize_i64(value as i64);
        }
        serializer.serialize_f64(value)
    }
}

/// `serde(serialize_with)` helper for a single JS-style number.
pub(crate) fn serialize_js_f64<S: Serializer>(
    value: &f64,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    JsF64(*value).serialize(serializer)
}

/// `serde(serialize_with)` helper for a nullable JS-style number.
pub(crate) fn serialize_option_js_f64<S: Serializer>(
    value: &Option<f64>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    value.map(JsF64).serialize(serializer)
}

/// Formats a number like JavaScript `Number.prototype.toFixed(0)` for percentages.
fn to_fixed_0(value: f64) -> String {
    if !value.is_finite() || value.abs() >= 1e21 {
        return format_js_number(value);
    }
    let rounded = js_round(value.abs());
    if rounded == 0.0 {
        return if value < 0.0 {
            "-0".to_owned()
        } else {
            "0".to_owned()
        };
    }
    let text = format_js_number(rounded);
    if value < 0.0 {
        format!("-{text}")
    } else {
        text
    }
}

/// One party member in a grind snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GrindMember {
    pub name: String,
    pub level: Option<i64>,
    pub hp: Option<i64>,
    pub max_hp: Option<i64>,
    pub mp: Option<i64>,
    pub max_mp: Option<i64>,
    pub statuses: Vec<String>,
}

/// One complete grind snapshot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GrindSnapshot {
    pub map_id: i64,
    pub cell: Cell,
    pub gil: Option<i64>,
    pub members: Vec<GrindMember>,
    pub min_level: Option<i64>,
    #[serde(serialize_with = "serialize_js_f64")]
    pub min_hp_percent: f64,
    #[serde(serialize_with = "serialize_js_f64")]
    pub min_mp_percent: f64,
    pub fallen: i64,
}

/// Which read failed while taking a snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SnapshotStage {
    Position,
    Party,
}

/// Result of [`read_snapshot`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum SnapshotRead {
    #[serde(rename_all = "camelCase")]
    Ok { snapshot: GrindSnapshot },
    #[serde(rename_all = "camelCase")]
    Unknown {
        stage: SnapshotStage,
        detail: String,
    },
}

impl SnapshotRead {
    pub fn snapshot(&self) -> Option<&GrindSnapshot> {
        match self {
            Self::Ok { snapshot } => Some(snapshot),
            Self::Unknown { .. } => None,
        }
    }
}

fn percent(value: Option<i64>, max: Option<i64>) -> Option<f64> {
    let (Some(value), Some(max)) = (value, max) else {
        return None;
    };
    if max <= 0 {
        return None;
    }
    Some((100.0 * value as f64) / max as f64)
}

fn member_of(member: &PartyMember) -> GrindMember {
    GrindMember {
        name: member.name.clone().unwrap_or_else(|| "?".to_owned()),
        level: member.lv,
        hp: member.hp,
        max_hp: member.max_hp,
        mp: member.mp,
        max_mp: member.max_mp,
        statuses: member.status.clone(),
    }
}

/// Read the party, money and position in one pass; each failed stage is a separate `unknown`.
pub async fn read_snapshot(io: &dyn GameIO, cancel: &CancellationToken) -> SnapshotRead {
    let client = create_game_client(io, cancel);
    let position = match client.pos().await {
        Ok(position) => position,
        Err(error) => {
            return SnapshotRead::Unknown {
                stage: SnapshotStage::Position,
                detail: format!("读位置失败:{error}"),
            };
        }
    };
    let (Some(map_id), Some(cell)) = (position.map, position.cell) else {
        return SnapshotRead::Unknown {
            stage: SnapshotStage::Position,
            detail: "位置回复里没有地图号或格子,不能确定还在刷怪区域".to_owned(),
        };
    };
    let sample = match client.sample().await {
        Ok(sample) => sample,
        Err(error) => {
            return SnapshotRead::Unknown {
                stage: SnapshotStage::Party,
                detail: format!("读队伍失败:{error}"),
            };
        }
    };
    let members: Vec<GrindMember> = sample.party.iter().map(member_of).collect();
    if members.is_empty() {
        return SnapshotRead::Unknown {
            stage: SnapshotStage::Party,
            detail: "队伍回复是空的,不能判断血量和等级".to_owned(),
        };
    }
    let levels: Vec<i64> = members.iter().filter_map(|member| member.level).collect();
    let hp: Vec<f64> = members
        .iter()
        .filter_map(|member| percent(member.hp, member.max_hp))
        .collect();
    let mp: Vec<f64> = members
        .iter()
        .filter_map(|member| percent(member.mp, member.max_mp))
        .collect();
    let min_level = levels.iter().copied().min();
    let min_hp_percent = hp.iter().copied().reduce(f64::min).unwrap_or(100.0);
    let min_mp_percent = mp.iter().copied().reduce(f64::min).unwrap_or(100.0);
    let fallen = members
        .iter()
        .filter(|member| member.hp.unwrap_or(0) <= 0)
        .count() as i64;
    let gil = sample.user.and_then(|user| user.gil);
    SnapshotRead::Ok {
        snapshot: GrindSnapshot {
            map_id,
            cell,
            gil,
            members,
            min_level,
            min_hp_percent,
            min_mp_percent,
            fallen,
        },
    }
}

/// The old grind's rest line: below either threshold, the party leaves to recover.
pub fn needs_rest(snapshot: &GrindSnapshot, rest_hp_percent: f64, rest_mp_percent: f64) -> bool {
    snapshot.fallen > 0
        || snapshot.min_hp_percent < rest_hp_percent
        || snapshot.min_mp_percent < rest_mp_percent
}

/// A short Chinese summary for the report; control flow does not parse it.
pub fn snapshot_text(snapshot: &GrindSnapshot) -> String {
    let level = match snapshot.min_level {
        None => "等级读不到".to_owned(),
        Some(level) => format!("全队最低等级 {level}"),
    };
    let gold = match snapshot.gil {
        None => "钱读不到".to_owned(),
        Some(gil) => format!("钱 {gil}"),
    };
    format!(
        "{gold},{level},HP {}%,MP {}%",
        to_fixed_0(snapshot.min_hp_percent),
        to_fixed_0(snapshot.min_mp_percent)
    )
}

#[cfg(test)]
mod tests {
    use tokio_util::sync::CancellationToken;

    use super::{
        GrindMember, GrindSnapshot, SnapshotRead, SnapshotStage, needs_rest, read_snapshot,
        snapshot_text,
    };
    use crate::testing::grind::{FakeGrindMember, FakeGrindOptions, FakeGrindWorld};

    #[tokio::test]
    async fn read_snapshot_computes_minimums_fallen_count_and_gil_from_pos_and_sample() {
        let world = FakeGrindWorld::new(FakeGrindOptions {
            map_id: Some(500),
            cell: Some([3, 4]),
            gil: Some(250),
            party: Some(vec![
                FakeGrindMember {
                    name: "角色甲".to_owned(),
                    level: 10,
                    hp: 0,
                    max_hp: 80,
                    mp: 20,
                    max_mp: 40,
                },
                FakeGrindMember {
                    name: "角色乙".to_owned(),
                    level: 8,
                    hp: 40,
                    max_hp: 80,
                    mp: 10,
                    max_mp: 40,
                },
            ]),
            ..Default::default()
        });
        let cancel = CancellationToken::new();

        let read = read_snapshot(&world, &cancel).await;

        let SnapshotRead::Ok { snapshot } = read else {
            panic!("expected ok, got {read:?}");
        };
        assert_eq!(snapshot.map_id, 500);
        assert_eq!(snapshot.cell, [3, 4]);
        assert_eq!(snapshot.gil, Some(250));
        assert_eq!(snapshot.members.len(), 2);
        assert_eq!(snapshot.members[0].name, "角色甲");
        assert_eq!(snapshot.members[0].level, Some(10));
        assert_eq!(snapshot.members[0].max_hp, Some(80));
        assert!(snapshot.members[0].statuses.is_empty());
        assert_eq!(snapshot.min_level, Some(8));
        assert_eq!(snapshot.min_hp_percent, 0.0);
        assert_eq!(snapshot.min_mp_percent, 25.0);
        assert_eq!(snapshot.fallen, 1);
        let encoded = serde_json::to_string(&snapshot).expect("serialize snapshot");
        assert_eq!(
            encoded,
            r#"{"mapId":500,"cell":[3,4],"gil":250,"members":[{"name":"角色甲","level":10,"hp":0,"maxHp":80,"mp":20,"maxMp":40,"statuses":[]},{"name":"角色乙","level":8,"hp":40,"maxHp":80,"mp":10,"maxMp":40,"statuses":[]}],"minLevel":8,"minHpPercent":0,"minMpPercent":25,"fallen":1}"#
        );
        assert_eq!(
            serde_json::to_string(&SnapshotRead::Unknown {
                stage: SnapshotStage::Position,
                detail: "没位置".to_owned(),
            })
            .expect("serialize snapshot read"),
            r#"{"kind":"unknown","stage":"position","detail":"没位置"}"#
        );
    }

    #[test]
    fn needs_rest_flags_fallen_or_low_vitals_and_snapshot_text_rounds_percentages() {
        let mut snapshot = GrindSnapshot {
            map_id: 500,
            cell: [1, 1],
            gil: Some(250),
            members: vec![GrindMember {
                name: "角色甲".to_owned(),
                level: Some(8),
                hp: Some(40),
                max_hp: Some(100),
                mp: Some(25),
                max_mp: Some(100),
                statuses: Vec::new(),
            }],
            min_level: Some(8),
            min_hp_percent: 40.0,
            min_mp_percent: 25.0,
            fallen: 0,
        };
        assert!(!needs_rest(&snapshot, 40.0, 25.0));
        assert!(needs_rest(&snapshot, 41.0, 25.0));
        assert!(needs_rest(&snapshot, 40.0, 26.0));
        snapshot.fallen = 1;
        assert!(needs_rest(&snapshot, 0.0, 0.0));
        snapshot.fallen = 0;
        snapshot.min_hp_percent = 66.666_666_666_666_66;
        snapshot.min_mp_percent = 100.0;
        assert_eq!(
            snapshot_text(&snapshot),
            "钱 250,全队最低等级 8,HP 67%,MP 100%"
        );
        snapshot.gil = None;
        snapshot.min_level = None;
        snapshot.min_hp_percent = 100.0;
        assert_eq!(
            snapshot_text(&snapshot),
            "钱读不到,等级读不到,HP 100%,MP 100%"
        );
    }

    #[tokio::test]
    async fn read_snapshot_reports_an_empty_party_as_unknown_party() {
        let world = FakeGrindWorld::new(FakeGrindOptions {
            map_id: Some(500),
            cell: Some([1, 1]),
            party: Some(Vec::new()),
            ..Default::default()
        });
        let cancel = CancellationToken::new();

        let read = read_snapshot(&world, &cancel).await;

        assert_eq!(
            read,
            SnapshotRead::Unknown {
                stage: SnapshotStage::Party,
                detail: "队伍回复是空的,不能判断血量和等级".to_owned(),
            }
        );
    }
}
