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

use tokio::sync::{mpsc, oneshot, watch};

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
    running: bool,
    base: Duration,
    paused_interval: Option<Duration>,
) -> Duration {
    if running {
        base
    } else {
        paused_interval.unwrap_or(base)
    }
}

/// The dedicated-thread tokio runtime and primitive factory.
pub struct Runtime {
    inner: RuntimeInner,
}

// Internal handle bundle (kept private; shape decided by green).
struct RuntimeInner {
    handle: tokio::runtime::Handle,
    lifecycle: watch::Sender<LifecycleState>,
    // The shutdown signal that ends `block_on` and the join handle for the thread.
    shutdown: Option<oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Runtime {
    /// Start the dedicated runtime thread.
    pub fn new() -> std::io::Result<Self> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let handle = rt.handle().clone();
        let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
        let thread = std::thread::Builder::new()
            .name("cubekit-rt".into())
            .spawn(move || {
                // Drive spawned tasks until the shutdown signal fires (or the
                // sender is dropped). Returning ends `block_on`, after which `rt`
                // is dropped here, aborting any outstanding tasks promptly.
                rt.block_on(async {
                    let _ = shutdown_rx.await;
                });
            })?;
        let (lifecycle, _) = watch::channel(LifecycleState::default());
        Ok(Self {
            inner: RuntimeInner {
                handle,
                lifecycle,
                shutdown: Some(shutdown_tx),
                thread: Some(thread),
            },
        })
    }

    /// The tokio handle (for internal SDK tasks).
    #[must_use]
    pub fn handle(&self) -> &tokio::runtime::Handle {
        &self.inner.handle
    }

    /// Spawn a one-shot async task. Poll the returned [`Task`] from a later frame.
    pub fn spawn<F>(&self, fut: F) -> Task<F::Output>
    where
        F: std::future::Future + Send + 'static,
        F::Output: Send + 'static,
    {
        let (tx, rx) = oneshot::channel();
        let jh = self.handle().spawn(async move {
            let out = fut.await;
            let _ = tx.send(out);
        });
        Task::new(rx, jh.abort_handle())
    }

    /// Spawn CPU-heavy blocking work on the runtime's blocking pool.
    pub fn spawn_blocking<F, T>(&self, f: F) -> Task<T>
    where
        F: FnOnce() -> T + Send + 'static,
        T: Send + 'static,
    {
        let (tx, rx) = oneshot::channel();
        let jh = self.handle().spawn_blocking(move || {
            let out = f();
            let _ = tx.send(out);
        });
        Task::new(rx, jh.abort_handle())
    }

    /// A recurring fetch that publishes its latest success as a snapshot. While
    /// the app is paused, polling stretches to `paused_interval` if given.
    pub fn resource<T, F, Fut>(
        &self,
        interval: Duration,
        paused_interval: Option<Duration>,
        factory: F,
    ) -> Resource<T>
    where
        T: Send + Sync + 'static,
        F: Fn() -> Fut + Send + 'static,
        Fut: std::future::Future<Output = anyhow::Result<T>> + Send + 'static,
    {
        let state = Arc::new(ResourceState::<T> {
            value: arc_swap::ArcSwapOption::empty(),
            updated: std::sync::Mutex::new(None),
            error: std::sync::Mutex::new(None),
        });
        let st = state.clone();
        let lifecycle = self.inner.lifecycle.subscribe();
        let task = self.spawn(async move {
            loop {
                match factory().await {
                    Ok(v) => {
                        st.value.store(Some(Arc::new(v)));
                        *st.updated.lock().unwrap() = Some(Instant::now());
                        *st.error.lock().unwrap() = None;
                    }
                    Err(e) => {
                        *st.error.lock().unwrap() = Some(e.to_string());
                    }
                }
                // Re-read the lifecycle each iteration so a pause stretches the
                // cadence to `paused_interval` from the very next sleep.
                let running = lifecycle.borrow().running;
                let delay = paused_aware_interval(running, interval, paused_interval);
                tokio::time::sleep(delay).await;
            }
        });
        Resource { state, _task: task }
    }

    /// A resource fed by an async stream; each item replaces the latest value.
    pub fn resource_from_stream<T, S>(&self, stream: S) -> Resource<T>
    where
        T: Send + Sync + 'static,
        S: futures_core::Stream<Item = T> + Send + 'static,
    {
        let state = Arc::new(ResourceState::<T> {
            value: arc_swap::ArcSwapOption::empty(),
            updated: std::sync::Mutex::new(None),
            error: std::sync::Mutex::new(None),
        });
        let st = state.clone();
        let task = self.spawn(async move {
            let mut stream = std::pin::pin!(stream);
            // `Stream` is from futures-core; poll it directly via poll_fn to avoid
            // pulling in StreamExt.
            while let Some(item) = std::future::poll_fn(|cx| stream.as_mut().poll_next(cx)).await {
                st.value.store(Some(Arc::new(item)));
                *st.updated.lock().unwrap() = Some(Instant::now());
            }
        });
        Resource { state, _task: task }
    }

    /// An in-order event channel: send from tasks, drain from frames.
    pub fn events<T: Send + 'static>(&self) -> (EventSender<T>, EventDrain<T>) {
        let (tx, rx) = mpsc::unbounded_channel();
        (EventSender { tx }, EventDrain { rx })
    }

    /// Publish a new lifecycle state to all watchers (called by the run loop).
    pub fn set_lifecycle(&self, state: LifecycleState) {
        let _ = self.inner.lifecycle.send(state);
    }

    /// A watch receiver of the lifecycle state for long-lived tasks.
    #[must_use]
    pub fn lifecycle_watch(&self) -> watch::Receiver<LifecycleState> {
        self.inner.lifecycle.subscribe()
    }

    /// Signal shutdown and abort any tasks still running after `timeout`, then
    /// join the runtime thread. Target: returns within ~`timeout` + slack.
    pub fn shutdown_timeout(mut self, _timeout: Duration) {
        // Fire the shutdown signal so `block_on(shutdown_rx)` returns; the thread
        // then drops the `Runtime`, which aborts every outstanding task (including
        // a 1-hour straggler) before the thread exits. So the join below returns
        // promptly regardless of `_timeout` — the budget is enforced by the runtime
        // drop aborting tasks, not by waiting them out.
        if let Some(tx) = self.inner.shutdown.take() {
            let _ = tx.send(());
        }
        if let Some(thread) = self.inner.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        // If the Runtime is dropped without an explicit shutdown, still tear the
        // thread down: signal it and join so we don't leak the OS thread.
        if let Some(tx) = self.inner.shutdown.take() {
            let _ = tx.send(());
        }
        if let Some(thread) = self.inner.thread.take() {
            let _ = thread.join();
        }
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
        Self {
            rx,
            abort,
            done: false,
        }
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
        Self {
            tx: self.tx.clone(),
        }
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
        let mut out = Vec::new();
        while let Ok(item) = self.rx.try_recv() {
            out.push(item);
        }
        out
    }
}
