//! Menu skills: cursor steering, screen presses, item/magic use, job and equipment changes,
//! save/load (slot 20 only), shops, and game-over recovery.
//!
//! Corresponds to TypeScript directory `src/skills/menu/` (`docs/rust-plan.md` §2).

pub mod context;
pub mod cursor;
pub mod equipment;
pub mod format;
pub mod gameover;
pub mod job;
pub mod load;
#[allow(clippy::module_inception)]
pub mod menu;
pub mod save;
pub mod screens;
pub mod shop;
pub mod slots;

pub use context::{MenuContext, MenuError, menu_context, press};
pub use cursor::{AsName, DEFAULT_STEER_TRIES, move_cursor, pick, steer};
pub use equipment::{STRONGEST, optimize_equipment};
pub use format::{key_runs, show, show_value};
pub use gameover::{read_gameover, recover_from_gameover};
pub use job::change_job;
pub use load::{load_game, load_slot_from_menu};
pub use menu::{
    DEFAULT_ITEM_GAP_MS, GridListState, SteerGridResult, cast, leave_menu, party_state,
    steer_grid_list, use_item, wait_menu,
};
pub use save::{DEFAULT_SAVE_TIMER_MIN_SECONDS, move_to_slot, save_game, save_ui};
pub use screens::{PRESS_KEYS, press_keys, press_on_screen};
pub use shop::{
    GEAR, buy, find_row, gear_report, gil, open_products, sell, shop_state, to_command_menu,
    wait_party, who_can,
};
pub use slots::{SAVE_SLOT, highlighted_slot};

#[cfg(test)]
mod tests;
