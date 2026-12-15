//! `send("cells")`: a square window of terrain attributes around the player or around an
//! explicit `at` cell (bridge 0.14.0). `attr` is row-major, one number per cell; the bridge
//! sends `null` for a cell it could not read. Coordinates are `x` right, `y` down.
//!
//! Corresponds to TypeScript `src/io/replies/cells.ts`.

use serde::Serialize;
use serde_json::Value;

use super::common::{
    Cell, ReplyError, cell_or_null, int_or_null, list_or_empty, record_or_null, reply_member,
};

/// Square window of terrain attributes around the player or a requested cell.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Cells {
    /// The player's cell at read time; stays the player even when `at` moved the window.
    pub center: Option<Cell>,
    /// The requested window centre, or the player cell when `at` was absent.
    pub at: Option<Cell>,
    /// Top-left cell of the window.
    pub origin: Option<Cell>,
    /// Row-major terrain codes; `None` marks a cell the game could not read.
    pub attr: Vec<Vec<Option<i64>>>,
}

const ACTION: &str = "查地形";

/// Parses a `send("cells")` reply.
pub fn parse_cells(reply: &Value) -> Result<Cells, ReplyError> {
    let member = reply_member(reply, "cells", ACTION)?;
    let Some(body) = record_or_null(member, "cells", ACTION)? else {
        return Ok(Cells {
            center: None,
            at: None,
            origin: None,
            attr: Vec::new(),
        });
    };
    let raw_rows = list_or_empty(body.get("attr"), "cells.attr", ACTION)?;
    let mut attr = Vec::with_capacity(raw_rows.len());
    for (y, row) in raw_rows.iter().enumerate() {
        let cells = list_or_empty(Some(row), &format!("cells.attr[{y}]"), ACTION)?;
        let mut parsed_row = Vec::with_capacity(cells.len());
        for (x, item) in cells.iter().enumerate() {
            parsed_row.push(int_or_null(
                Some(item),
                &format!("cells.attr[{y}][{x}]"),
                ACTION,
            )?);
        }
        attr.push(parsed_row);
    }
    Ok(Cells {
        center: cell_or_null(body.get("center"), "cells.center", ACTION)?,
        at: cell_or_null(body.get("at"), "cells.at", ACTION)?,
        origin: cell_or_null(body.get("origin"), "cells.origin", ACTION)?,
        attr,
    })
}
