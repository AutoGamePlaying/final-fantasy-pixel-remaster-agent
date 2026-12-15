//! `query("scenarioflags")`: FF5's four scenario-flag banks and the `Calc` variable tables
//! (bridge 0.14.11). `flags` is the complete 0/1 table keyed `ScenarioFlagN[index]`, so a missing
//! key means that slot could not be read rather than "unset". `banks` is the same read as the set
//! indices per bank (either form is enough; the runner compares `flags`). An old bridge that does
//! not know the op returns no member, and the caller gets `{ready:false}`.
//!
//! Corresponds to TypeScript `src/io/replies/scenarioflags.ts`.

use std::collections::BTreeMap;

use serde::Serialize;
use serde_json::Value;

use super::common::{
    ReplyError, boolean_or_false, int_or_null, list_or_empty, number_as_i64, record_or_null,
    reply_member,
};

/// Reply payload of `query("scenarioflags")`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScenarioFlags {
    /// False when the bridge did not answer (old plugin) or `DataStorage` is not ready.
    pub ready: bool,
    /// `ScenarioFlagN[index]` -> `0`/`1`. A missing key means that slot was unreadable.
    pub flags: BTreeMap<String, i64>,
    /// Bank name (`ScenarioFlag1`...) -> indices whose bit is set; empty when the bank is empty.
    pub banks: BTreeMap<String, Vec<i64>>,
    /// `ScenarioVariable[index]` and the three local tables -> integer value.
    pub variables: BTreeMap<String, i64>,
    /// Number of flag entries the bridge reported.
    pub total: i64,
    /// Number of variable slots the bridge reported.
    pub variable_total: i64,
}

const ACTION: &str = "查剧情旗标";

/// Parses a `query("scenarioflags")` reply.
pub fn parse_scenario_flags(reply: &Value) -> Result<ScenarioFlags, ReplyError> {
    let member = reply_member(reply, "scenarioflags", ACTION)?;
    let Some(body) = record_or_null(member, "scenarioflags", ACTION)? else {
        return Ok(ScenarioFlags {
            ready: false,
            flags: BTreeMap::new(),
            banks: BTreeMap::new(),
            variables: BTreeMap::new(),
            total: 0,
            variable_total: 0,
        });
    };
    let flags = number_map(body.get("flags"), "scenarioflags.flags")?;
    let variables = number_map(body.get("variables"), "scenarioflags.variables")?;
    let total = int_or_null(body.get("total"), "scenarioflags.total", ACTION)?
        .unwrap_or(flags.len() as i64);
    let variable_total = int_or_null(
        body.get("variableTotal"),
        "scenarioflags.variableTotal",
        ACTION,
    )?
    .unwrap_or(variables.len() as i64);
    Ok(ScenarioFlags {
        ready: boolean_or_false(body.get("ready"), "scenarioflags.ready", ACTION)?,
        flags,
        banks: index_map(body.get("banks"), "scenarioflags.banks")?,
        variables,
        total,
        variable_total,
    })
}

/// A flag/variable table: missing is empty, boolean becomes `0`/`1`, anything else is an error.
fn number_map(value: Option<&Value>, path: &str) -> Result<BTreeMap<String, i64>, ReplyError> {
    let mut map = BTreeMap::new();
    let Some(raw) = record_or_null(value, path, ACTION)? else {
        return Ok(map);
    };
    for (key, item) in raw {
        let parsed = match item {
            Value::Bool(flag) => i64::from(*flag),
            Value::Number(number) => match number_as_i64(number) {
                Some(integer) => integer,
                None => {
                    return Err(ReplyError::new(format!(
                        "{ACTION}失败:{path}[{key}] 不是数字或布尔值"
                    )));
                }
            },
            _ => {
                return Err(ReplyError::new(format!(
                    "{ACTION}失败:{path}[{key}] 不是数字或布尔值"
                )));
            }
        };
        map.insert(key.clone(), parsed);
    }
    Ok(map)
}

/// `{ScenarioFlag1: [0, 3]}`: arrays of integer indices, checked one by one.
fn index_map(value: Option<&Value>, path: &str) -> Result<BTreeMap<String, Vec<i64>>, ReplyError> {
    let mut map = BTreeMap::new();
    let Some(raw) = record_or_null(value, path, ACTION)? else {
        return Ok(map);
    };
    for (key, item) in raw {
        let items = list_or_empty(Some(item), &format!("{path}[{key}]"), ACTION)?;
        let mut indices = Vec::with_capacity(items.len());
        for (position, index) in items.iter().enumerate() {
            let Some(integer) = index.as_number().and_then(number_as_i64) else {
                return Err(ReplyError::new(format!(
                    "{ACTION}失败:{path}[{key}][{position}] 不是整数"
                )));
            };
            indices.push(integer);
        }
        map.insert(key.clone(), indices);
    }
    Ok(map)
}
