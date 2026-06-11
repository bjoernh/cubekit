//! Input — the joystick/controller state machine (cubekit-spec §8.1).
//!
//! One state machine, fed per backend (control-plane `input.*`, gilrs, or
//! keyboard). It provides frame-coherent button state with edge detection
//! (`pressed`/`just_pressed`/`just_released`), deadzoned axes, a folded dpad,
//! connection state, and ordered per-frame events. `input.snapshot` resync and
//! synthesized releases on focus change keep apps from ever seeing a button stuck
//! across a focus switch. Reserved keys (Back/Home/Power) never surface.
//!
//! Phase 7 skeleton: types pinned; logic is `todo!()` and filled by the green step.

use std::collections::BTreeMap;

/// A named controller button (mapped from `BTN_*`/key codes per backend).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Hash)]
pub enum Button {
    A,
    B,
    X,
    Y,
    L,
    R,
    Start,
    Select,
    Up,
    Down,
    Left,
    Right,
}

/// A named analog axis.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Hash)]
pub enum Axis {
    X,
    Y,
}

/// A cardinal dpad direction (digital buttons + analog folded together).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Dir {
    Up,
    Down,
    Left,
    Right,
}

/// A semantic input event after mapping (backend-independent).
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum RawEvent {
    /// A button changed state (`true` = pressed).
    Button(Button, bool),
    /// An axis moved to a normalized value in `-1.0..=1.0`.
    Axis(Axis, f32),
    /// The device connected (`true`) or disconnected (`false`).
    Connected(bool),
}

/// The joystick state machine.
pub struct Joystick {
    deadzone: f32,
    cur: BTreeMap<Button, bool>,
    prev: BTreeMap<Button, bool>,
    axes: BTreeMap<Axis, f32>,
    connected: bool,
    events: Vec<RawEvent>,
}

impl Joystick {
    /// A new joystick with the given axis deadzone (e.g. `0.15`).
    #[must_use]
    pub fn new(deadzone: f32) -> Self {
        Self {
            deadzone,
            cur: BTreeMap::new(),
            prev: BTreeMap::new(),
            axes: BTreeMap::new(),
            connected: false,
            events: Vec::new(),
        }
    }

    /// Start a new frame: snapshot the current button state as `prev` (so edges
    /// are computed against it) and clear this frame's event buffer.
    pub fn begin_frame(&mut self) {
        todo!("Phase 7 green: prev = cur; events.clear()")
    }

    /// Apply one semantic input event to the current frame's state.
    pub fn handle(&mut self, _event: RawEvent) {
        todo!("Phase 7 green: update cur/axes/connected, append to events")
    }

    /// Resync to an absolute `input.snapshot`: held buttons become exactly
    /// `held`, axes become `axes`; previously-held buttons not in `held` read as
    /// `just_released` this frame.
    pub fn apply_snapshot(&mut self, _held: &[Button], _axes: &[(Axis, f32)]) {
        todo!("Phase 7 green: replace cur with the snapshot set; set axes")
    }

    /// Synthesize releases for everything currently held (focus change).
    pub fn release_all(&mut self) {
        todo!("Phase 7 green: clear cur so held buttons read as just_released")
    }

    /// Whether `button` is currently held.
    #[must_use]
    pub fn pressed(&self, _button: Button) -> bool {
        todo!("Phase 7 green: cur")
    }

    /// Whether `button` went down this frame.
    #[must_use]
    pub fn just_pressed(&self, _button: Button) -> bool {
        todo!("Phase 7 green: cur && !prev")
    }

    /// Whether `button` went up this frame.
    #[must_use]
    pub fn just_released(&self, _button: Button) -> bool {
        todo!("Phase 7 green: !cur && prev")
    }

    /// The deadzoned value of `axis` in `-1.0..=1.0` (0 within the deadzone).
    #[must_use]
    pub fn axis(&self, _axis: Axis) -> f32 {
        todo!("Phase 7 green: apply deadzone")
    }

    /// The folded dpad direction (digital buttons + analog), or `None` if neutral.
    #[must_use]
    pub fn dpad(&self) -> Option<Dir> {
        todo!("Phase 7 green: dominant cardinal from digital + analog")
    }

    /// Whether a device is connected.
    #[must_use]
    pub fn connected(&self) -> bool {
        self.connected
    }

    /// This frame's input events, in arrival order.
    #[must_use]
    pub fn events(&self) -> &[RawEvent] {
        &self.events
    }
}

/// Map a control-plane `input.event` (`kind`, `code`, `value`) to a semantic
/// event. Returns `None` for reserved keys (Back/Home/Power) and unmapped codes.
#[must_use]
pub fn map_wire(_kind: &str, _code: &str, _value: i32) -> Option<RawEvent> {
    todo!("Phase 7 green: name table; reserved back/home/power -> None")
}

/// Map a fallback keyboard key name + pressed flag to a semantic event. Returns
/// `None` for keys reserved by the fallback backend (lifecycle keys) and unmapped
/// keys.
#[must_use]
pub fn map_key(_key: &str, _pressed: bool) -> Option<RawEvent> {
    todo!("Phase 7 green: keyboard table (arrows/wasd/z/x/enter), reserved -> None")
}
