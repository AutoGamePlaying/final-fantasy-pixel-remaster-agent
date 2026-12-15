//! `query("shop")`: the open shop's command menu, products, the drawn buy/sell rows and the
//! quantity window (`bridge/README.md` `查询通道` shop, 0.7.3/0.13.2). `state` says which window
//! has the keys; `listCursor` indexes the game's product list, while `cursor` is translated to
//! the filtered, drawn `rows` (the sell list has no focus cursor, so use `cursor` there).
//!
//! Corresponds to TypeScript `src/io/replies/shop.ts`.

use serde::Serialize;
use serde_json::Value;

use super::common::{
    ReplyError, boolean_or_false, boolean_or_null, int_or_null, list_or_empty, name_or_null,
    record_or_null, reply_member, string_or_null, strings_or_empty,
};

/// One product listed in the shop's product array.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShopProduct {
    pub name: Option<String>,
    pub id: Option<i64>,
    /// Buy price in gil.
    pub buy: Option<i64>,
    /// Content type: `Item` / `Weapon` / `Armor` / `Magic` / `Ability` ...
    #[serde(rename = "type")]
    pub r#type: Option<String>,
}

/// Per-member equip marks for the highlighted shop product.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShopPartyRow {
    pub name: Option<String>,
    /// False when nobody in the party can equip the highlighted product.
    pub can_equip: bool,
    /// True when this member would be stronger with it.
    pub up: bool,
    /// True when this member would be weaker with it.
    pub down: bool,
    /// True when this member already has it equipped.
    pub equipped: bool,
}

/// One visibly drawn row in the shop buy/sell list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShopRow {
    pub name: Option<String>,
    /// Price text as drawn; `None` when the row has no price.
    pub price: Option<String>,
    /// "How many held" text as drawn (sell list); `None` when not shown.
    pub have: Option<String>,
    /// False when the row cannot be picked.
    pub can_select: bool,
    /// True on the row the focus cursor is drawn on. 0.13.2: the sell list's focus may be false
    /// on every row, so `cursor` is the reliable position there.
    pub focus: bool,
}

/// Shop quantity selection window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShopTrade {
    /// Quantity currently selected.
    pub count: Option<i64>,
    /// Maximum the shop allows.
    pub max: Option<i64>,
    /// Total price in gil.
    pub price: Option<i64>,
}

/// Reply payload of `query("shop")`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Shop {
    pub open: bool,
    /// Which step has the keys: `SelectCommand`, `SelectProduct`, `SelectSellItem` ...; `None`
    /// when unread.
    pub state: Option<String>,
    /// Command ids as text (`Buy`, `Sell`, `Equipment`, `Back` ...).
    pub commands: Vec<String>,
    pub command_cursor: Option<i64>,
    pub products: Vec<ShopProduct>,
    /// Index into the game's product list; present even while the command menu has the keys.
    pub list_cursor: Option<i64>,
    /// Per-member equip marks for the highlighted product, once drawn.
    pub party: Vec<ShopPartyRow>,
    /// The buy/sell list as drawn (filtered, in display order). `None` means the list has not been
    /// drawn or could not be read this frame; an empty `Vec` means it was read and has no rows.
    pub rows: Option<Vec<ShopRow>>,
    /// Cursor index into `rows`; `None` when it matches no drawn row.
    pub cursor: Option<i64>,
    pub trade: Option<ShopTrade>,
}

const ACTION: &str = "查商店";

/// Parses a `query("shop")` reply.
pub fn parse_shop(reply: &Value) -> Result<Shop, ReplyError> {
    let member = reply_member(reply, "shop", ACTION)?;
    let Some(body) = record_or_null(member, "shop", ACTION)? else {
        return Ok(Shop {
            open: false,
            state: None,
            commands: Vec::new(),
            command_cursor: None,
            products: Vec::new(),
            list_cursor: None,
            party: Vec::new(),
            rows: None,
            cursor: None,
            trade: None,
        });
    };
    let trade = record_or_null(body.get("trade"), "shop.trade", ACTION)?;
    let raw_products = list_or_empty(body.get("products"), "shop.products", ACTION)?;
    let mut products = Vec::with_capacity(raw_products.len());
    for (index, item) in raw_products.iter().enumerate() {
        let path = format!("shop.products[{index}]");
        let Some(row) = record_or_null(Some(item), &path, ACTION)? else {
            return Err(ReplyError::new(format!("{ACTION}失败:{path} 不是对象")));
        };
        products.push(ShopProduct {
            name: name_or_null(row.get("name"), &format!("{path}.name"), ACTION)?,
            id: int_or_null(row.get("id"), &format!("{path}.id"), ACTION)?,
            buy: int_or_null(row.get("buy"), &format!("{path}.buy"), ACTION)?,
            r#type: string_or_null(row.get("type"), &format!("{path}.type"), ACTION)?,
        });
    }
    let raw_party = list_or_empty(body.get("party"), "shop.party", ACTION)?;
    let mut party = Vec::with_capacity(raw_party.len());
    for (index, item) in raw_party.iter().enumerate() {
        let path = format!("shop.party[{index}]");
        let Some(row) = record_or_null(Some(item), &path, ACTION)? else {
            return Err(ReplyError::new(format!("{ACTION}失败:{path} 不是对象")));
        };
        party.push(ShopPartyRow {
            name: name_or_null(row.get("name"), &format!("{path}.name"), ACTION)?,
            can_equip: boolean_or_false(row.get("canEquip"), &format!("{path}.canEquip"), ACTION)?,
            up: boolean_or_false(row.get("up"), &format!("{path}.up"), ACTION)?,
            down: boolean_or_false(row.get("down"), &format!("{path}.down"), ACTION)?,
            equipped: boolean_or_false(row.get("equipped"), &format!("{path}.equipped"), ACTION)?,
        });
    }
    let rows = match body.get("rows") {
        None | Some(Value::Null) => None,
        other => {
            let raw_rows = list_or_empty(other, "shop.rows", ACTION)?;
            let mut parsed = Vec::with_capacity(raw_rows.len());
            for (index, item) in raw_rows.iter().enumerate() {
                let path = format!("shop.rows[{index}]");
                let Some(row) = record_or_null(Some(item), &path, ACTION)? else {
                    return Err(ReplyError::new(format!("{ACTION}失败:{path} 不是对象")));
                };
                parsed.push(ShopRow {
                    name: name_or_null(row.get("name"), &format!("{path}.name"), ACTION)?,
                    price: string_or_null(row.get("price"), &format!("{path}.price"), ACTION)?,
                    have: string_or_null(row.get("have"), &format!("{path}.have"), ACTION)?,
                    can_select: boolean_or_null(
                        row.get("canSelect"),
                        &format!("{path}.canSelect"),
                        ACTION,
                    )? != Some(false),
                    focus: boolean_or_false(row.get("focus"), &format!("{path}.focus"), ACTION)?,
                });
            }
            Some(parsed)
        }
    };
    Ok(Shop {
        open: boolean_or_false(body.get("open"), "shop.open", ACTION)?,
        state: string_or_null(body.get("state"), "shop.state", ACTION)?,
        commands: strings_or_empty(body.get("commands"), "shop.commands", ACTION)?,
        command_cursor: int_or_null(body.get("commandCursor"), "shop.commandCursor", ACTION)?,
        products,
        list_cursor: int_or_null(body.get("listCursor"), "shop.listCursor", ACTION)?,
        party,
        rows,
        cursor: int_or_null(body.get("cursor"), "shop.cursor", ACTION)?,
        trade: match trade {
            None => None,
            Some(map) => Some(ShopTrade {
                count: int_or_null(map.get("count"), "shop.trade.count", ACTION)?,
                max: int_or_null(map.get("max"), "shop.trade.max", ACTION)?,
                price: int_or_null(map.get("price"), "shop.trade.price", ACTION)?,
            }),
        },
    })
}
