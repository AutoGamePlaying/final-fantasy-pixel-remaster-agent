//! Finding menu entries by name and moving a cursor onto them. `steer` reads the cursor after
//! every key instead of sending a blind run: a two-row command menu does not move on Down, and a
//! two-column grid can jump past the target, so Right/Left take over in both cases.
//!
//! Corresponds to TypeScript `src/skills/menu/cursor.ts` (`docs/migration-plan.md` §6 M5).

use std::future::Future;

use ffpr_io::client::KeysOptions;

use super::context::{MenuContext, MenuError, press};

/// Default iteration budget for [`steer`].
pub const DEFAULT_STEER_TRIES: usize = 40;

/// Adapter so [`pick`] accepts slices of `&str`, `String`, `Option<&str>`, or `Option<String>`.
pub trait AsName {
    fn as_name(&self) -> Option<&str>;
}

impl AsName for &str {
    fn as_name(&self) -> Option<&str> {
        Some(self)
    }
}

impl AsName for String {
    fn as_name(&self) -> Option<&str> {
        Some(self.as_str())
    }
}

impl AsName for &String {
    fn as_name(&self) -> Option<&str> {
        Some(self.as_str())
    }
}

impl AsName for Option<&str> {
    fn as_name(&self) -> Option<&str> {
        *self
    }
}

impl AsName for Option<String> {
    fn as_name(&self) -> Option<&str> {
        self.as_deref()
    }
}

impl AsName for Option<&String> {
    fn as_name(&self) -> Option<&str> {
        self.map(String::as_str)
    }
}

/// Index of the entry whose name matches `wanted` (exact first, then containment).
pub fn pick<T: AsName>(names: &[T], wanted: &str) -> Option<usize> {
    for (i, item) in names.iter().enumerate() {
        if item.as_name() == Some(wanted) {
            return Some(i);
        }
    }
    for (i, item) in names.iter().enumerate() {
        if let Some(name) = item.as_name()
            && !name.is_empty()
            && !wanted.is_empty()
            && (wanted.contains(name) || name.contains(wanted))
        {
            return Some(i);
        }
    }
    None
}

/// Sends a repeated `Down*N` or `Up*N` run from `at` to `to` when they differ.
pub async fn move_cursor(context: &MenuContext<'_>, at: i64, to: i64) -> Result<(), MenuError> {
    if to != at {
        let key = if to > at { "Down" } else { "Up" };
        let spec = format!("{key}*{}", to.abs_diff(at));
        press(
            context,
            &[spec.as_str()],
            KeysOptions {
                gap: Some(110),
                via: None,
            },
        )
        .await?;
    }
    Ok(())
}

/// Move a menu cursor to `target` one key at a time, reading the cursor after each press. Lists go
/// Up/Down; when Down does not move the cursor (a row of commands) or jumps past the target (a
/// two-column grid), Right/Left take over. Returns `false` if the cursor gets stuck.
pub async fn steer<R, RFut, P, PFut, E>(
    mut read: R,
    mut press_key: P,
    target: i64,
    tries: Option<usize>,
) -> Result<bool, E>
where
    R: FnMut() -> RFut,
    RFut: Future<Output = Result<Option<i64>, E>>,
    P: FnMut(&'static str) -> PFut,
    PFut: Future<Output = Result<(), E>>,
{
    let tries = tries.unwrap_or(DEFAULT_STEER_TRIES);
    let mut keys = ["Down", "Up"];
    for _ in 0..tries {
        let Some(at) = read().await? else {
            return Ok(false);
        };
        if at == target {
            return Ok(true);
        }
        let forward = at < target;
        press_key(if forward { keys[0] } else { keys[1] }).await?;
        let now = read().await?;
        let stuck = now == Some(at);
        let overshot = now.is_some_and(|n| if forward { n > target } else { n < target });
        if stuck && keys[0] == "Right" && keys[1] == "Left" {
            return Ok(false);
        }
        if stuck || overshot {
            keys = ["Right", "Left"];
        }
    }
    Ok(read().await? == Some(target))
}
