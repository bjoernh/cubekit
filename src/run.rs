//! The run-state machine (cubekit-spec §3.2–3.4) and main-loop pure helpers (§5).
//!
//! Two-axis run state: `presentable = starting ∨ focused`,
//! `running = presentable ∧ power_active`. `on_pause` fires on the first cause
//! appearing (running → paused), `on_resume` on the last cause clearing
//! (paused → running); cause changes while already paused never re-fire hooks.
//! The priming (`starting`) state lets the loop render+present before focus; the
//! first accepted present flips `starting → focused` with no hook.
//!
//! This module is the pure reducer at the heart of the loop: scripted [`Event`]s
//! (as a backend would deliver them) drive [`RunState`], which emits the
//! [`Action`]s the loop performs (fire `on_pause`/`on_resume`/`on_stop`). The I/O
//! loop that calls a real backend + app is assembled with the first concrete
//! backend (Phase 9). Pacing helpers ([`clamp_dt`], [`should_produce_frame`])
//! live here too.

use std::time::Duration;

use crate::runtime::{LifecycleState, PauseCauses};

/// An event delivered to the run-state machine (as a backend would produce it).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// The first present was accepted — priming `starting → focused` (no hook).
    PresentAccepted,
    /// `focus.gained` (SDS v6 §1.3).
    FocusGained,
    /// `focus.lost` (SDS v6 §1.3), ordinary focus loss.
    FocusLost,
    /// `power.state {blanked}`.
    PowerBlanked,
    /// `power.state {active}`.
    PowerActive,
    /// A bare `SIGTERM` (supervised stop without a preceding `focus.lost`).
    Sigterm,
    /// `focus.lost {reason: "stopping"}` — `cubed`'s cooperative pre-stop.
    Stopping,
    /// `overlay.dismissed {layer, reason}` (SDS v7 §5.13, §6.1): a client overlay
    /// this app acquired is no longer composed — the owner MUST stop presenting
    /// into `layer`. Purely informational to the run-state machine (it does not
    /// change focus/power); the app reacts via [`crate::backend::Backend::poll_events`]
    /// / [`crate::app::App::on_overlay_dismissed`].
    OverlayDismissed {
        /// The overlay layer id (as returned by `acquire_overlay`).
        layer: u32,
        /// Why the overlay was dismissed. A reason token this build of
        /// `cube-proto` does not know decodes to
        /// [`cube_proto::event::OverlayDismissReason::Unknown`] (the
        /// `#[serde(other)]` catch-all): the app MUST stop
        /// presenting into `layer` regardless of reason.
        reason: cube_proto::event::OverlayDismissReason,
    },
}

/// A lifecycle hook the loop must fire, emitted by [`RunState::apply`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Fire `on_pause` with these causes.
    Pause(PauseCauses),
    /// Fire `on_resume`. `apply_input_snapshot` is true only when the resume
    /// includes `focus.gained` (a power-only wake carries no snapshot, §3.2 F5).
    Resume {
        /// Whether an `input.snapshot` should be applied before `on_resume`.
        apply_input_snapshot: bool,
    },
    /// Fire `on_stop`. Always the last action; preceded by `Pause` if running.
    Stop,
}

/// The derived run state (cubekit-spec §3.2).
#[derive(Clone, Copy, Debug)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "these are the §3.2 run-state axes, not a configuration record"
)]
pub struct RunState {
    starting: bool,
    focused: bool,
    power_active: bool,
    running: bool,
    stopping: bool,
    stopped: bool,
    pending_snapshot: bool,
}

impl Default for RunState {
    fn default() -> Self {
        Self::new()
    }
}

impl RunState {
    /// A freshly launched session: priming (`starting`), not yet focused, display
    /// active — so `running` holds from the first loop iteration (§3.2).
    #[must_use]
    pub fn new() -> Self {
        Self {
            starting: true,
            focused: false,
            power_active: true,
            running: true,
            stopping: false,
            stopped: false,
            pending_snapshot: false,
        }
    }

    /// Whether the app is currently running (frames are produced).
    #[must_use]
    pub fn running(&self) -> bool {
        self.running
    }

    /// `presentable = starting ∨ focused`.
    #[must_use]
    pub fn presentable(&self) -> bool {
        self.starting || self.focused
    }

    /// Whether `on_stop` has fired.
    #[must_use]
    pub fn stopped(&self) -> bool {
        self.stopped
    }

    /// The current pause causes.
    #[must_use]
    pub fn pause_causes(&self) -> PauseCauses {
        PauseCauses {
            focus_lost: !self.focused && !self.starting,
            blanked: !self.power_active,
        }
    }

    /// The lifecycle state for the runtime watch (running + causes).
    #[must_use]
    pub fn lifecycle(&self) -> LifecycleState {
        LifecycleState {
            running: self.running,
            causes: self.pause_causes(),
        }
    }

    /// Apply one event, returning the hook actions the loop must perform, in
    /// order. Maintains the §3.2 invariants (single pause/resume edges, priming,
    /// pause-before-stop, power-only-wake snapshot rule).
    pub fn apply(&mut self, event: Event) -> Vec<Action> {
        // No actions after stop is final.
        if self.stopped {
            return vec![];
        }

        let was_running = self.running;

        match event {
            Event::PresentAccepted => {
                // Priming → focused, with no hook.
                if self.starting {
                    self.starting = false;
                    self.focused = true;
                }
            }
            Event::FocusGained => {
                self.focused = true;
                self.starting = false;
                self.pending_snapshot = true;
            }
            Event::FocusLost => {
                self.focused = false;
            }
            Event::PowerBlanked => {
                self.power_active = false;
            }
            Event::PowerActive => {
                self.power_active = true;
            }
            Event::Sigterm => {
                self.stopping = true;
            }
            Event::Stopping => {
                self.stopping = true;
                self.focused = false;
            }
            // An overlay dismissal carries no run-state transition: it tells the
            // app to stop drawing into that layer, nothing more (SDS v7 §5.13).
            Event::OverlayDismissed { .. } => {}
        }

        // Stop handling: pause-before-stop, then stop, terminal.
        if self.stopping {
            let mut actions = vec![];
            if was_running {
                // Synthesized as focus.lost/"stopping": focus_lost is always true.
                actions.push(Action::Pause(PauseCauses {
                    focus_lost: true,
                    blanked: !self.power_active,
                }));
            }
            actions.push(Action::Stop);
            self.running = false;
            self.stopped = true;
            return actions;
        }

        // Non-stop: recompute running and emit a single pause/resume edge.
        self.running = (self.starting || self.focused) && self.power_active;

        if was_running && !self.running {
            vec![Action::Pause(self.pause_causes())]
        } else if !was_running && self.running {
            let snap = self.pending_snapshot;
            self.pending_snapshot = false;
            vec![Action::Resume {
                apply_input_snapshot: snap,
            }]
        } else {
            vec![]
        }
    }
}

/// Clamp a raw inter-frame delta to `max(2 × frame_period, 100 ms)` so a debugger
/// pause or a long resume gap cannot explode a physics step (cubekit-spec §5.2).
#[must_use]
pub fn clamp_dt(raw: Duration, frame_period: Duration) -> Duration {
    let ceiling = (2 * frame_period).max(Duration::from_millis(100));
    raw.min(ceiling)
}

/// Whether the loop should render+present this iteration: only when running and a
/// frame is due (the loop always drains the runtime regardless, §5.1).
#[must_use]
pub fn should_produce_frame(running: bool, frame_due: bool) -> bool {
    running && frame_due
}
