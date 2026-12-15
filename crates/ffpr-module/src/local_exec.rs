//! Helper for driving `!Send` runner/skill futures from `+ Send` AGP module tasks.
//!
//! `ffpr_runner::execute_chapter` yields a `!Send` future because internal skill futures are
//! `!Send`. Mirroring the bridge in `preflight.rs`, [`run_local_future`] drives such futures on a
//! dedicated single-threaded Tokio runtime inside `tokio::task::spawn_blocking`, cancelling the
//! inner token automatically if the outer future is dropped.

use std::future::Future;

use tokio_util::sync::CancellationToken;

/// Cancels `token` on drop unless explicitly disarmed after normal completion.
pub struct CancelOnDrop {
    token: CancellationToken,
    armed: bool,
}

impl CancelOnDrop {
    /// Arms a drop guard that cancels `token` when dropped.
    pub fn new(token: CancellationToken) -> Self {
        Self { token, armed: true }
    }

    /// Disarms the guard so dropping it does not cancel `token`.
    pub fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if self.armed {
            self.token.cancel();
        }
    }
}

/// Drives a `!Send` future constructed by `make_future` on a dedicated single-threaded Tokio
/// runtime inside `spawn_blocking`, bridging it into a `+ Send` async context.
pub async fn run_local_future<F, Fut, T>(
    cancel: CancellationToken,
    label: &'static str,
    make_future: F,
) -> Result<T, String>
where
    F: FnOnce(CancellationToken) -> Fut + Send + 'static,
    Fut: Future<Output = T> + 'static,
    T: Send + 'static,
{
    let mut guard = CancelOnDrop::new(cancel.clone());
    let output = tokio::task::spawn_blocking(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| format!("启动{label}运行时失败：{error}"))?;
        Ok::<T, String>(runtime.block_on(make_future(cancel)))
    })
    .await
    .map_err(|error| format!("{label}任务失败：{error}"))??;
    guard.disarm();
    Ok(output)
}
