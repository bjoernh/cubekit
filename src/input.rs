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
        self.prev.clone_from(&self.cur);
        self.events.clear();
    }

    /// Apply one semantic input event to the current frame's state.
    pub fn handle(&mut self, event: RawEvent) {
        match event {
            RawEvent::Button(button, pressed) => {
                self.cur.insert(button, pressed);
            }
            RawEvent::Axis(axis, value) => {
                self.axes.insert(axis, value);
            }
            RawEvent::Connected(connected) => {
                self.connected = connected;
            }
        }
        self.events.push(event);
    }

    /// Resync to an absolute `input.snapshot`: held buttons become exactly
    /// `held`, axes become `axes`; previously-held buttons not in `held` read as
    /// `just_released` this frame.
    pub fn apply_snapshot(&mut self, held: &[Button], axes: &[(Axis, f32)]) {
        // Every previously-known button starts `false`, then the held set is
        // applied on top, so buttons held before but absent from `held` end up
        // `false` (and thus `just_released` against `prev`).
        for value in self.cur.values_mut() {
            *value = false;
        }
        for &button in held {
            self.cur.insert(button, true);
        }
        for &(axis, value) in axes {
            self.axes.insert(axis, value);
        }
    }

    /// Synthesize releases for everything currently held (focus change).
    pub fn release_all(&mut self) {
        for value in self.cur.values_mut() {
            *value = false;
        }
    }

    /// Whether `button` is currently held.
    #[must_use]
    pub fn pressed(&self, button: Button) -> bool {
        self.cur.get(&button).copied().unwrap_or(false)
    }

    /// Whether `button` went down this frame.
    #[must_use]
    pub fn just_pressed(&self, button: Button) -> bool {
        self.pressed(button) && !self.prev.get(&button).copied().unwrap_or(false)
    }

    /// Whether `button` went up this frame.
    #[must_use]
    pub fn just_released(&self, button: Button) -> bool {
        !self.pressed(button) && self.prev.get(&button).copied().unwrap_or(false)
    }

    /// The deadzoned value of `axis` in `-1.0..=1.0` (0 within the deadzone).
    #[must_use]
    pub fn axis(&self, axis: Axis) -> f32 {
        let raw = self.axes.get(&axis).copied().unwrap_or(0.0);
        if raw.abs() < self.deadzone {
            0.0
        } else {
            raw
        }
    }

    /// The folded dpad direction (digital buttons + analog), or `None` if neutral.
    #[must_use]
    pub fn dpad(&self) -> Option<Dir> {
        let mut x = self.axis(Axis::X);
        let mut y = self.axis(Axis::Y);

        if self.pressed(Button::Right) {
            x += 1.0;
        }
        if self.pressed(Button::Left) {
            x -= 1.0;
        }
        if self.pressed(Button::Down) {
            y += 1.0;
        }
        if self.pressed(Button::Up) {
            y -= 1.0;
        }

        if x.abs() >= y.abs() {
            if x > 0.0 {
                Some(Dir::Right)
            } else if x < 0.0 {
                Some(Dir::Left)
            } else {
                None
            }
        } else if y > 0.0 {
            Some(Dir::Down)
        } else {
            Some(Dir::Up)
        }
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
pub fn map_wire(kind: &str, code: &str, value: i32) -> Option<RawEvent> {
    if kind != "key" && kind != "btn" {
        return None;
    }

    let button = match code {
        "btn_a" => Button::A,
        "btn_b" => Button::B,
        "btn_x" => Button::X,
        "btn_y" => Button::Y,
        "btn_tl" => Button::L,
        "btn_tr" => Button::R,
        "btn_start" => Button::Start,
        "btn_select" => Button::Select,
        "up" => Button::Up,
        "down" => Button::Down,
        "left" => Button::Left,
        "right" => Button::Right,
        // Reserved lifecycle keys (back/home/power) and anything unmapped
        // never surface to apps.
        _ => return None,
    };

    Some(RawEvent::Button(button, value != 0))
}

/// Map a fallback keyboard key name + pressed flag to a semantic event. Returns
/// `None` for keys reserved by the fallback backend (lifecycle keys) and unmapped
/// keys.
#[must_use]
pub fn map_key(key: &str, pressed: bool) -> Option<RawEvent> {
    let button = match key {
        "up" | "w" => Button::Up,
        "down" | "s" => Button::Down,
        "left" | "a" => Button::Left,
        "right" | "d" => Button::Right,
        "z" => Button::A,
        "x" => Button::B,
        "enter" => Button::Start,
        "shift" => Button::Select,
        // Lifecycle keys reserved by the fallback backend (f1/f2/f3) and
        // anything unmapped never surface to apps.
        _ => return None,
    };

    Some(RawEvent::Button(button, pressed))
}
