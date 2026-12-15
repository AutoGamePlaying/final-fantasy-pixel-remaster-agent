//! The one way the engine reaches the game: the seam between the live link and everything above
//! it. Skills, the runner and the planner take a `GameIO`, never a machine or a socket, so tests
//! drive them with a scripted fake or `io/sim`.
//!
//! An implementation is bound to one tool call: its calls, sleeps and waits all end when the
//! supplied cancellation token is cancelled. `run_ps` is live-only; the offline implementation
//! always returns "离线不可用". An unknown op returns an error, never a default success.
//!
//! Corresponds to TypeScript `src/io/types.ts` (`docs/migration-plan.md` §3 and §4).

use async_trait::async_trait;
use serde_json::{Map, Value};
use thiserror::Error;
use tokio_util::sync::CancellationToken;

/// Loosely typed fields sent with one game operation.
pub type Fields = Map<String, Value>;

/// A game result. Shapes vary by op, so callers narrow what they read.
pub type Reply = Map<String, Value>;

/// An error from a game transport or implementation.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{0}")]
pub struct GameIoError(pub String);

impl GameIoError {
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

/// The game interface shared by the live and offline implementations.
#[async_trait]
pub trait GameIO: Send + Sync {
    /// Runs one op. `wait_ms` is how long the agent may take.
    async fn send(
        &self,
        op: &str,
        fields: Option<Fields>,
        wait_ms: Option<u64>,
        cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError>;

    /// Runs one bridge query. An old plugin that does not know the op yields an empty reply.
    async fn query(
        &self,
        query: &str,
        fields: Option<Fields>,
        cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError>;

    /// Runs a captured PowerShell script on the game host.
    async fn run_ps(
        &self,
        script: &str,
        cancellation: &CancellationToken,
    ) -> Result<String, GameIoError>;

    /// Sleeps in polling loops and finishes early when cancelled.
    async fn sleep(&self, ms: u64, cancellation: &CancellationToken) -> Result<(), GameIoError>;

    /// Monotonic time in milliseconds, for deadlines in polling loops.
    fn now(&self) -> f64;
}
