//! `snake` — the classic game played across the **whole cube surface**
//! (cubekit-spec §13). The showcase is topology: the snake walks with
//! [`cubekit::topo::step`], which carries it across face edges and rotates its
//! heading automatically, so it glides seamlessly around all six faces. Input is
//! edge-triggered from the [`Joystick`] d-pad; the body and food are drawn as
//! pixels on the strip.
//!
//! Run with `cargo run --example snake` (the fallback backend opens a window;
//! arrow keys / WASD steer).

use embedded_graphics::pixelcolor::Rgb565;
use embedded_graphics::prelude::RgbColor;
use std::collections::VecDeque;

use cubekit::app::{App, AppInfo, Ctx, Frame};
use cubekit::input::Joystick;
use cubekit::topo::{Dir, Face, FacePos, step, to_strip};
use cubekit::topo::{STRIP_HEIGHT, STRIP_WIDTH};

/// How many cells the snake grows per food pellet.
const GROW_PER_FOOD: u32 = 3;

/// Pure game state: the snake's body, heading, pending growth, and the food
/// cell. Kept free of any rendering or SDK types so it is unit-testable.
struct SnakeState {
    body: VecDeque<FacePos>,
    dir: Dir,
    grow: u32,
    food: FacePos,
    rng: u32,
}

impl SnakeState {
    /// A new game: a single-cell snake at the centre of the front face heading
    /// right, with the first pellet placed deterministically.
    fn new() -> Self {
        let head = FacePos::new(Face::Front, 32, 32).expect("centre is in range");
        let mut s = Self {
            body: VecDeque::from([head]),
            dir: Dir::Right,
            grow: 0,
            food: head,
            rng: 0xC0FF_EE11,
        };
        s.place_food();
        s
    }

    /// Request a heading change. A reversal onto the neck is ignored (you cannot
    /// turn back on yourself); the same heading is a no-op.
    fn turn(&mut self, dir: Dir) {
        if dir != self.dir && dir != self.dir.opposite() {
            self.dir = dir;
        }
    }

    /// Advance one cell. Returns `false` if the snake ran into itself (game
    /// over). Crossing a face edge rotates the heading via [`step`].
    fn advance(&mut self) -> bool {
        let head = *self.body.front().expect("snake is never empty");
        let (next, new_dir) = step(head, self.dir);
        self.dir = new_dir;

        // Self-collision (the tail cell about to vacate is not yet a wall unless
        // we are growing this step).
        let tail_vacates = self.grow == 0;
        let hit = self
            .body
            .iter()
            .enumerate()
            .any(|(i, &c)| c == next && !(tail_vacates && i == self.body.len() - 1));
        if hit {
            return false;
        }

        self.body.push_front(next);
        if next == self.food {
            self.grow += GROW_PER_FOOD;
            self.place_food();
        }
        if self.grow > 0 {
            self.grow -= 1;
        } else {
            self.body.pop_back();
        }
        true
    }

    /// Next pseudo-random `u32` (a 32-bit LCG — deterministic, dependency-free).
    fn next_rand(&mut self) -> u32 {
        self.rng = self.rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        self.rng
    }

    /// Place a food pellet on a cell not currently occupied by the snake.
    fn place_food(&mut self) {
        for _ in 0..64 {
            let r = self.next_rand();
            let face = Face::ALL[(r >> 28) as usize % 6];
            let x = ((r >> 8) & 0x3F) as u8;
            let y = ((r >> 16) & 0x3F) as u8;
            if let Some(pos) = FacePos::new(face, x, y)
                && !self.body.contains(&pos)
            {
                self.food = pos;
                return;
            }
        }
    }
}

/// The snake app: the pure state plus a frame-rate-independent step accumulator.
struct Snake {
    state: SnakeState,
    /// Seconds since the last cell advance.
    since_step: f32,
}

impl App for Snake {
    type Params = SnakeParams;

    fn init(_ctx: &mut Ctx<SnakeParams>) -> anyhow::Result<Self> {
        Ok(Self { state: SnakeState::new(), since_step: 0.0 })
    }

    fn frame(&mut self, f: &mut Frame<SnakeParams>) {
        let speed = f.params().speed.max(1.0);
        steer(&mut self.state, f.input());

        // Advance on a fixed cadence derived from `speed` (cells per second).
        self.since_step += f.dt().as_secs_f32();
        let period = 1.0 / speed;
        while self.since_step >= period {
            self.since_step -= period;
            if !self.state.advance() {
                self.state = SnakeState::new(); // game over → restart
                break;
            }
        }

        draw(&self.state, f);
    }
}

/// Map the d-pad to a heading change (the d-pad's screen directions match the
/// face-local [`Dir`] frame).
fn steer(state: &mut SnakeState, input: &Joystick) {
    use cubekit::input::Dir as InDir;
    if let Some(d) = input.dpad() {
        state.turn(match d {
            InDir::Up => Dir::Up,
            InDir::Down => Dir::Down,
            InDir::Left => Dir::Left,
            InDir::Right => Dir::Right,
        });
    }
}

/// Draw the food and the snake onto the strip.
fn draw<P: cubekit::params::Params>(state: &SnakeState, f: &mut Frame<P>) {
    f.strip().clear_color(Rgb565::BLACK);
    put(f, state.food, Rgb565::RED);
    for (i, &seg) in state.body.iter().enumerate() {
        let color = if i == 0 { Rgb565::WHITE } else { Rgb565::GREEN };
        put(f, seg, color);
    }
}

/// Set the strip pixel under a face position.
fn put<P: cubekit::params::Params>(f: &mut Frame<P>, pos: FacePos, color: Rgb565) {
    let p = to_strip(pos);
    let (Ok(x), Ok(y)) = (u32::try_from(p.x), u32::try_from(p.y)) else {
        return;
    };
    if x < STRIP_WIDTH && y < STRIP_HEIGHT {
        f.strip().pixels_mut()[(y * STRIP_WIDTH + x) as usize] = color;
    }
}

/// Tunables (cubekit-spec §9.1). Presets stand in for difficulty levels.
#[derive(Clone, Debug, cubekit::Params)]
#[params(schema_version = 1)]
struct SnakeParams {
    /// Snake speed in cells per second.
    #[param(default = 6.0, min = 1.0, max = 30.0)]
    speed: f32,
}

#[cubekit::main(app = Snake)]
const fn info() -> AppInfo {
    use cubekit::app::{Category, Input, Requires};
    AppInfo {
        name: "snake",
        display_name: "Snake",
        category: Category::Game,
        requires: Requires { inputs: &[Input::Joystick], sensors: &[], network: false },
        ..AppInfo::defaults()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use cubekit::backend::Backend;
    use cubekit::input::RawEvent;
    use cubekit::render::Strip;
    use cubekit::run::Event;

    #[test]
    fn advancing_moves_the_head_and_keeps_length() {
        let mut s = SnakeState::new();
        let before = *s.body.front().unwrap();
        let len = s.body.len();
        assert!(s.advance(), "a fresh snake survives its first step");
        assert_ne!(*s.body.front().unwrap(), before, "the head moved");
        assert_eq!(s.body.len(), len, "length is unchanged without food");
    }

    #[test]
    fn cannot_reverse_onto_the_neck() {
        let mut s = SnakeState::new(); // heading Right
        s.turn(Dir::Left);
        assert_eq!(s.dir, Dir::Right, "a 180° reversal is ignored");
        s.turn(Dir::Up);
        assert_eq!(s.dir, Dir::Up, "a perpendicular turn is accepted");
    }

    #[test]
    fn eating_food_grows_the_snake() {
        let mut s = SnakeState::new();
        // Drop food directly ahead of the head so the next step eats it.
        let (ahead, _) = step(*s.body.front().unwrap(), s.dir);
        s.food = ahead;
        let len = s.body.len();
        assert!(s.advance());
        // Growth is deferred across the following steps; after GROW_PER_FOOD
        // more steps (onto fresh cells) the body is longer.
        for _ in 0..GROW_PER_FOOD {
            s.advance();
        }
        assert!(s.body.len() > len, "eating food lengthens the snake");
    }

    #[test]
    fn walks_off_a_face_edge_without_dying() {
        // From the right edge of the front face heading right, `step` must carry
        // the snake onto an adjacent face rather than off the world.
        let mut s = SnakeState::new();
        s.body = VecDeque::from([FacePos::new(Face::Front, 63, 10).unwrap()]);
        s.grow = 0;
        let start_face = s.body.front().unwrap().face();
        assert!(s.advance(), "crossing an edge is not a collision");
        assert_ne!(s.body.front().unwrap().face(), start_face, "moved to an adjacent face");
    }

    /// A headless backend that runs `frames` iterations then asks to stop.
    struct Scripted {
        frames_left: u32,
        primed: bool,
        pending_accept: bool,
    }
    impl Backend for Scripted {
        fn poll_events(&mut self) -> Vec<Event> {
            if self.pending_accept {
                self.pending_accept = false;
                return vec![Event::PresentAccepted];
            }
            if self.frames_left == 0 {
                return vec![Event::Sigterm];
            }
            Vec::new()
        }
        fn poll_input(&mut self) -> Vec<RawEvent> {
            Vec::new()
        }
        fn present(&mut self, _strip: &Strip) {
            self.frames_left = self.frames_left.saturating_sub(1);
            if !self.primed {
                self.primed = true;
                self.pending_accept = true;
            }
        }
        fn wait_next(&mut self, _fps: f32, _running: bool) {}
    }

    #[test]
    fn runs_through_the_loop_without_panicking() {
        let info = AppInfo { name: "snake", ..AppInfo::defaults() };
        let backend = Scripted { frames_left: 30, primed: false, pending_accept: false };
        cubekit::app::run_with_backend::<Snake, _>(info, backend).unwrap();
    }
}
