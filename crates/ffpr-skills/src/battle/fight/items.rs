//! The bag, as the battle loop reads it (task 14): held items by display name, and the count the
//! rules see after subtracting what was already ordered this battle. `io` has already stripped
//! the icon tags, so names compare directly with the plan's item names.
//!
//! Corresponds to TypeScript `src/skills/battle/fight/items.ts` (`docs/migration-plan.md` §3 and
//! §6 M5).

use ffpr_io::types::GameIO;
use tokio_util::sync::CancellationToken;

use crate::battle::rules::OrderedMap;
use crate::menu::{MenuContext, MenuError, menu_context};

/// The bag by display name.
pub async fn held_items(
    io: &dyn GameIO,
    cancel: &CancellationToken,
) -> Result<OrderedMap<i64>, MenuError> {
    held_items_with(&menu_context(io, cancel)).await
}

/// The same read with an already built client (the fight loop reads it every turn).
pub async fn held_items_with(context: &MenuContext<'_>) -> Result<OrderedMap<i64>, MenuError> {
    let mut held = OrderedMap::new();
    for item in context.items().await?.normal {
        let name = item.name.as_deref().map(str::trim).unwrap_or("");
        if name.is_empty() {
            continue;
        }
        held.insert(name.to_owned(), item.count.unwrap_or(0));
    }
    Ok(held)
}

/// What the rules read: the bag less what was already ordered this battle, whichever is fewer.
/// `bag` is the bag as it began and `ordered` what was ordered since (10-20: three potions went
/// where one was meant).
pub fn items_for_rules(
    current: &OrderedMap<i64>,
    bag: &OrderedMap<i64>,
    ordered: &OrderedMap<i64>,
) -> OrderedMap<i64> {
    if bag.is_empty() || ordered.is_empty() {
        return current.clone();
    }
    let mut reduced = OrderedMap::new();
    for (name, &count) in current.iter() {
        let initial = bag.get(name).copied().unwrap_or(count);
        let used = ordered.get(name).copied().unwrap_or(0);
        let remaining = 0.max(count.min(initial - used));
        reduced.insert(name.to_owned(), remaining);
    }
    reduced
}
