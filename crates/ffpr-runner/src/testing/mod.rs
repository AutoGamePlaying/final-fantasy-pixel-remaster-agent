#![allow(dead_code)]
//! Shared runner test fixtures and fakes (`test/runner/**/fake-game.ts`, `helpers.ts`, `plan.ts`,
//! and `test/fixtures/io/sim/character.ts`). Only compiled under `cfg(test)`.

pub(crate) mod chapter_fake_game;
pub(crate) mod chapter_harness;
pub(crate) mod chapter_helpers;
pub(crate) mod character;
pub(crate) mod plan;
pub(crate) mod station_fake_game;
pub(crate) mod station_helpers;
