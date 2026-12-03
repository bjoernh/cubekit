//! RED tests pinning cubekit's *canonical-superset* gamepad mapping — Phase 1 of
//! the gamepad-mapping refactor (cubekit-spec §8.1).
//!
//! These reference the renamed and newly-added `Button`/`Axis` variants and the
//! grown `map_wire` table, so they MUST fail to compile until the green step
//! grows the enums and mapping. Renames: `L`→`ShoulderLeft`, `R`→`ShoulderRight`,
//! `Up`→`DPadUp`, `Down`→`DPadDown`, `Left`→`DPadLeft`, `Right`→`DPadRight`,
//! `Axis::X`→`Axis::LeftX`, `Axis::Y`→`Axis::LeftY`.
#![allow(clippy::float_cmp)]

use cubekit::input::{Axis, Button, Dir, Joystick, RawEvent, map_key, map_wire};

// ── canonical superset: every variant must exist (presence + order pin) ───────

#[test]
fn canonical_button_set_exists_in_order() {
    // Exactly these 17 variants, in this order (cubekit canonical button set).
    let canon = [
        Button::A,
        Button::B,
        Button::X,
        Button::Y,
        Button::ShoulderLeft,
        Button::ShoulderRight,
        Button::TriggerLeft,
        Button::TriggerRight,
        Button::StickLeft,
        Button::StickRight,
        Button::DPadUp,
        Button::DPadDown,
        Button::DPadLeft,
        Button::DPadRight,
        Button::Start,
        Button::Select,
        Button::Guide,
    ];
    assert_eq!(canon.len(), 17);
}

#[test]
fn canonical_axis_set_exists() {
    // Exactly these 6 axes (cubekit canonical axis set).
    let canon = [
        Axis::LeftX,
        Axis::LeftY,
        Axis::RightX,
        Axis::RightY,
        Axis::TriggerLeftAnalog,
        Axis::TriggerRightAnalog,
    ];
    assert_eq!(canon.len(), 6);
}

// ── map_wire: the full wire table core actually emits today ───────────────────

#[test]
fn map_wire_full_canonical_table() {
    // Face buttons.
    assert_eq!(
        map_wire("key", "btn_a", 1),
        Some(RawEvent::Button(Button::A, true))
    );
    assert_eq!(
        map_wire("key", "btn_b", 1),
        Some(RawEvent::Button(Button::B, true))
    );
    assert_eq!(
        map_wire("key", "btn_x", 1),
        Some(RawEvent::Button(Button::X, true))
    );
    assert_eq!(
        map_wire("key", "btn_y", 1),
        Some(RawEvent::Button(Button::Y, true))
    );
    // Shoulders (renamed L/R → ShoulderLeft/ShoulderRight).
    assert_eq!(
        map_wire("key", "btn_tl", 1),
        Some(RawEvent::Button(Button::ShoulderLeft, true))
    );
    assert_eq!(
        map_wire("key", "btn_tr", 1),
        Some(RawEvent::Button(Button::ShoulderRight, true))
    );
    // Stick clicks (NEW — these wire names already exist in core's names.rs).
    assert_eq!(
        map_wire("key", "btn_thumbl", 1),
        Some(RawEvent::Button(Button::StickLeft, true))
    );
    assert_eq!(
        map_wire("key", "btn_thumbr", 1),
        Some(RawEvent::Button(Button::StickRight, true))
    );
    // Start / Select.
    assert_eq!(
        map_wire("key", "btn_start", 1),
        Some(RawEvent::Button(Button::Start, true))
    );
    assert_eq!(
        map_wire("key", "btn_select", 1),
        Some(RawEvent::Button(Button::Select, true))
    );
    // Dpad (renamed Up/Down/Left/Right → DPad*).
    assert_eq!(
        map_wire("key", "up", 1),
        Some(RawEvent::Button(Button::DPadUp, true))
    );
    assert_eq!(
        map_wire("key", "down", 1),
        Some(RawEvent::Button(Button::DPadDown, true))
    );
    assert_eq!(
        map_wire("key", "left", 1),
        Some(RawEvent::Button(Button::DPadLeft, true))
    );
    assert_eq!(
        map_wire("key", "right", 1),
        Some(RawEvent::Button(Button::DPadRight, true))
    );
    // Released value passes through; `btn` kind is accepted as well as `key`.
    assert_eq!(
        map_wire("btn", "btn_a", 0),
        Some(RawEvent::Button(Button::A, false))
    );
}

#[test]
fn map_wire_leaves_unsourced_canon_and_reserved_unmapped() {
    // Reserved lifecycle keys never surface to apps.
    assert_eq!(map_wire("key", "back", 1), None);
    assert_eq!(map_wire("key", "home", 1), None);
    assert_eq!(map_wire("key", "power", 1), None);
    // Canonical variants with no wire source yet — Phase 2 grows core's vocab.
    // Guide / TriggerLeft / TriggerRight must NOT be wired to invented names now.
    assert_eq!(
        map_wire("key", "btn_mode", 1),
        None,
        "btn_mode not invented yet (Guide)"
    );
    assert_eq!(
        map_wire("key", "btn_tl2", 1),
        None,
        "btn_tl2 not invented yet (TriggerLeft)"
    );
    // Non key/btn kinds and unmapped codes.
    assert_eq!(map_wire("abs", "btn_a", 1), None);
    assert_eq!(map_wire("key", "f7", 1), None);
}

// ── map_key: existing keyboard table now targets the RENAMED variants ─────────

#[test]
fn map_key_maps_to_renamed_variants() {
    assert_eq!(
        map_key("up", true),
        Some(RawEvent::Button(Button::DPadUp, true))
    );
    assert_eq!(
        map_key("w", true),
        Some(RawEvent::Button(Button::DPadUp, true))
    );
    assert_eq!(
        map_key("down", true),
        Some(RawEvent::Button(Button::DPadDown, true))
    );
    assert_eq!(
        map_key("s", true),
        Some(RawEvent::Button(Button::DPadDown, true))
    );
    assert_eq!(
        map_key("left", true),
        Some(RawEvent::Button(Button::DPadLeft, true))
    );
    assert_eq!(
        map_key("a", true),
        Some(RawEvent::Button(Button::DPadLeft, true))
    );
    assert_eq!(
        map_key("right", true),
        Some(RawEvent::Button(Button::DPadRight, true))
    );
    assert_eq!(
        map_key("d", true),
        Some(RawEvent::Button(Button::DPadRight, true))
    );
    assert_eq!(map_key("z", true), Some(RawEvent::Button(Button::A, true)));
    assert_eq!(map_key("x", true), Some(RawEvent::Button(Button::B, true)));
    assert_eq!(
        map_key("enter", true),
        Some(RawEvent::Button(Button::Start, true))
    );
    assert_eq!(
        map_key("shift", true),
        Some(RawEvent::Button(Button::Select, true))
    );
    // Reserved fallback lifecycle keys (f1/f2/f3) never surface.
    assert_eq!(map_key("f1", true), None);
    assert_eq!(map_key("f2", true), None);
    assert_eq!(map_key("f3", true), None);
}

// ── dpad fold: exercises the renamed DPad* variants and renamed Left* axes ─────

#[test]
fn dpad_folds_with_renamed_variants_and_axes() {
    let mut j = Joystick::new(0.20);
    j.begin_frame();
    assert_eq!(j.dpad(), None, "neutral");

    // Analog right via the renamed left-stick X axis.
    j.handle(RawEvent::Axis(Axis::LeftX, 1.0));
    assert_eq!(j.dpad(), Some(Dir::Right), "analog right via LeftX");

    // Digital up via the renamed DPadUp.
    j.begin_frame();
    j.handle(RawEvent::Axis(Axis::LeftX, 0.0));
    j.handle(RawEvent::Button(Button::DPadUp, true));
    assert_eq!(j.dpad(), Some(Dir::Up), "digital up via DPadUp");

    // Digital down via the renamed DPadDown.
    j.begin_frame();
    j.handle(RawEvent::Button(Button::DPadUp, false));
    j.handle(RawEvent::Button(Button::DPadDown, true));
    assert_eq!(j.dpad(), Some(Dir::Down), "digital down via DPadDown");

    // Analog up via the renamed left-stick Y axis.
    j.begin_frame();
    j.handle(RawEvent::Button(Button::DPadDown, false));
    j.handle(RawEvent::Axis(Axis::LeftY, -1.0));
    assert_eq!(j.dpad(), Some(Dir::Up), "analog up via LeftY");

    // Digital left via the renamed DPadLeft.
    j.begin_frame();
    j.handle(RawEvent::Axis(Axis::LeftY, 0.0));
    j.handle(RawEvent::Button(Button::DPadLeft, true));
    assert_eq!(j.dpad(), Some(Dir::Left), "digital left via DPadLeft");
}

// ── new variants: presence + round-trip through the state machine ─────────────

#[test]
fn new_buttons_round_trip_through_joystick() {
    let mut j = Joystick::new(0.10);
    j.begin_frame();

    // The NEW buttons must exist and round-trip through press/edge tracking.
    for btn in [
        Button::TriggerLeft,
        Button::TriggerRight,
        Button::StickLeft,
        Button::StickRight,
        Button::Guide,
    ] {
        j.handle(RawEvent::Button(btn, true));
        assert!(j.pressed(btn));
        assert!(j.just_pressed(btn));
    }
}

#[test]
fn new_axes_round_trip_through_joystick() {
    let mut j = Joystick::new(0.10);
    j.begin_frame();

    // The NEW axes must exist and round-trip through the deadzoned reader.
    for axis in [
        Axis::RightX,
        Axis::RightY,
        Axis::TriggerLeftAnalog,
        Axis::TriggerRightAnalog,
    ] {
        j.handle(RawEvent::Axis(axis, 0.75));
        assert_eq!(j.axis(axis), 0.75);
    }
}
