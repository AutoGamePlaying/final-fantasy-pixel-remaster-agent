//! Returns freed heap pages to the operating system after large temporary allocations.
//!
//! 12-16: an end-to-end run on the Linux dev box submitted chapter 2 plans through fake-game
//! pre-runs. Every `submit_chapter_plan` grew the resident `ffpr-module` process by roughly
//! 500 MB; by the fifteenth submission it reached 9 GB and was OOM-killed. Calling
//! `malloc_trim(0)` from gdb dropped resident memory from 1.29 GB to 105 MB. Later investigation
//! found two causes working together:
//! - The static gate path (re-reading every script and building the flag graph on a
//!   `spawn_blocking` thread) freed large temporary buffers into glibc's per-thread arenas, which
//!   did not return them to the OS; `malloc_trim` reclaims those freed pages.
//! - The fake-game pre-run path had a real leak of roughly 850 MB per run: the shop/story `Arc`
//!   cycle in `sim/game_io.rs` kept both alive after `SimGameIO` was dropped; it was fixed by
//!   holding a `Weak` story slot in the shop close callback.
//!
//! Each pre-run calls [`release_free_memory`] after `spawn_blocking` finishes, whether it
//! succeeded or failed, trimming freed arena pages from both the gate and pre-run threads.

/// Asks the allocator to release free heap pages back to the operating system.
///
/// On Linux with glibc this calls `malloc_trim(0)`. Everywhere else it is a no-op, so callers do
/// not need platform `cfg`s.
pub fn release_free_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        unsafe extern "C" {
            fn malloc_trim(pad: usize) -> i32;
        }
        // SAFETY: `malloc_trim` is glibc's thread-safe allocator entry point taking a `size_t`
        // padding argument. Passing 0 only asks glibc to release free memory; it has no pointer
        // arguments, invalid inputs, or aliasing preconditions, and the return value is ignored.
        unsafe {
            let _ = malloc_trim(0);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn release_free_memory_is_callable_without_panicking() {
        super::release_free_memory();
        super::release_free_memory();
    }
}
