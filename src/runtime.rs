//! Embedded tokio runtime and app-facing async primitives (cubekit-spec §7).
//!
//! A single dedicated OS thread runs a `current_thread` tokio runtime — the SDK's
//! I/O brain. App code never awaits; it spawns work and reads results from a later
//! frame. Everything crosses to the main thread as owned messages / latest-value
//! snapshots, the same semantics as parameters and the display path.
//!
//! Phase 5 skeleton: types and signatures are pinned; logic bodies are `todo!()`
//! and filled by the Phase 5 green implementation.

use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::watch;

/// Why the app is not running (cubekit-spec §3.1). Independent flags.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct PauseCauses {
    /// The app lost focus.
    pub focus_lost: bool,
    /// The display is blanked.
    pub blanked: bool,
}

impl PauseCauses {
    /// Whether any pause cause is active.
    #[must_use]
    pub const fn any(self) -> bool {
        self.focus_lost || self.blanked
    }
}

/// The derived lifecycle state observed by long-lived tasks (cubekit-spec §7.2):
/// the `running` flag plus the current pause causes.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct LifecycleState {
    /// Whether the app is currently running (presentable ∧ power-active).
    pub running: bool,
    /// The current pause causes (meaningful when `!running`).
    pub causes: PauseCauses,
}

/// The effective poll interval for a [`Resource`] given the current run state.
/// While paused, a resource with a `paused_interval` stretches to it; otherwise
/// it keeps its base interval. (Pure helper — deterministic, no I/O.)
#[must_use]
pub fn paused_aware_interval(
    _running: bool,
    _base: Duration,
    _paused_interval: Option<Duration>,
) -> Duration {
    todo!("Phase 5 green: running ? base : paused_interval.unwrap_or(base)")
}

/// The dedicated-thread tokio runtime and primitive factory.
pub struct Runtime {
    inner: RuntimeInner,
}

// Internal handle bundle (kept private; shape decided by green).
struct RuntimeInner {
    handle: tokio::runtime::Handle,
    lifecycle: watch::Sender<LifecycleState>,
    // green adds: the join handle + shutdown signal for the runtime thread.
}

impl Runtime {
    /// Start the dedicated runtime thread.
    pub fn new() -> std::io::Result<Self> {
        todo!("Phase 5 green: spawn a current_thread runtime on a named thread")
    }

    /// The tokio handle (for internal SDK tasks).
    #[must_use]
    pub fn handle(&self) -> &tokio::runtime::Handle {
        &self.inner.handle
    }

    /// Spawn a one-shot async task. Poll the returned [`Task`] from a later frame.
    pub fn spawn<F>(&self, _fut: F) -> Task<F::Output>
    where
        F: std::future::Future + Send + 'static,
        F::Output: Send + 'static,
    {
        todo!("Phase 5 green: spawn + oneshot result + abort handle")
    }

    /// Spawn CPU-heavy blocking work on the runtime's blocking pool.
    pub fn spawn_blocking<F, T>(&self, _f: F) -> Task<T>
    where
        F: FnOnce() -> T + Send + 'static,
        T: Send + 'static,
    {
        todo!("Phase 5 green: spawn_blocking + oneshot")
    }

    /// A recurring fetch that publishes its latest success as a snapshot. While
    /// the app is paused, polling stretches to `paused_interval` if given.
    pub fn resource<T, F, Fut>(
        &self,
        _interval: Duration,
        _paused_interval: Option<Duration>,
        _factory: F,
    ) -> Resource<T>
    where
        T: Send + Sync + 'static,
        F: Fn() -> Fut + Send + 'static,
        Fut: std::future::Future<Output = anyhow::Result<T>> + Send + 'static,
    {
        todo!("Phase 5 green: resource poll loop honouring lifecycle + paused_interval")
    }

    /// A resource fed by an async stream; each item replaces the latest value.
    pub fn resource_from_stream<T, S>(&self, _stream: S) -> Resource<T>
    where
        T: Send + Sync + 'static,
        S: futures_core::Stream<Item = T> + Send + 'static,
    {
        todo!("Phase 5 green: drive stream, latest-value-wins")
    }

    /// An in-order event channel: send from tasks, drain from frames.
    pub fn events<T: Send + 'static>(&self) -> (EventSender<T>, EventDrain<T>) {
        todo!("Phase 5 green: unbounded mpsc wrapped as sender/drain")
    }

    /// Publish a new lifecycle state to all watchers (called by the run loop).
    pub fn set_lifecycle(&self, _state: LifecycleState) {
        todo!("Phase 5 green: watch send")
    }

    /// A watch receiver of the lifecycle state for long-lived tasks.
    #[must_use]
    pub fn lifecycle_watch(&self) -> watch::Receiver<LifecycleState> {
        self.inner.lifecycle.subscribe()
    }

    /// Signal shutdown and abort any tasks still running after `timeout`, then
    /// join the runtime thread. Target: returns within ~`timeout` + slack.
    pub fn shutdown_timeout(self, _timeout: Duration) {
        todo!("Phase 5 green: signal + bounded join + abort stragglers")
    }
}

/// A handle to a one-shot async task. `take()` yields the result once, from a
/// later frame; dropping the handle aborts the task.
pub struct Task<T> {
    rx: tokio::sync::oneshot::Receiver<T>,
    abort: tokio::task::AbortHandle,
    done: bool,
}

impl<T> Task<T> {
    /// Internal constructor used by the runtime.
    fn new(rx: tokio::sync::oneshot::Receiver<T>, abort: tokio::task::AbortHandle) -> Self {
        Self { rx, abort, done: false }
    }

    /// Non-blocking: returns `Some(result)` once the task has completed, else
    /// `None`. Returns `None` forever after the result has been taken.
    pub fn take(&mut self) -> Option<T> {
        if self.done {
            return None;
        }
        match self.rx.try_recv() {
            Ok(v) => {
                self.done = true;
                Some(v)
            }
            Err(_) => None,
        }
    }

    /// Whether the task has finished (result ready or already taken).
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.done || self.abort.is_finished()
    }
}

impl<T> Drop for Task<T> {
    fn drop(&mut self) {
        self.abort.abort();
    }
}

/// Latest-value-wins async resource (cubekit-spec §7.2): read once per frame.
pub struct Resource<T> {
    state: Arc<ResourceState<T>>,
    _task: Task<()>,
}

struct ResourceState<T> {
    value: arc_swap::ArcSwapOption<T>,
    updated: std::sync::Mutex<Option<Instant>>,
    error: std::sync::Mutex<Option<String>>,
}

impl<T> Resource<T> {
    /// The latest successful value, or `None` if none yet.
    #[must_use]
    pub fn get(&self) -> Option<Arc<T>> {
        self.state.value.load_full()
    }

    /// Time since the last successful update, or `None` if never.
    #[must_use]
    pub fn age(&self) -> Option<Duration> {
        self.state.updated.lock().unwrap().map(|t| t.elapsed())
    }

    /// The most recent error message, if the last attempt failed.
    #[must_use]
    pub fn last_error(&self) -> Option<String> {
        self.state.error.lock().unwrap().clone()
    }
}

/// The send half of an in-order event channel (clonable, usable from tasks).
pub struct EventSender<T> {
    tx: tokio::sync::mpsc::UnboundedSender<T>,
}

impl<T> Clone for EventSender<T> {
    fn clone(&self) -> Self {
        Self { tx: self.tx.clone() }
    }
}

impl<T> EventSender<T> {
    /// Send an event. Fails only if every drain has been dropped.
    pub fn send(&self, item: T) -> Result<(), T> {
        self.tx.send(item).map_err(|e| e.0)
    }
}

/// The receive half of an in-order event channel, drained each frame.
pub struct EventDrain<T> {
    rx: tokio::sync::mpsc::UnboundedReceiver<T>,
}

impl<T> EventDrain<T> {
    /// Drain all currently-available events, in send order.
    pub fn drain(&mut self) -> Vec<T> {
        todo!("Phase 5 green: try_recv loop into a Vec, preserving order")
    }
}
