//! The one save slot this project owns and the display-order mapping the save list needs.
//! 10-29: FF5 also writes slot 20, like the five games restarted for the new engine; a list that
//! stops at 19 must never confirm on the wrong slot.
//!
//! The game's display order starts with the two autosave slots `[21, 22]` and then `[1..20]`;
//! `saveui.slots` keeps that order and `cursor` indexes it, while `current` is the highlighted
//! slot id itself.
//!
//! Corresponds to TypeScript `src/skills/menu/slots.ts`.

use ffpr_io::replies::SaveUi;

/// The only slot this project writes; reading any other would touch the user's saves.
pub const SAVE_SLOT: i64 = 20;

/// Resolves the highlighted slot id from `ui.slots[ui.cursor]`, falling back to `ui.current`.
pub fn highlighted_slot(ui: &SaveUi) -> Option<i64> {
    if let Some(cursor) = ui.cursor
        && let Ok(index) = usize::try_from(cursor)
        && let Some(&slot) = ui.slots.get(index)
    {
        return Some(slot);
    }
    ui.current
}
