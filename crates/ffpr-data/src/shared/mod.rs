//! L0 shared utilities: six-game registry, loosely typed JSON value helpers, JS number
//! formatting and rounding, icon-tag text cleaning, and repository/runtime path resolution.
//!
//! Corresponds to `src/shared/` (`docs/migration-plan.md` §3, `docs/rust-plan.md` §2).

pub mod games;
pub mod js;
pub mod paths;
pub mod text;
pub mod values;

pub use games::{
    GAMES, Game, TOTAL_ACHIEVEMENTS, UnknownGame, by_app_id, by_key, game_heading, title_of,
};
pub use js::{format_js_number, js_round, write_js_number};
pub use paths::{
    Env, deps_dir, game_export_root, game_files_dir, knowledge_dir, repo_dir, repo_dir_from,
    run_dir,
};
pub use text::{clean_icon_tags, clean_name, clean_name_value};
pub use values::{
    Json, floor_div, floor_mod, is_record, list, num, py_round, record, records, text, truthy,
};
