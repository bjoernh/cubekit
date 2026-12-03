//! Phase 7 red tests for `cubekit::input` (cubekit-spec §8.1).
#![allow(clippy::float_cmp)]

use cubekit::input::{
    Axis, Button, Dir, Joystick, MAX_PLAYERS, Players, RawEvent, map_key, map_wire,
};

// ── edge detection across frames ─────────────────────────────────────────────

#[test]
fn edge_detection_across_frames() {
    let mut j = Joystick::new(0.15);
    j.begin_frame();
    j.handle(RawEvent::Button(Button::A, true));
    assert!(j.pressed(Button::A));
    assert!(j.just_pressed(Button::A));
    assert!(!j.just_released(Button::A));

    // Next frame: still held, but no longer "just".
    j.begin_frame();
    assert!(j.pressed(Button::A));
    assert!(!j.just_pressed(Button::A));

    // Release this frame.
    j.handle(RawEvent::Button(Button::A, false));
    assert!(!j.pressed(Button::A));
    assert!(j.just_released(Button::A));

    j.begin_frame();
    assert!(!j.just_released(Button::A));
}

// ── deadzone ─────────────────────────────────────────────────────────────────

#[test]
fn axis_deadzone_boundaries() {
    let mut j = Joystick::new(0.20);
    j.begin_frame();
    j.handle(RawEvent::Axis(Axis::LeftX, 0.10));
    assert_eq!(j.axis(Axis::LeftX), 0.0, "within deadzone reads 0");
    j.handle(RawEvent::Axis(Axis::LeftX, 0.50));
    assert_eq!(j.axis(Axis::LeftX), 0.50, "beyond deadzone passes through");
    j.handle(RawEvent::Axis(Axis::LeftX, -0.50));
    assert_eq!(j.axis(Axis::LeftX), -0.50);
}

// ── snapshot resync clears held state ────────────────────────────────────────

#[test]
fn snapshot_resync_releases_buttons_not_in_snapshot() {
    let mut j = Joystick::new(0.15);
    j.begin_frame();
    j.handle(RawEvent::Button(Button::A, true));
    j.handle(RawEvent::Button(Button::B, true));

    // Resync: only B is held now.
    j.begin_frame();
    j.apply_snapshot(&[Button::B], &[]);
    assert!(!j.pressed(Button::A), "A cleared by snapshot");
    assert!(j.just_released(Button::A), "A reported as released");
    assert!(j.pressed(Button::B), "B still held");
}

#[test]
fn release_all_synthesizes_releases() {
    let mut j = Joystick::new(0.15);
    j.begin_frame();
    j.handle(RawEvent::Button(Button::Start, true));
    j.begin_frame();
    j.release_all();
    assert!(!j.pressed(Button::Start));
    assert!(j.just_released(Button::Start));
}

// ── dpad fold ────────────────────────────────────────────────────────────────

#[test]
fn dpad_folds_digital_and_analog() {
    let mut j = Joystick::new(0.20);
    j.begin_frame();
    assert_eq!(j.dpad(), None, "neutral");

    j.handle(RawEvent::Axis(Axis::LeftX, 1.0));
    assert_eq!(j.dpad(), Some(Dir::Right), "analog right");

    j.begin_frame();
    j.handle(RawEvent::Axis(Axis::LeftX, 0.0));
    j.handle(RawEvent::Button(Button::DPadUp, true));
    assert_eq!(j.dpad(), Some(Dir::Up), "digital up");
}

// ── ordered events ───────────────────────────────────────────────────────────

#[test]
fn events_are_ordered_and_cleared_each_frame() {
    let mut j = Joystick::new(0.15);
    j.begin_frame();
    j.handle(RawEvent::Button(Button::A, true));
    j.handle(RawEvent::Button(Button::B, true));
    j.handle(RawEvent::Button(Button::A, false));
    assert_eq!(
        j.events(),
        &[
            RawEvent::Button(Button::A, true),
            RawEvent::Button(Button::B, true),
            RawEvent::Button(Button::A, false),
        ]
    );
    j.begin_frame();
    assert!(j.events().is_empty(), "events cleared each frame");
}

// ── connection ───────────────────────────────────────────────────────────────

#[test]
fn connection_state_tracks_events() {
    let mut j = Joystick::new(0.15);
    assert!(!j.connected());
    j.begin_frame();
    j.handle(RawEvent::Connected(true));
    assert!(j.connected());
    j.handle(RawEvent::Connected(false));
    assert!(!j.connected());
}

// ── mapping tables: reserved keys never surface ──────────────────────────────

#[test]
fn map_wire_maps_buttons_and_drops_reserved() {
    assert_eq!(
        map_wire("key", "btn_a", 1),
        Some(RawEvent::Button(Button::A, true))
    );
    assert_eq!(
        map_wire("key", "btn_a", 0),
        Some(RawEvent::Button(Button::A, false))
    );
    assert_eq!(
        map_wire("key", "up", 1),
        Some(RawEvent::Button(Button::DPadUp, true))
    );
    // Reserved keys never surface to apps.
    assert_eq!(map_wire("key", "back", 1), None);
    assert_eq!(map_wire("key", "home", 1), None);
    assert_eq!(map_wire("key", "power", 1), None);
    // Unmapped.
    assert_eq!(map_wire("key", "f7", 1), None);
}

#[test]
fn map_key_keyboard_table_and_reserved() {
    assert_eq!(map_key("z", true), Some(RawEvent::Button(Button::A, true)));
    assert_eq!(
        map_key("enter", true),
        Some(RawEvent::Button(Button::Start, true))
    );
    // Lifecycle keys reserved by the fallback backend never surface.
    assert_eq!(map_key("f2", true), None);
    assert_eq!(map_key("f3", true), None);
}

// ── Per-player joysticks (cube-gamepad multiplayer) ──────────────────────────

/// An event tagged for player 1 lands on joystick 1, never on joystick 0.
#[test]
fn players_route_per_player() {
    let mut players = Players::new(0.15);
    players.begin_frame();

    players.route(1, RawEvent::Button(Button::A, true));

    assert!(
        players.joystick(1).pressed(Button::A),
        "player 1's button must be visible on joystick 1"
    );
    assert!(
        !players.joystick(0).pressed(Button::A),
        "player 1's button must NOT be visible on joystick 0"
    );
}

/// The accessor defaults to player 0: an out-of-range player index reads back
/// player 0's joystick rather than panicking.
#[test]
fn joystick_accessor_defaults_to_player_zero() {
    let mut players = Players::new(0.15);
    players.begin_frame();
    players.route(0, RawEvent::Button(Button::B, true));

    // MAX_PLAYERS and beyond are out of range → fall back to player 0.
    let oob = u8::try_from(MAX_PLAYERS).unwrap_or(u8::MAX);
    assert!(
        players.joystick(oob).pressed(Button::B),
        "out-of-range player must read back player 0 (default 0)"
    );
    assert!(
        players.joystick(200).pressed(Button::B),
        "a wildly out-of-range player must also default to player 0"
    );
}

// ── sub-frame taps: edges derive from events, not state diffs ────────────────

/// A press+release inside one frame window (fast tap between two polls) must
/// still register both edges — the classic "my bomb didn't drop" bug when
/// `just_pressed` only diffs begin-frame snapshots.
#[test]
fn sub_frame_tap_registers_both_edges() {
    let mut j = Joystick::new(0.15);
    j.begin_frame();
    j.handle(RawEvent::Button(Button::A, true));
    j.handle(RawEvent::Button(Button::A, false));
    assert!(!j.pressed(Button::A), "the button is up again at read time");
    assert!(
        j.just_pressed(Button::A),
        "but the press edge must not be lost"
    );
    assert!(j.just_released(Button::A), "nor the release edge");

    // The edges are strictly per-frame: gone after the next begin_frame.
    j.begin_frame();
    assert!(!j.just_pressed(Button::A));
    assert!(!j.just_released(Button::A));
}

/// A release+re-press inside one frame (held before, still held after) must
/// surface both edges too — the tap in the middle is real input.
#[test]
fn sub_frame_retrigger_registers_both_edges() {
    let mut j = Joystick::new(0.15);
    j.begin_frame();
    j.handle(RawEvent::Button(Button::A, true));
    j.begin_frame(); // now held across the frame boundary
    j.handle(RawEvent::Button(Button::A, false));
    j.handle(RawEvent::Button(Button::A, true));
    assert!(j.pressed(Button::A));
    assert!(
        j.just_released(Button::A),
        "the mid-frame release is an edge"
    );
    assert!(j.just_pressed(Button::A), "and the re-press is an edge");
}

// ── snapshot resync: absolute state, no fabricated press edges ───────────────

/// A snapshot re-states standing state from before the seam: a button it lists
/// as held must read `pressed` but NOT `just_pressed` — otherwise a launch
/// while the launcher's A is still held fires a spurious action in the app's
/// first frame.
#[test]
fn snapshot_held_buttons_do_not_fabricate_press_edges() {
    let mut j = Joystick::new(0.15);
    j.begin_frame();
    j.apply_snapshot(&[Button::A], &[(Axis::LeftX, 0.5)]);
    assert!(j.pressed(Button::A), "snapshot-held button reads held");
    assert!(
        !j.just_pressed(Button::A),
        "but produces no press edge — it was held before the seam"
    );
    assert_eq!(j.axis(Axis::LeftX), 0.5, "axes resync too");
}

/// The stuck-key recovery: a stale held direction (its release was dropped)
/// must be cleared by the next snapshot, releasing the fold for the opposite
/// direction.
#[test]
fn snapshot_clears_a_stale_direction_and_unblocks_the_fold() {
    let mut j = Joystick::new(0.15);
    j.begin_frame();
    j.handle(RawEvent::Button(Button::DPadRight, true));
    // ...the release is lost (queue overflow)...
    j.begin_frame();
    j.apply_snapshot(&[], &[]); // resync: nothing is held
    assert_eq!(j.dpad(), None, "the ghost Right is gone");
    j.handle(RawEvent::Button(Button::DPadLeft, true));
    assert_eq!(
        j.dpad(),
        Some(Dir::Left),
        "Left works again after the resync"
    );
}

/// Per-player routing of snapshots: a resync for player 1 must not disturb
/// player 0's live state.
#[test]
fn players_apply_snapshot_routes_per_player() {
    use cubekit::input::InputSnapshot;
    let mut players = Players::new(0.15);
    players.begin_frame();
    players.route(0, RawEvent::Button(Button::A, true));
    players.route(1, RawEvent::Button(Button::B, true));

    // Player 1 resyncs to "nothing held"; player 0 is untouched.
    players.apply_snapshot(
        1,
        &InputSnapshot {
            held: vec![],
            axes: vec![],
        },
    );
    assert!(
        players.joystick(0).pressed(Button::A),
        "player 0 keeps its state"
    );
    assert!(
        !players.joystick(1).pressed(Button::B),
        "player 1 is resynced"
    );
}
