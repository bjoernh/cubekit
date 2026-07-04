//! Shared building blocks for match-based apps (cubekit#10).
//!
//! Tron3D and Pongcube both grow the same three primitives around their
//! app-specific phase machines. This module hoists the **mechanism** those
//! machines lean on — a countdown clock, a fixed set of player seats, and a
//! per-seat score/lives tally — while leaving the **policy** (which phases exist,
//! how a round is scored, what a win means) in each app. Only the intersection
//! both apps actually need is lifted here; nothing app-specific leaks in.
//!
//! The three blocks:
//! - [`CountdownTimer`] — the `remaining -= dt` freeze clock behind every timed
//!   phase (Tron3D `src/app.rs`'s `Phase::Countdown { remaining }` /
//!   `RoundResult` / `MatchResult`, hand-rolled as an `f32` seconds subtraction).
//! - [`SeatRoster`] — a fixed set of `N` seats, each open or claimed. The
//!   intersection of Tron3D `src/state.rs`'s `Roster` (8 abstract slots) and
//!   Pongcube `src/seat.rs`'s `Seats` (4 physical side faces): claim / release /
//!   is-claimed / active-count / iterate the claimed seats. The app keeps the
//!   *meaning* of a seat (human vs Program, which face, lives) on the side.
//! - [`MatchTally`] — a per-seat integer accumulator, the shared shape of
//!   Tron3D's scoreboard (`Match::tally: [u32; 8]`) and Pongcube's point / elim
//!   tally (`World::scores` and the per-seat lives): award, deduct, read, find
//!   the sole leader, reset.

use std::time::Duration;

/// A one-shot countdown clock: it starts full and drains as real time is fed in,
/// saturating at zero (cubekit#10).
///
/// This is the `remaining -= dt` freeze clock every timed phase hand-rolls —
/// Tron3D's `Phase::Countdown`, `RoundResult`, and `MatchResult` each carry an
/// `f32` `remaining` they decrement by `dt` and test against zero. [`tick`] does
/// the subtraction with a **saturating** [`Duration`] (an overshoot clamps to
/// [`Duration::ZERO`], never underflows), and [`finished`] reports the zero
/// state, so the app just drives it and switches phase when it reports done.
///
/// [`tick`]: CountdownTimer::tick
/// [`finished`]: CountdownTimer::finished
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct CountdownTimer {
    initial: Duration,
    remaining: Duration,
}

impl CountdownTimer {
    /// A timer of length `duration`, starting full. A zero `duration` starts
    /// already [`finished`](Self::finished).
    #[must_use]
    pub fn new(duration: Duration) -> CountdownTimer {
        CountdownTimer {
            initial: duration,
            remaining: duration,
        }
    }

    /// The time left before the timer is done (`Duration::ZERO` once finished).
    #[must_use]
    pub fn remaining(&self) -> Duration {
        self.remaining
    }

    /// Advance the clock by `dt` and return the new [`remaining`](Self::remaining).
    ///
    /// The subtraction saturates: feeding more than is left clamps to
    /// [`Duration::ZERO`] rather than underflowing.
    pub fn tick(&mut self, dt: Duration) -> Duration {
        self.remaining = self.remaining.saturating_sub(dt);
        self.remaining
    }

    /// Whether the countdown has fully drained (nothing left).
    #[must_use]
    pub fn finished(&self) -> bool {
        self.remaining.is_zero()
    }

    /// Refill the timer to its original length (so it is no longer finished).
    pub fn reset(&mut self) {
        self.remaining = self.initial;
    }
}

/// A fixed set of `N` player seats, each either **open** or **claimed**
/// (cubekit#10).
///
/// This is the shared skeleton under Tron3D's `Roster` (8 abstract lobby slots)
/// and Pongcube's `Seats` (4 physical side faces): both track, for a fixed set of
/// seats, which are taken. Only that intersection lives here — claim, release,
/// test, count, and iterate the claimed seats. Anything an app layers on top
/// (human vs AI in Tron3D, a face + lives + elimination in Pongcube) it keeps in
/// its own parallel state, indexed by the same seat number.
///
/// Out-of-range seat indices (`>= N`) are handled without panicking: a claim
/// fails (returns `false`), a release is a no-op, and [`is_claimed`] is `false`.
///
/// [`is_claimed`]: SeatRoster::is_claimed
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SeatRoster<const N: usize> {
    claimed: [bool; N],
}

impl<const N: usize> Default for SeatRoster<N> {
    fn default() -> SeatRoster<N> {
        SeatRoster::new()
    }
}

impl<const N: usize> SeatRoster<N> {
    /// A roster with every seat open.
    #[must_use]
    pub fn new() -> SeatRoster<N> {
        SeatRoster {
            claimed: [false; N],
        }
    }

    /// Claim `seat` if it is currently open. Returns `true` when this call takes
    /// it, `false` if it was already claimed or `seat` is out of range.
    pub fn claim(&mut self, seat: usize) -> bool {
        if seat < N && !self.claimed[seat] {
            self.claimed[seat] = true;
            true
        } else {
            false
        }
    }

    /// Release `seat` back to open. A no-op if it was already open or out of range.
    pub fn release(&mut self, seat: usize) {
        if seat < N {
            self.claimed[seat] = false;
        }
    }

    /// Whether `seat` is currently claimed (`false` for an out-of-range index).
    #[must_use]
    pub fn is_claimed(&self, seat: usize) -> bool {
        seat < N && self.claimed[seat]
    }

    /// How many seats are currently claimed.
    #[must_use]
    pub fn active_count(&self) -> usize {
        self.claimed.iter().filter(|&&c| c).count()
    }

    /// The indices of the claimed seats, in ascending order.
    pub fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        (0..N).filter(move |&seat| self.claimed[seat])
    }
}

/// A per-seat integer accumulator for `N` seats — a score, or a lives count
/// (cubekit#10).
///
/// The shared shape of Tron3D's cumulative scoreboard (`Match::tally: [u32; 8]`)
/// and Pongcube's point / elimination tally (Duel's `World::scores` and Melee's
/// per-seat lives): each seat holds a `u32` counter you [`award`] to or
/// [`deduct`] from, plus a [`leader`] query for the sole highest seat. Deducts
/// **saturate at zero** (draining a life count can't go negative), matching
/// Pongcube's `lives.saturating_sub`.
///
/// Out-of-range seat indices (`>= N`) are inert: award / deduct do nothing and
/// [`score`] reads `0`.
///
/// [`award`]: MatchTally::award
/// [`deduct`]: MatchTally::deduct
/// [`leader`]: MatchTally::leader
/// [`score`]: MatchTally::score
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct MatchTally<const N: usize> {
    scores: [u32; N],
}

impl<const N: usize> Default for MatchTally<N> {
    fn default() -> MatchTally<N> {
        MatchTally::new()
    }
}

impl<const N: usize> MatchTally<N> {
    /// A tally with every seat at zero.
    #[must_use]
    pub fn new() -> MatchTally<N> {
        MatchTally { scores: [0; N] }
    }

    /// The current count for `seat` (`0` for an out-of-range index).
    #[must_use]
    pub fn score(&self, seat: usize) -> u32 {
        if seat < N { self.scores[seat] } else { 0 }
    }

    /// Add `amount` to `seat`'s count (saturating). A no-op if `seat` is out of
    /// range.
    pub fn award(&mut self, seat: usize, amount: u32) {
        if seat < N {
            self.scores[seat] = self.scores[seat].saturating_add(amount);
        }
    }

    /// Subtract `amount` from `seat`'s count, saturating at zero. A no-op if
    /// `seat` is out of range.
    pub fn deduct(&mut self, seat: usize, amount: u32) {
        if seat < N {
            self.scores[seat] = self.scores[seat].saturating_sub(amount);
        }
    }

    /// The seat holding the strictly-unique maximum, or `None` when two or more
    /// seats tie for the top (including the fresh all-zero state for `N >= 2`).
    #[must_use]
    pub fn leader(&self) -> Option<usize> {
        let max = *self.scores.iter().max()?;
        let mut leader = None;
        for (seat, &score) in self.scores.iter().enumerate() {
            if score == max {
                if leader.is_some() {
                    return None;
                }
                leader = Some(seat);
            }
        }
        leader
    }

    /// Reset every seat's count back to zero.
    pub fn reset(&mut self) {
        self.scores = [0; N];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── CountdownTimer ────────────────────────────────────────────────────────

    #[test]
    fn countdown_starts_full_and_unfinished() {
        let t = CountdownTimer::new(Duration::from_secs(3));
        assert_eq!(t.remaining(), Duration::from_secs(3));
        assert!(!t.finished());
    }

    #[test]
    fn countdown_zero_length_starts_finished() {
        let t = CountdownTimer::new(Duration::ZERO);
        assert_eq!(t.remaining(), Duration::ZERO);
        assert!(t.finished());
    }

    #[test]
    fn countdown_tick_drains_and_returns_remaining() {
        let mut t = CountdownTimer::new(Duration::from_secs(3));
        assert_eq!(t.tick(Duration::from_secs(1)), Duration::from_secs(2));
        assert_eq!(t.remaining(), Duration::from_secs(2));
        assert!(!t.finished());
    }

    #[test]
    fn countdown_tick_return_matches_remaining() {
        let mut t = CountdownTimer::new(Duration::from_millis(1500));
        let ret = t.tick(Duration::from_millis(400));
        assert_eq!(ret, t.remaining());
        assert_eq!(ret, Duration::from_millis(1100));
    }

    #[test]
    fn countdown_reaches_exact_zero_and_finishes() {
        let mut t = CountdownTimer::new(Duration::from_secs(2));
        assert_eq!(t.tick(Duration::from_secs(2)), Duration::ZERO);
        assert!(t.finished());
    }

    #[test]
    fn countdown_overshoot_saturates_not_underflows() {
        let mut t = CountdownTimer::new(Duration::from_secs(2));
        // Feed far more than remains: must clamp to zero, never underflow/panic.
        assert_eq!(t.tick(Duration::from_secs(10)), Duration::ZERO);
        assert!(t.finished());
        // Ticking a finished timer stays at zero.
        assert_eq!(t.tick(Duration::from_secs(1)), Duration::ZERO);
        assert!(t.finished());
    }

    #[test]
    fn countdown_accumulates_across_ticks() {
        let mut t = CountdownTimer::new(Duration::from_secs(3));
        assert_eq!(t.tick(Duration::from_secs(1)), Duration::from_secs(2));
        assert_eq!(t.tick(Duration::from_secs(1)), Duration::from_secs(1));
        assert!(!t.finished());
        assert_eq!(t.tick(Duration::from_secs(1)), Duration::ZERO);
        assert!(t.finished());
    }

    #[test]
    fn countdown_reset_refills() {
        let mut t = CountdownTimer::new(Duration::from_secs(3));
        t.tick(Duration::from_secs(5));
        assert!(t.finished());
        t.reset();
        assert_eq!(t.remaining(), Duration::from_secs(3));
        assert!(!t.finished());
    }

    // ── SeatRoster ────────────────────────────────────────────────────────────

    #[test]
    fn roster_starts_empty() {
        let r = SeatRoster::<4>::new();
        assert_eq!(r.active_count(), 0);
        for s in 0..4 {
            assert!(!r.is_claimed(s));
        }
        assert_eq!(r.iter().count(), 0);
    }

    #[test]
    fn roster_default_matches_new() {
        assert_eq!(SeatRoster::<8>::default(), SeatRoster::<8>::new());
    }

    #[test]
    fn roster_claim_takes_a_seat() {
        let mut r = SeatRoster::<4>::new();
        assert!(r.claim(1));
        assert!(r.is_claimed(1));
        assert_eq!(r.active_count(), 1);
    }

    #[test]
    fn roster_claim_already_claimed_returns_false() {
        let mut r = SeatRoster::<4>::new();
        assert!(r.claim(2));
        assert!(!r.claim(2), "re-claiming a taken seat must fail");
        assert_eq!(r.active_count(), 1, "no double-count");
    }

    #[test]
    fn roster_claim_out_of_range_is_false_no_panic() {
        let mut r = SeatRoster::<4>::new();
        assert!(!r.claim(4));
        assert!(!r.claim(99));
        assert_eq!(r.active_count(), 0);
    }

    #[test]
    fn roster_release_frees_a_seat() {
        let mut r = SeatRoster::<4>::new();
        r.claim(3);
        r.release(3);
        assert!(!r.is_claimed(3));
        assert_eq!(r.active_count(), 0);
        // ...and the freed seat can be claimed again.
        assert!(r.claim(3));
    }

    #[test]
    fn roster_release_open_or_out_of_range_is_noop() {
        let mut r = SeatRoster::<4>::new();
        r.release(0); // already open
        r.release(4); // out of range
        r.release(999); // out of range
        assert_eq!(r.active_count(), 0);
    }

    #[test]
    fn roster_is_claimed_out_of_range_is_false() {
        let r = SeatRoster::<4>::new();
        assert!(!r.is_claimed(4));
        assert!(!r.is_claimed(usize::MAX));
    }

    #[test]
    fn roster_iter_yields_claimed_ascending() {
        let mut r = SeatRoster::<4>::new();
        r.claim(3);
        r.claim(0);
        r.claim(2);
        let got: Vec<usize> = r.iter().collect();
        assert_eq!(got, vec![0, 2, 3]);
    }

    #[test]
    fn roster_iter_reflects_releases() {
        let mut r = SeatRoster::<4>::new();
        r.claim(0);
        r.claim(1);
        r.claim(2);
        r.release(1);
        let got: Vec<usize> = r.iter().collect();
        assert_eq!(got, vec![0, 2]);
        assert_eq!(r.active_count(), 2);
    }

    #[test]
    fn roster_zero_capacity_is_inert() {
        let mut r = SeatRoster::<0>::new();
        assert_eq!(r.active_count(), 0);
        assert!(!r.claim(0));
        assert_eq!(r.iter().count(), 0);
    }

    #[test]
    fn roster_full_house() {
        let mut r = SeatRoster::<3>::new();
        assert!(r.claim(0));
        assert!(r.claim(1));
        assert!(r.claim(2));
        assert_eq!(r.active_count(), 3);
        assert_eq!(r.iter().collect::<Vec<_>>(), vec![0, 1, 2]);
    }

    // ── MatchTally ────────────────────────────────────────────────────────────

    #[test]
    fn tally_starts_zeroed() {
        let t = MatchTally::<4>::new();
        for s in 0..4 {
            assert_eq!(t.score(s), 0);
        }
    }

    #[test]
    fn tally_default_matches_new() {
        assert_eq!(MatchTally::<8>::default(), MatchTally::<8>::new());
    }

    #[test]
    fn tally_award_adds() {
        let mut t = MatchTally::<4>::new();
        t.award(1, 5);
        assert_eq!(t.score(1), 5);
        assert_eq!(t.score(0), 0);
    }

    #[test]
    fn tally_award_accumulates() {
        let mut t = MatchTally::<4>::new();
        t.award(2, 5);
        t.award(2, 3);
        assert_eq!(t.score(2), 8);
    }

    #[test]
    fn tally_deduct_subtracts() {
        let mut t = MatchTally::<4>::new();
        t.award(2, 10);
        t.deduct(2, 4);
        assert_eq!(t.score(2), 6);
    }

    #[test]
    fn tally_deduct_saturates_at_zero() {
        let mut t = MatchTally::<4>::new();
        t.award(2, 3);
        t.deduct(2, 10); // more than held: floor at zero, no underflow
        assert_eq!(t.score(2), 0);
    }

    #[test]
    fn tally_out_of_range_is_inert() {
        let mut t = MatchTally::<4>::new();
        t.award(4, 5); // out of range: no panic, no effect
        t.deduct(9, 5);
        assert_eq!(t.score(4), 0);
        assert_eq!(t.score(usize::MAX), 0);
        for s in 0..4 {
            assert_eq!(t.score(s), 0);
        }
    }

    #[test]
    fn tally_leader_is_the_unique_max() {
        let mut t = MatchTally::<4>::new();
        t.award(0, 1);
        t.award(1, 3);
        t.award(2, 5);
        assert_eq!(t.leader(), Some(2));
    }

    #[test]
    fn tally_leader_none_on_tie() {
        let mut t = MatchTally::<4>::new();
        t.award(0, 5);
        t.award(1, 5);
        assert_eq!(t.leader(), None, "a top tie has no sole leader");
    }

    #[test]
    fn tally_leader_none_when_fresh() {
        // All-zero over 2+ seats is an N-way tie → no leader.
        let t = MatchTally::<4>::new();
        assert_eq!(t.leader(), None);
    }

    #[test]
    fn tally_leader_single_seat_is_that_seat() {
        // One seat is trivially the sole maximum, even at zero.
        let t = MatchTally::<1>::new();
        assert_eq!(t.leader(), Some(0));
    }

    #[test]
    fn tally_leader_tracks_deducts() {
        let mut t = MatchTally::<4>::new();
        t.award(0, 10);
        t.award(1, 5);
        assert_eq!(t.leader(), Some(0));
        t.deduct(0, 8); // seat 0 -> 2, now behind seat 1's 5
        assert_eq!(t.leader(), Some(1));
    }

    #[test]
    fn tally_reset_zeroes_everything() {
        let mut t = MatchTally::<4>::new();
        t.award(0, 7);
        t.award(3, 2);
        t.reset();
        for s in 0..4 {
            assert_eq!(t.score(s), 0);
        }
        assert_eq!(t.leader(), None);
    }

    #[test]
    fn tally_zero_capacity_has_no_leader() {
        let t = MatchTally::<0>::new();
        assert_eq!(t.leader(), None);
    }
}
