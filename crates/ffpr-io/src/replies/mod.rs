//! The one definition of every bridge/pilot reply the engine reads, keyed by the call that
//! produces it. `io/sim` returns these shapes and skills narrow with these functions; a missing
//! field becomes `None` or an empty `Vec` only when the two mean the same thing for that field,
//! while a wrong type is an error. Fields where "not sent / unreadable" differs from "read and
//! empty" (learned abilities, battle rows, shop rows, achievement master, monster lists) keep
//! `None`, and `list_or_empty` is not used on them.
//!
//! Corresponds to TypeScript `src/io/replies/index.ts` (`docs/migration-plan.md` §3 L2 and §4).

pub mod achievements;
pub mod battle;
pub mod battlemenu;
pub mod bestiary;
pub mod bluemagic;
pub mod cells;
pub mod collision;
pub mod common;
pub mod config;
pub mod encounters;
pub mod entities;
pub mod gameover;
pub mod items;
pub mod keys;
pub mod leave;
pub mod menu;
pub mod monsters;
pub mod pos;
pub mod route;
pub mod sample;
pub mod saveui;
pub mod scenarioflags;
pub mod shop;
pub mod status;
pub mod story;
pub mod textinput;
pub mod timer;
pub mod title;
pub mod treasureflags;
pub mod vehicles;
pub mod walkpath;

pub use achievements::*;
pub use battle::*;
pub use battlemenu::*;
pub use bestiary::*;
pub use bluemagic::*;
pub use cells::*;
pub use collision::*;
pub use common::{Cell, Point, ReplyError};
pub use config::*;
pub use encounters::*;
pub use entities::*;
pub use gameover::*;
pub use items::*;
pub use keys::*;
pub use leave::*;
pub use menu::*;
pub use monsters::*;
pub use pos::*;
pub use route::*;
pub use sample::*;
pub use saveui::*;
pub use scenarioflags::*;
pub use shop::*;
pub use status::*;
pub use story::*;
pub use textinput::*;
pub use timer::*;
pub use title::*;
pub use treasureflags::*;
pub use vehicles::*;
pub use walkpath::*;

#[cfg(test)]
mod tests;
