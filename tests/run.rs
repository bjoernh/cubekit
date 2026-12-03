//! Phase 6 red tests for `cubekit::run` — the run-state machine (§3.2–3.4) and
//! pacing helpers (§5.2). Scripted [`Event`] sequences stand in for a backend.

use std::time::Duration;

use cubekit::run::{Action, Event, RunState, clamp_dt, should_produce_frame};
use cubekit::runtime::PauseCauses;
use proptest::prelude::*;

fn pause(focus_lost: bool, blanked: bool) -> Action {
    Action::Pause(PauseCauses {
        focus_lost,
        blanked,
    })
}

/// Apply a sequence from a fresh state, returning every action in order.
fn run(events: &[Event]) -> Vec<Action> {
    let mut s = RunState::new();
    let mut actions = Vec::new();
    for &e in events {
        actions.extend(s.apply(e));
    }
    actions
}

// ── priming (F1) ─────────────────────────────────────────────────────────────

#[test]
fn starts_running_in_priming_with_no_hooks() {
    let mut s = RunState::new();
    assert!(s.running());
    assert!(s.presentable());
    // First accepted present flips starting→focused with NO hook.
    assert_eq!(s.apply(Event::PresentAccepted), vec![]);
    assert!(s.running());
}

// ── focus loss / gain ────────────────────────────────────────────────────────

#[test]
fn focus_loss_pauses_and_focus_gain_resumes_with_snapshot() {
    let mut s = RunState::new();
    s.apply(Event::PresentAccepted); // focused
    assert_eq!(s.apply(Event::FocusLost), vec![pause(true, false)]);
    assert!(!s.running());
    assert_eq!(
        s.apply(Event::FocusGained),
        vec![Action::Resume {
            apply_input_snapshot: true
        }]
    );
    assert!(s.running());
}

// ── both causes → one pause (F2) ─────────────────────────────────────────────

#[test]
fn both_causes_held_fire_only_one_pause() {
    let mut s = RunState::new();
    s.apply(Event::PresentAccepted);
    assert_eq!(s.apply(Event::FocusLost), vec![pause(true, false)]);
    // Second cause while already paused: no new hook, just updates causes.
    assert_eq!(s.apply(Event::PowerBlanked), vec![]);
    assert_eq!(
        s.pause_causes(),
        PauseCauses {
            focus_lost: true,
            blanked: true
        }
    );
    // First cause clears: still paused (blanked), no resume.
    assert_eq!(s.apply(Event::FocusGained), vec![]);
    // Last cause clears: single resume; snapshot applies (focus.gained happened).
    assert_eq!(
        s.apply(Event::PowerActive),
        vec![Action::Resume {
            apply_input_snapshot: true
        }]
    );
}

// ── power-only wake carries no snapshot (F5) ─────────────────────────────────

#[test]
fn power_only_wake_applies_no_input_snapshot() {
    let mut s = RunState::new();
    s.apply(Event::PresentAccepted);
    assert_eq!(s.apply(Event::PowerBlanked), vec![pause(false, true)]);
    assert_eq!(
        s.apply(Event::PowerActive),
        vec![Action::Resume {
            apply_input_snapshot: false
        }]
    );
}

// ── pause-before-stop ────────────────────────────────────────────────────────

#[test]
fn bare_sigterm_while_running_synthesizes_pause_then_stop() {
    let mut s = RunState::new();
    s.apply(Event::PresentAccepted);
    let actions = s.apply(Event::Sigterm);
    assert_eq!(actions.len(), 2);
    assert!(matches!(actions[0], Action::Pause(c) if c.focus_lost));
    assert_eq!(actions[1], Action::Stop);
    assert!(s.stopped());
}

#[test]
fn stopping_focus_lost_pauses_then_stops() {
    let mut s = RunState::new();
    s.apply(Event::PresentAccepted);
    let actions = s.apply(Event::Stopping);
    assert_eq!(actions.len(), 2);
    assert!(matches!(actions[0], Action::Pause(_)));
    assert_eq!(actions[1], Action::Stop);
}

#[test]
fn stop_while_already_paused_does_not_double_pause() {
    let mut s = RunState::new();
    s.apply(Event::PresentAccepted);
    assert_eq!(s.apply(Event::FocusLost), vec![pause(true, false)]);
    assert_eq!(s.apply(Event::Sigterm), vec![Action::Stop]);
}

#[test]
fn no_actions_after_stop() {
    let mut s = RunState::new();
    s.apply(Event::Sigterm);
    assert!(s.stopped());
    for e in [
        Event::FocusGained,
        Event::PowerActive,
        Event::PresentAccepted,
        Event::Sigterm,
    ] {
        assert_eq!(s.apply(e), vec![], "no actions after stop for {e:?}");
    }
}

// ── pacing helpers (§5.2) ────────────────────────────────────────────────────

#[test]
fn dt_is_clamped_to_ceiling() {
    let period = Duration::from_millis(33);
    // ceiling = max(2*33ms, 100ms) = 100ms
    assert_eq!(
        clamp_dt(Duration::from_secs(5), period),
        Duration::from_millis(100)
    );
    assert_eq!(
        clamp_dt(Duration::from_millis(120), period),
        Duration::from_millis(100)
    );
    assert_eq!(
        clamp_dt(Duration::from_millis(20), period),
        Duration::from_millis(20)
    );
    // Long period dominates the 100ms floor.
    let big = Duration::from_millis(100);
    assert_eq!(
        clamp_dt(Duration::from_secs(5), big),
        Duration::from_millis(200)
    );
}

#[test]
fn frame_is_produced_only_when_running_and_due() {
    assert!(should_produce_frame(true, true));
    assert!(!should_produce_frame(true, false));
    assert!(!should_produce_frame(false, true));
    assert!(!should_produce_frame(false, false));
}

// ── invariants over random event interleavings ───────────────────────────────

fn event_strategy() -> impl Strategy<Value = Event> {
    prop_oneof![
        Just(Event::PresentAccepted),
        Just(Event::FocusGained),
        Just(Event::FocusLost),
        Just(Event::PowerBlanked),
        Just(Event::PowerActive),
        Just(Event::Sigterm),
        Just(Event::Stopping),
    ]
}

proptest! {
    #[test]
    fn pause_resume_alternate_and_stop_is_terminal(
        events in prop::collection::vec(event_strategy(), 0..40)
    ) {
        let actions = run(&events);

        // At most one Stop, and it is the final action.
        let stops = actions.iter().filter(|a| matches!(a, Action::Stop)).count();
        prop_assert!(stops <= 1, "more than one Stop");
        if stops == 1 {
            prop_assert_eq!(actions.last(), Some(&Action::Stop), "Stop not last");
        }

        // Pause/Resume strictly alternate, beginning with Pause.
        let mut expect_pause = true;
        for a in &actions {
            match a {
                Action::Pause(_) => {
                    prop_assert!(expect_pause, "two pauses without an intervening resume");
                    expect_pause = false;
                }
                Action::Resume { .. } => {
                    prop_assert!(!expect_pause, "resume without a preceding pause");
                    expect_pause = true;
                }
                Action::Stop => {}
            }
        }
    }
}
