//! Toasts — in-app notifications (cubekit-spec §6.5).
//!
//! The SDK keeps a priority-ordered queue and shows **one toast at a time**,
//! composited after `frame()` returns so the app never repaints around it. Each
//! toast is displayed for its full duration starting from the moment it first
//! becomes visible; higher-priority toasts pre-empt the front of the queue, and
//! a lower-priority toast waits (its timer does not run) until it is shown.

use core::time::Duration;

/// Display priority. Higher priorities are shown first.
#[derive(Clone, Copy, PartialEq, Eq, Debug, PartialOrd, Ord)]
pub enum Priority {
    Low,
    Normal,
    High,
}

/// Toast presentation style.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ToastStyle {
    /// A banner across the bottom strip of each face / the front face.
    Banner,
    /// A full-screen notification with an optional icon.
    Fullscreen,
}

/// Default time a toast is shown if `for_secs` is not called.
const DEFAULT_DURATION: Duration = Duration::from_secs(3);

/// One notification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Toast {
    /// The message text.
    pub text: String,
    /// Presentation style.
    pub style: ToastStyle,
    /// Display priority.
    pub priority: Priority,
    /// How long to show it once visible.
    pub duration: Duration,
    /// Optional icon (fullscreen style).
    pub icon: Option<char>,
}

impl Toast {
    /// A banner toast at `Normal` priority.
    #[must_use]
    pub fn banner(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            style: ToastStyle::Banner,
            priority: Priority::Normal,
            duration: DEFAULT_DURATION,
            icon: None,
        }
    }

    /// A full-screen toast with an icon, at `Normal` priority.
    #[must_use]
    pub fn fullscreen(icon: char, text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            style: ToastStyle::Fullscreen,
            priority: Priority::Normal,
            duration: DEFAULT_DURATION,
            icon: Some(icon),
        }
    }

    /// Set the display duration in seconds.
    #[must_use]
    pub fn for_secs(mut self, secs: u64) -> Self {
        self.duration = Duration::from_secs(secs);
        self
    }

    /// Set the display priority.
    #[must_use]
    pub fn priority(mut self, priority: Priority) -> Self {
        self.priority = priority;
        self
    }
}

/// A queued toast plus its visibility bookkeeping.
#[derive(Clone, Debug)]
struct Entry {
    toast: Toast,
    /// When this toast first became visible, if it has.
    started: Option<Duration>,
}

/// SDK-managed toast queue: one visible at a time, priority-ordered, expiring by
/// duration from first display. Time is supplied by the caller (`now` = elapsed
/// since app start) so the queue is deterministic and testable headless.
#[derive(Default)]
pub struct ToastQueue {
    entries: Vec<Entry>,
}

impl ToastQueue {
    /// An empty queue.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Enqueue a toast.
    pub fn push(&mut self, toast: Toast) {
        self.entries.push(Entry {
            toast,
            started: None,
        });
    }

    /// Whether no toasts remain.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Advance to time `now`: drop the visible toast if it has expired, choose the
    /// highest-priority remaining toast as visible (marking its start at `now` if
    /// not already started), and return it. Returns `None` when nothing is queued.
    pub fn update(&mut self, now: Duration) -> Option<&Toast> {
        // Drop the currently visible toast if its display duration has elapsed.
        if let Some(pos) = self.entries.iter().position(|e| {
            e.started
                .is_some_and(|started| now >= started + e.toast.duration)
        }) {
            self.entries.remove(pos);
        }

        // Pick the highest-priority remaining toast (ties broken by insertion
        // order, i.e. the first one found).
        let top_priority = self.entries.iter().map(|e| e.toast.priority).max()?;
        let best = self
            .entries
            .iter_mut()
            .find(|e| e.toast.priority == top_priority)?;
        if best.started.is_none() {
            best.started = Some(now);
        }
        Some(&best.toast)
    }
}
