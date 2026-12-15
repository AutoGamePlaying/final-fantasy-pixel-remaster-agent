//! `send("route")`: the game's own route search to a cell. The bridge tries several entry
//! points and reports which one produced the path in `tries.used`; old code trusts only a
//! `theirs` result because the fallback `simple` search walks through walls (10-27).
//!
//! Corresponds to TypeScript `src/io/replies/route.ts`.

use serde::Serialize;
use serde_json::Value;

use super::common::{
    Cell, Point, ReplyError, cell_or_null, list_or_empty, point_of, record_or_null, reply_member,
    serialize_js_points, string_or_null,
};

/// Which route-search entry point produced `cells`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RouteTries {
    /// The search that produced `cells` (`theirs`, `simple`, ...); `None` when none did.
    pub used: Option<String>,
}

/// Reply payload of `send("route")`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RouteResult {
    /// The player cell the search started from.
    pub from: Option<Cell>,
    /// The game's route points as returned (`x`/`y` in its own local units, often 16 px per cell),
    /// not map cells; empty when the search found nothing. Old code converted them from `from`
    /// and the first point's offset.
    #[serde(serialize_with = "serialize_js_points")]
    pub cells: Vec<Point>,
    /// Which search produced the route; `used` is the field the old code checks. 10-27 map 261:
    /// `theirs` found nothing and `used` was `simple`, a straight line through walls; only a
    /// `theirs` result is trusted.
    pub tries: RouteTries,
}

const ACTION: &str = "查路线";

/// Parses a `send("route")` reply.
pub fn parse_route(reply: &Value) -> Result<RouteResult, ReplyError> {
    let member = reply_member(reply, "route", ACTION)?;
    let Some(body) = record_or_null(member, "route", ACTION)? else {
        return Ok(RouteResult {
            from: None,
            cells: Vec::new(),
            tries: RouteTries { used: None },
        });
    };
    let tries = record_or_null(body.get("tries"), "route.tries", ACTION)?;
    let raw_cells = list_or_empty(body.get("cells"), "route.cells", ACTION)?;
    let mut cells = Vec::with_capacity(raw_cells.len());
    for (index, item) in raw_cells.iter().enumerate() {
        let path = format!("route.cells[{index}]");
        if item.is_null() {
            return Err(ReplyError::new(format!("{ACTION}失败:{path} 不是 [x, y]")));
        }
        cells.push(point_of(item, &path, ACTION)?);
    }
    Ok(RouteResult {
        from: cell_or_null(body.get("from"), "route.from", ACTION)?,
        cells,
        tries: RouteTries {
            used: match tries {
                None => None,
                Some(map) => string_or_null(map.get("used"), "route.tries.used", ACTION)?,
            },
        },
    })
}
