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

use std::collections::{BTreeMap, BTreeSet};

/// A named controller button (mapped from `BTN_*`/key codes per backend).
///
/// This is cubekit's *canonical superset* of gamepad buttons (cubekit-spec §8.1).
/// Not every variant has a wire source today — `TriggerLeft`/`TriggerRight`/`Guide`
/// have no name in core's vocabulary yet (Phase 2 grows it), but they exist so apps
/// can program against the full set.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Hash)]
pub enum Button {
    A,
    B,
    X,
    Y,
    ShoulderLeft,
    ShoulderRight,
    TriggerLeft,
    TriggerRight,
    StickLeft,
    StickRight,
    DPadUp,
    DPadDown,
    DPadLeft,
    DPadRight,
    Start,
    Select,
    Guide,
}

/// A named analog axis.
///
/// The canonical superset of analog axes (cubekit-spec §8.1). `RightX`/`RightY` and
/// the analog triggers have no wire source until Phase 2, but exist for apps.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Hash)]
pub enum Axis {
    LeftX,
    LeftY,
    RightX,
    RightY,
    TriggerLeftAnalog,
    TriggerRightAnalog,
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
    /// Buttons that saw an up→down transition this frame. Edge queries consult
    /// these (not only the `prev`/`cur` state diff) so a press+release that
    /// both land inside one frame window — a fast tap between two polls —
    /// still reads as `just_pressed` (and `just_released`).
    pressed_edges: BTreeSet<Button>,
    /// Buttons that saw a down→up transition this frame (see `pressed_edges`).
    released_edges: BTreeSet<Button>,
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
            pressed_edges: BTreeSet::new(),
            released_edges: BTreeSet::new(),
            axes: BTreeMap::new(),
            connected: false,
            events: Vec::new(),
        }
    }

    /// Start a new frame: snapshot the current button state as `prev` (so edges
    /// are computed against it) and clear this frame's event buffer and edge
    /// sets.
    pub fn begin_frame(&mut self) {
        self.prev.clone_from(&self.cur);
        self.pressed_edges.clear();
        self.released_edges.clear();
        self.events.clear();
    }

    /// Apply one semantic input event to the current frame's state.
    pub fn handle(&mut self, event: RawEvent) {
        match event {
            RawEvent::Button(button, pressed) => {
                let was = self.cur.get(&button).copied().unwrap_or(false);
                if pressed && !was {
                    self.pressed_edges.insert(button);
                } else if !pressed && was {
                    self.released_edges.insert(button);
                }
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
    ///
    /// A snapshot re-states standing state from before a seam (focus gain,
    /// `input.dropped` recovery), so a button it lists does **not** read as
    /// `just_pressed` — it was pressed some time ago, unobserved. Fabricating a
    /// press edge here would fire spurious one-shot actions (e.g. an app
    /// placing a bomb on its first frame because the launcher's A was still
    /// held at launch).
    pub fn apply_snapshot(&mut self, held: &[Button], axes: &[(Axis, f32)]) {
        // Every previously-known button starts `false`, then the held set is
        // applied on top, so buttons held before but absent from `held` end up
        // `false` (and thus `just_released` against `prev`).
        for value in self.cur.values_mut() {
            *value = false;
        }
        for &button in held {
            self.cur.insert(button, true);
            // Standing state, not an edge: mirror into `prev` so the button
            // does not read `just_pressed` this frame.
            self.prev.insert(button, true);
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

    /// Whether `button` went down this frame — true when an up→down event
    /// arrived since `begin_frame` (even if the matching release landed in the
    /// same frame: a sub-frame tap), or when the `prev`/`cur` state diff says
    /// so (synthetic transitions such as [`apply_snapshot`](Self::apply_snapshot)
    /// don't emit events).
    #[must_use]
    pub fn just_pressed(&self, button: Button) -> bool {
        self.pressed_edges.contains(&button)
            || (self.pressed(button) && !self.prev.get(&button).copied().unwrap_or(false))
    }

    /// Whether `button` went up this frame (event edge or state diff — see
    /// [`just_pressed`](Self::just_pressed)).
    #[must_use]
    pub fn just_released(&self, button: Button) -> bool {
        self.released_edges.contains(&button)
            || (!self.pressed(button) && self.prev.get(&button).copied().unwrap_or(false))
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
        let mut x = self.axis(Axis::LeftX);
        let mut y = self.axis(Axis::LeftY);

        if self.pressed(Button::DPadRight) {
            x += 1.0;
        }
        if self.pressed(Button::DPadLeft) {
            x -= 1.0;
        }
        if self.pressed(Button::DPadDown) {
            y += 1.0;
        }
        if self.pressed(Button::DPadUp) {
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

/// An absolute input resync (`input.snapshot` off the wire): the buttons held
/// and the axis values at the moment the daemon emitted it.
///
/// Applied through [`Players::apply_snapshot`] /
/// [`Joystick::apply_snapshot`] — an *absolute* restatement, not a stream of
/// events: buttons absent from `held` are released (clearing any stuck state
/// from a dropped release), and buttons present don't fabricate press edges.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct InputSnapshot {
    /// Buttons currently held.
    pub held: Vec<Button>,
    /// Current axis values, normalized to `-1.0..=1.0`.
    pub axes: Vec<(Axis, f32)>,
}

/// One item of the ordered per-player input stream a backend delivers to the
/// main loop: an incremental event, or an absolute resync. Kept as a single
/// ordered stream because relative order is load-bearing — a snapshot must be
/// applied *between* the events that preceded and followed it on the wire, or
/// a pre-snapshot press re-applied afterwards would re-create exactly the
/// stuck state the snapshot cleared.
#[derive(Clone, Debug, PartialEq)]
pub enum InputMsg {
    /// An incremental input event for player `.0`.
    Event(u8, RawEvent),
    /// An absolute `input.snapshot` resync for player `.0`.
    Snapshot(u8, InputSnapshot),
}

/// The number of player slots the runtime tracks (cube-gamepad spec:
/// `max_players`, default 8). Sizes the per-player [`Players`] array.
pub const MAX_PLAYERS: usize = 8;

/// Per-player joystick state, indexed by player slot (cube-gamepad spec
/// §"Multiplayer", §"SDK changes").
///
/// The runtime holds one of these (a fixed array of [`MAX_PLAYERS`]
/// [`Joystick`]s). The control-plane backend tags each [`RawEvent`] with the
/// originating `player`, and [`route`](Players::route) folds it into that
/// player's joystick, so couch co-op pads stay isolated. Apps reach a pad via
/// [`joystick`](Players::joystick) (default player `0`).
pub struct Players {
    players: Vec<Joystick>,
}

impl Players {
    /// A fresh set of [`MAX_PLAYERS`] joysticks, each with the given axis
    /// deadzone.
    #[must_use]
    pub fn new(deadzone: f32) -> Self {
        Self {
            players: (0..MAX_PLAYERS).map(|_| Joystick::new(deadzone)).collect(),
        }
    }

    /// Start a new frame on every player's joystick (snapshot edges, clear the
    /// per-frame event buffer).
    pub fn begin_frame(&mut self) {
        for j in &mut self.players {
            j.begin_frame();
        }
    }

    /// Fold one semantic event into player `player`'s joystick. An out-of-range
    /// player (≥ [`MAX_PLAYERS`]) is dropped — the daemon never assigns a slot
    /// the runtime cannot hold.
    pub fn route(&mut self, player: u8, event: RawEvent) {
        if let Some(j) = self.players.get_mut(player as usize) {
            j.handle(event);
        }
    }

    /// Resync player `player`'s joystick to an absolute [`InputSnapshot`]
    /// (see [`Joystick::apply_snapshot`]). An out-of-range player is dropped,
    /// mirroring [`route`](Players::route).
    pub fn apply_snapshot(&mut self, player: u8, snapshot: &InputSnapshot) {
        if let Some(j) = self.players.get_mut(player as usize) {
            j.apply_snapshot(&snapshot.held, &snapshot.axes);
        }
    }

    /// Player `player`'s joystick. An out-of-range player defaults to player `0`
    /// (cube-gamepad §"SDK changes": `ctx.joystick(player)`, default `0`).
    #[must_use]
    pub fn joystick(&self, player: u8) -> &Joystick {
        self.players
            .get(player as usize)
            .unwrap_or(&self.players[0])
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
        "btn_tl" => Button::ShoulderLeft,
        "btn_tr" => Button::ShoulderRight,
        "btn_thumbl" => Button::StickLeft,
        "btn_thumbr" => Button::StickRight,
        "btn_start" => Button::Start,
        "btn_select" => Button::Select,
        "up" => Button::DPadUp,
        "down" => Button::DPadDown,
        "left" => Button::DPadLeft,
        "right" => Button::DPadRight,
        // Reserved lifecycle keys (back/home/power) and anything unmapped never
        // surface to apps. Canonical variants with no wire source yet
        // (Guide, TriggerLeft/Right, the right stick + analog triggers) stay
        // unmapped-from-wire until Phase 2 grows core's vocabulary.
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
        "up" | "w" => Button::DPadUp,
        "down" | "s" => Button::DPadDown,
        "left" | "a" => Button::DPadLeft,
        "right" | "d" => Button::DPadRight,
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
