//! Phase 2.3 — audio capture + analysis (cubekit-spec §8.3).
//!
//! RED contract for the audio analysis chain. The DSP core ([`Analyzer`]) is
//! pure and driven here with synthetic signals (no device); the capture wrapper
//! ([`AudioCapture`]) must be headless-safe; and the app-facing surface is
//! `ctx.audio_capture(..)` + `frame.audio()`.

#![cfg(feature = "audio")]
// Synthetic-signal fixtures cast sample indices/rates to f32 throughout.
#![allow(clippy::cast_precision_loss)]

use std::collections::VecDeque;
use std::f32::consts::TAU;
use std::sync::{LazyLock, Mutex};

use cubekit::app::{App, AppInfo, Ctx, Frame, run_with_backend};
use cubekit::audio::{Analyzer, AudioAnalysis, AudioCapture, AudioSnapshot, Beat};
use cubekit::backend::Backend;
use cubekit::input::RawEvent;
use cubekit::render::Strip;
use cubekit::run::Event;

const SR: u32 = 44_100;

// ── signal helpers ───────────────────────────────────────────────────────────

fn sine(freq: f32, sample_rate: u32, n: usize) -> Vec<f32> {
    (0..n)
        .map(|i| (TAU * freq * i as f32 / sample_rate as f32).sin() * 0.8)
        .collect()
}

/// Push all samples through the analyzer and collect every emitted snapshot.
fn analyze(an: &mut Analyzer, samples: &[f32]) -> Vec<AudioSnapshot> {
    an.push_samples(samples)
}

fn argmax(v: &[f32]) -> usize {
    v.iter()
        .enumerate()
        .max_by(|a, b| a.1.partial_cmp(b.1).unwrap())
        .map(|(i, _)| i)
        .unwrap()
}

// ── DSP core: synthetic-signal fixtures (§8.3) ───────────────────────────────

#[test]
fn band_of_peak_energy_rises_with_frequency() {
    let cfg = AudioAnalysis {
        bands: 16,
        beat_detection: false,
        ..AudioAnalysis::default()
    };

    let mut low = Analyzer::new(&cfg, SR);
    let low_snaps = analyze(&mut low, &sine(200.0, SR, 1 << 15));
    let mut high = Analyzer::new(&cfg, SR);
    let high_snaps = analyze(&mut high, &sine(6000.0, SR, 1 << 15));

    let band_low = argmax(&low_snaps.last().expect("a snapshot for low tone").bands);
    let band_high = argmax(&high_snaps.last().expect("a snapshot for high tone").bands);

    assert!(
        band_low < band_high,
        "a higher tone must peak in a higher band (low={band_low}, high={band_high})"
    );
}

#[test]
fn bands_are_smoothed_into_the_unit_range() {
    let cfg = AudioAnalysis {
        bands: 16,
        ..AudioAnalysis::default()
    };
    let mut an = Analyzer::new(&cfg, SR);
    let snaps = analyze(&mut an, &sine(1000.0, SR, 1 << 15));
    let last = snaps.last().expect("a snapshot");
    assert_eq!(last.bands.len(), 16, "one value per configured band");
    for (i, &b) in last.bands.iter().enumerate() {
        assert!((0.0..=1.0).contains(&b), "band {i} out of range: {b}");
    }
}

#[test]
fn silence_has_no_beats_and_near_zero_rms() {
    let cfg = AudioAnalysis {
        bands: 16,
        beat_detection: true,
        ..AudioAnalysis::default()
    };
    let mut an = Analyzer::new(&cfg, SR);
    let snaps = analyze(&mut an, &vec![0.0f32; 1 << 15]);
    assert!(!snaps.is_empty(), "silence still produces window snapshots");
    for s in &snaps {
        assert!(s.rms < 1e-3, "rms should be ~0 for silence, got {}", s.rms);
        assert!(s.beat.is_none(), "no beats in silence");
    }
}

#[test]
fn periodic_bursts_produce_onsets() {
    let cfg = AudioAnalysis {
        bands: 16,
        beat_detection: true,
        fft_size: 1024,
        ..AudioAnalysis::default()
    };
    let mut an = Analyzer::new(&cfg, SR);

    // 48 windows of 1024 samples; every 6th window is a loud tone burst (8 of
    // them), the rest silence. Each burst onset should register as a beat.
    let win = 1024usize;
    let bursts = 8usize;
    let mut signal = Vec::new();
    for w in 0..48usize {
        if w % 6 == 0 {
            signal.extend(sine(1000.0, SR, win));
        } else {
            signal.extend(std::iter::repeat_n(0.0f32, win));
        }
    }
    let snaps = analyze(&mut an, &signal);
    let beats = snaps.iter().filter(|s| s.beat.is_some()).count();

    assert!(
        (bursts / 2..=bursts + 3).contains(&beats),
        "expected ~{bursts} onsets, detected {beats}"
    );
}

// ── capture wrapper: headless safety + snapshot freshness ─────────────────────

#[test]
fn capture_is_headless_safe_and_exposes_a_silent_snapshot() {
    // On a host without an input device this must NOT panic; it reports
    // unavailable and yields a silent snapshot of the right shape.
    let cap = AudioCapture::start(AudioAnalysis {
        bands: 16,
        ..AudioAnalysis::default()
    });
    let snap = cap.latest();
    assert_eq!(
        snap.bands.len(),
        16,
        "silent snapshot has one value per band"
    );
    assert!(snap.beat.is_none());
    // `available()` is host-dependent; just exercise the accessor.
    let _ = cap.available();
    // A second load returns a snapshot too (freshness accessor is stable).
    let _second: std::sync::Arc<AudioSnapshot> = cap.latest();
}

// ── app-facing surface: ctx.audio_capture + frame.audio() ────────────────────

#[derive(Default)]
struct Seen {
    bands_len: usize,
    saw_frame: bool,
}
static SEEN: LazyLock<Mutex<Seen>> = LazyLock::new(|| Mutex::new(Seen::default()));

#[derive(Clone, Debug, cubekit::Params)]
#[params(schema_version = 1)]
struct NoParams {}

struct AudioApp;

impl App for AudioApp {
    type Params = NoParams;

    fn init(ctx: &mut Ctx<NoParams>) -> anyhow::Result<Self> {
        // Opt-in capture must succeed (headless-safe) and not block.
        ctx.audio_capture(AudioAnalysis {
            bands: 8,
            beat_detection: true,
            ..AudioAnalysis::default()
        })?;
        Ok(AudioApp)
    }

    fn frame(&mut self, f: &mut Frame<NoParams>) {
        let a = f.audio();
        let mut s = SEEN.lock().unwrap();
        s.bands_len = a.bands().len();
        s.saw_frame = true;
        // Accessors must be callable and total.
        let _ = (a.rms(), a.peak(), a.beat());
    }

    fn on_stop(&mut self, _ctx: &mut Ctx<NoParams>) {}
}

struct OneFrameThenStop {
    script: VecDeque<Vec<Event>>,
    primed: bool,
    pending_accept: bool,
}

impl Backend for OneFrameThenStop {
    fn poll_events(&mut self) -> Vec<Event> {
        if self.pending_accept {
            self.pending_accept = false;
            return vec![Event::PresentAccepted];
        }
        self.script
            .pop_front()
            .unwrap_or_else(|| vec![Event::Sigterm])
    }
    fn poll_input(&mut self) -> Vec<(u8, RawEvent)> {
        Vec::new()
    }
    fn present(&mut self, _strip: &Strip) {
        if !self.primed {
            self.primed = true;
            self.pending_accept = true;
        }
    }
    fn wait_next(&mut self, _fps: f32, _running: bool) {}
}

#[test]
fn ctx_audio_capture_and_frame_audio_wire_through_the_loop() {
    *SEEN.lock().unwrap() = Seen::default();
    let backend = OneFrameThenStop {
        script: VecDeque::from(vec![vec![], vec![]]),
        primed: false,
        pending_accept: false,
    };
    let info = AppInfo {
        name: "audio-test",
        ..AppInfo::defaults()
    };
    run_with_backend::<AudioApp, _>(info, backend).unwrap();

    let s = SEEN.lock().unwrap();
    assert!(s.saw_frame, "the app produced at least one frame");
    assert_eq!(
        s.bands_len, 8,
        "frame.audio().bands() reflects the configured band count"
    );
}

// Keep `Beat`'s fields referenced so the type's surface is pinned by this test.
#[allow(dead_code)]
fn _beat_shape(b: Beat) -> (Option<f32>, f32) {
    (b.bpm, b.confidence)
}
