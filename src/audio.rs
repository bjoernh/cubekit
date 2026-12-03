//! Audio — capture + analysis (cubekit-spec §8.3).
//!
//! Capture is opt-in (`ctx.audio_capture(..)`), because raw samples are not what
//! animation authors want. The analysis chain turns a mono sample stream into a
//! compact per-frame [`AudioSnapshot`]: overall `rms`/`peak`, a set of log-spaced,
//! smoothed FFT [`bands`](AudioSnapshot::bands), and an optional onset
//! [`Beat`](AudioSnapshot::beat).
//!
//! The DSP core ([`Analyzer`]) is pure — no device, no threads — so it is driven
//! directly with synthetic signals in tests. The device wrapper ([`AudioCapture`])
//! is a thin, **headless-safe** cpal shell: with no input device it never panics
//! and degrades to a silent snapshot of the right shape; with a device it owns the
//! cpal `Stream` on a dedicated thread, runs the [`Analyzer`], and publishes the
//! latest snapshot via `arc-swap`. The frame reads it through [`AudioView`].

// DSP is intrinsically f32-domain: bin indices, window/sample counts, and sample
// rates are cast to f32 throughout. These casts are deliberate and lossless at
// the magnitudes involved; scope the lint to this module rather than the crate.
#![allow(clippy::cast_precision_loss)]

use std::collections::VecDeque;
use std::f32::consts::PI;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

use arc_swap::ArcSwap;
use cpal::traits::HostTrait;
use rustfft::{FftPlanner, num_complex::Complex};

/// The analysis configuration passed to `ctx.audio_capture(..)` (§8.3).
///
/// The four documented fields are stable; defaults match the spec example
/// (16 log-spaced bands, beat detection off, a 1024-point FFT, moderate
/// smoothing). `..AudioAnalysis::default()` is the intended construction idiom.
#[derive(Clone, Debug)]
pub struct AudioAnalysis {
    /// Number of log-spaced frequency bands exposed by `bands()`.
    pub bands: usize,
    /// Enable spectral-flux onset detection (`beat()`).
    pub beat_detection: bool,
    /// FFT window size in samples (the analysis hop is non-overlapping).
    pub fft_size: usize,
    /// Per-band exponential-moving-average factor in `0.0..=1.0`; higher is smoother.
    pub smoothing: f32,
}

impl Default for AudioAnalysis {
    fn default() -> Self {
        Self {
            bands: 16,
            beat_detection: false,
            fft_size: 1024,
            smoothing: 0.6,
        }
    }
}

/// A detected beat/onset (§8.3, §14.2 — kept minimal until hardware validation).
#[derive(Clone, Copy, Debug)]
pub struct Beat {
    /// Estimated tempo from the inter-onset interval, when one is available.
    pub bpm: Option<f32>,
    /// How far the onset's spectral flux exceeded the adaptive threshold, `0.0..=1.0`.
    pub confidence: f32,
}

/// One window's worth of analysis output (§8.3).
#[derive(Clone, Debug, Default)]
pub struct AudioSnapshot {
    /// Root-mean-square level of the window, `0.0..` (≈0 for silence).
    pub rms: f32,
    /// Peak absolute sample magnitude of the window.
    pub peak: f32,
    /// Smoothed, unit-ranged energy per log-spaced band (`len == cfg.bands`).
    pub bands: Vec<f32>,
    /// The onset for this window, when `beat_detection` fired here.
    pub beat: Option<Beat>,
}

impl AudioSnapshot {
    /// A silent snapshot of the right shape: zeroed level and `bands` zeros.
    fn silent(bands: usize) -> Self {
        Self {
            rms: 0.0,
            peak: 0.0,
            bands: vec![0.0; bands],
            beat: None,
        }
    }
}

// ── DSP core ──────────────────────────────────────────────────────────────────

/// Recent spectral-flux history length for the adaptive onset threshold.
const FLUX_HISTORY: usize = 16;
/// Threshold = `FLUX_SENSITIVITY * mean(history) + FLUX_FLOOR`.
const FLUX_SENSITIVITY: f32 = 1.5;
/// Absolute flux floor, so true silence (flux 0) can never cross the threshold.
const FLUX_FLOOR: f32 = 1e-4;

/// The pure DSP core (§8.3): a sample sink that emits one [`AudioSnapshot`] per
/// completed window. No device, no threads — driven directly in tests.
pub struct Analyzer {
    sample_rate: u32,
    fft_size: usize,
    beat_detection: bool,
    smoothing: f32,

    fft: Arc<dyn rustfft::Fft<f32>>,
    window: Vec<f32>,
    norm: f32,
    band_bins: Vec<(usize, usize)>,

    pending: Vec<f32>,
    scratch: Vec<Complex<f32>>,
    smoothed: Vec<f32>,
    prev_mag: Vec<f32>,
    flux_history: VecDeque<f32>,
    windows_seen: u64,
    last_onset: Option<u64>,
}

impl Analyzer {
    /// Build an analyzer for `cfg` at `sample_rate`. The FFT plan and the Hann
    /// window are computed once here.
    #[must_use]
    pub fn new(cfg: &AudioAnalysis, sample_rate: u32) -> Self {
        let fft_size = cfg.fft_size.max(2);
        let bands = cfg.bands;
        let fft = FftPlanner::<f32>::new().plan_fft_forward(fft_size);

        // Hann window; the normalization folds in its coherent gain (Σw) and the
        // single-sided ×2 so a full-scale tone lands near its amplitude.
        let window: Vec<f32> = (0..fft_size)
            .map(|i| 0.5 - 0.5 * (2.0 * PI * i as f32 / fft_size as f32).cos())
            .collect();
        let win_sum: f32 = window.iter().sum();
        let norm = 2.0 / win_sum.max(f32::EPSILON);

        let half = fft_size / 2;
        Self {
            sample_rate,
            fft_size,
            beat_detection: cfg.beat_detection,
            smoothing: cfg.smoothing.clamp(0.0, 1.0),
            fft,
            window,
            norm,
            band_bins: band_bins(bands, fft_size),
            pending: Vec::with_capacity(fft_size),
            scratch: vec![Complex::new(0.0, 0.0); fft_size],
            smoothed: vec![0.0; bands],
            prev_mag: vec![0.0; half + 1],
            flux_history: VecDeque::with_capacity(FLUX_HISTORY),
            windows_seen: 0,
            last_onset: None,
        }
    }

    /// Accumulate `samples` into windows of `fft_size`; emit one snapshot per
    /// completed (non-overlapping) window. Returns every snapshot completed by
    /// this call — possibly empty, possibly several.
    pub fn push_samples(&mut self, samples: &[f32]) -> Vec<AudioSnapshot> {
        self.pending.extend_from_slice(samples);
        let mut out = Vec::new();
        while self.pending.len() >= self.fft_size {
            let snap = self.process_window();
            out.push(snap);
            self.pending.drain(..self.fft_size);
        }
        out
    }

    /// Analyze exactly the first `fft_size` pending samples.
    fn process_window(&mut self) -> AudioSnapshot {
        let frame = &self.pending[..self.fft_size];

        // Time-domain level (on the raw, un-windowed samples).
        let mut sum_sq = 0.0f32;
        let mut peak = 0.0f32;
        for &s in frame {
            sum_sq += s * s;
            peak = peak.max(s.abs());
        }
        let rms = (sum_sq / self.fft_size as f32).sqrt();

        // Windowed FFT.
        for (c, (&s, &w)) in self.scratch.iter_mut().zip(frame.iter().zip(&self.window)) {
            *c = Complex::new(s * w, 0.0);
        }
        self.fft.process(&mut self.scratch);

        // Single-sided normalized magnitude spectrum (bins 0..=fft_size/2).
        let half = self.fft_size / 2;
        let mut mag = vec![0.0f32; half + 1];
        for (k, m) in mag.iter_mut().enumerate() {
            *m = self.scratch[k].norm() * self.norm;
        }

        // Bands: per-band peak magnitude, EMA-smoothed, clamped to the unit range.
        let alpha = self.smoothing;
        for (b, &(lo, hi)) in self.band_bins.iter().enumerate() {
            let raw = mag[lo..hi].iter().copied().fold(0.0f32, f32::max);
            let prev = self.smoothed[b];
            self.smoothed[b] = (alpha * prev + (1.0 - alpha) * raw).clamp(0.0, 1.0);
        }

        // Spectral-flux onset detection against an adaptive threshold.
        let beat = self.detect_beat(&mag);

        self.prev_mag.copy_from_slice(&mag);
        self.windows_seen += 1;

        AudioSnapshot {
            rms,
            peak,
            bands: self.smoothed.clone(),
            beat,
        }
    }

    /// Adaptive spectral-flux onset detector. Returns `Some(Beat)` on the window
    /// where an onset fires. Silence (flux 0) can never cross `FLUX_FLOOR`.
    fn detect_beat(&mut self, mag: &[f32]) -> Option<Beat> {
        if !self.beat_detection {
            return None;
        }

        // Positive-difference spectral flux versus the previous window.
        let flux: f32 = mag
            .iter()
            .zip(&self.prev_mag)
            .map(|(&now, &prev)| (now - prev).max(0.0))
            .sum();

        let mean = if self.flux_history.is_empty() {
            0.0
        } else {
            self.flux_history.iter().sum::<f32>() / self.flux_history.len() as f32
        };
        let threshold = FLUX_SENSITIVITY * mean + FLUX_FLOOR;

        if self.flux_history.len() == FLUX_HISTORY {
            self.flux_history.pop_front();
        }
        self.flux_history.push_back(flux);

        if flux <= threshold || flux <= FLUX_FLOOR {
            return None;
        }

        let confidence = ((flux - threshold) / threshold).clamp(0.0, 1.0);

        // BPM estimate from the inter-onset interval, when we have a prior onset.
        let bpm = self.last_onset.and_then(|prev| {
            let windows = self.windows_seen.saturating_sub(prev);
            if windows == 0 {
                return None;
            }
            let secs = windows as f32 * self.fft_size as f32 / self.sample_rate as f32;
            (secs > 0.0).then(|| 60.0 / secs)
        });
        self.last_onset = Some(self.windows_seen);

        Some(Beat { bpm, confidence })
    }
}

/// Log-spaced band → bin ranges `[lo, hi)` over the usable spectrum
/// (bins `1..fft_size/2`). Empty/degenerate bands collapse to a zero-width range.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "geometric band edges round positive frequencies to bin indices"
)]
fn band_bins(bands: usize, fft_size: usize) -> Vec<(usize, usize)> {
    let lo = 1usize;
    let hi = (fft_size / 2).max(lo + 1);
    if bands == 0 {
        return Vec::new();
    }
    let (lo_f, hi_f) = (lo as f32, hi as f32);
    let edges: Vec<usize> = (0..=bands)
        .map(|i| {
            let t = i as f32 / bands as f32;
            (lo_f * (hi_f / lo_f).powf(t)).round() as usize
        })
        .map(|e| e.clamp(lo, hi))
        .collect();
    edges
        .windows(2)
        .map(|w| {
            let start = w[0];
            let end = w[1].max(start).min(hi);
            (start, end)
        })
        .collect()
}

// ── capture wrapper ───────────────────────────────────────────────────────────

/// Headless-safe cpal capture wrapper (§8.3).
///
/// [`start`](Self::start) never panics and never blocks the caller. With no input
/// device it reports [`available`](Self::available)` == false` and serves a silent
/// snapshot; with a device it captures on a dedicated thread that owns the cpal
/// `Stream`, runs an [`Analyzer`], and publishes the latest [`AudioSnapshot`].
pub struct AudioCapture {
    latest: Arc<ArcSwap<AudioSnapshot>>,
    available: bool,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl AudioCapture {
    /// Begin capture for `cfg`. Headless-safe: on any device/cpal failure this
    /// degrades silently (see the type docs) rather than erroring or blocking.
    #[must_use]
    pub fn start(cfg: AudioAnalysis) -> Self {
        let latest = Arc::new(ArcSwap::from_pointee(AudioSnapshot::silent(cfg.bands)));
        let stop = Arc::new(AtomicBool::new(false));

        // Probe for a default input device on the caller's thread so `available`
        // is known synchronously; the (`!Send`) cpal `Stream` is built on the
        // capture thread.
        let device = cpal::default_host().default_input_device();
        let Some(device) = device else {
            return Self {
                latest,
                available: false,
                stop,
                thread: None,
            };
        };

        let thread = capture_thread(device, cfg, Arc::clone(&latest), Arc::clone(&stop));
        let available = thread.is_some();
        Self {
            latest,
            available,
            stop,
            thread,
        }
    }

    /// The most recent snapshot. Initially a silent snapshot whose `bands` length
    /// matches the configured band count.
    #[must_use]
    pub fn latest(&self) -> Arc<AudioSnapshot> {
        self.latest.load_full()
    }

    /// Whether a live input device was found and capture is running.
    #[must_use]
    pub fn available(&self) -> bool {
        self.available
    }
}

impl Drop for AudioCapture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

/// Spawn the capture thread that owns the cpal `Stream` and runs the analyzer.
/// Returns `None` if the stream could not be built (treated as unavailable).
fn capture_thread(
    device: cpal::Device,
    cfg: AudioAnalysis,
    latest: Arc<ArcSwap<AudioSnapshot>>,
    stop: Arc<AtomicBool>,
) -> Option<JoinHandle<()>> {
    use cpal::traits::DeviceTrait;

    // Validate the config on this thread so we can report availability up front.
    let supported = device.default_input_config().ok()?;

    Some(std::thread::spawn(move || {
        run_capture(&device, &supported, &cfg, &latest, &stop);
    }))
}

/// The capture loop body: build the input stream, forward downmixed mono samples
/// through an [`Analyzer`], and publish snapshots until `stop` is set.
fn run_capture(
    device: &cpal::Device,
    supported: &cpal::SupportedStreamConfig,
    cfg: &AudioAnalysis,
    latest: &Arc<ArcSwap<AudioSnapshot>>,
    stop: &Arc<AtomicBool>,
) {
    use cpal::traits::{DeviceTrait, StreamTrait};

    let sample_rate = supported.sample_rate().0;
    let channels = supported.channels() as usize;
    let config: cpal::StreamConfig = supported.config();

    let (tx, rx) = std::sync::mpsc::channel::<Vec<f32>>();
    let err_fn = |err| tracing::warn!(target: "cubekit::audio", error = %err, "input stream error");

    macro_rules! build {
        ($t:ty, $to_f32:expr) => {{
            let tx = tx.clone();
            device.build_input_stream(
                &config,
                move |data: &[$t], _: &cpal::InputCallbackInfo| {
                    let mono: Vec<f32> = data.chunks(channels.max(1)).map($to_f32).collect();
                    let _ = tx.send(mono);
                },
                err_fn,
                None,
            )
        }};
    }

    let stream = match supported.sample_format() {
        cpal::SampleFormat::F32 => {
            build!(f32, |c: &[f32]| { c.iter().sum::<f32>() / c.len() as f32 })
        }
        cpal::SampleFormat::I16 => build!(i16, |c: &[i16]| {
            c.iter()
                .map(|&s| f32::from(s) / f32::from(i16::MAX))
                .sum::<f32>()
                / c.len() as f32
        }),
        cpal::SampleFormat::U16 => build!(u16, |c: &[u16]| {
            c.iter()
                .map(|&s| (f32::from(s) - 32_768.0) / 32_768.0)
                .sum::<f32>()
                / c.len() as f32
        }),
        _ => {
            tracing::warn!(target: "cubekit::audio", "unsupported input sample format");
            return;
        }
    };

    let Ok(stream) = stream else {
        tracing::warn!(target: "cubekit::audio", "failed to build input stream");
        return;
    };
    if stream.play().is_err() {
        tracing::warn!(target: "cubekit::audio", "failed to start input stream");
        return;
    }

    let mut analyzer = Analyzer::new(cfg, sample_rate);
    while !stop.load(Ordering::Relaxed) {
        match rx.recv_timeout(std::time::Duration::from_millis(100)) {
            Ok(samples) => {
                if let Some(snap) = analyzer.push_samples(&samples).pop() {
                    latest.store(Arc::new(snap));
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    // `stream` is dropped here, stopping capture.
}

// ── frame-facing view ─────────────────────────────────────────────────────────

/// The frame-facing audio accessor returned by `Frame::audio()` (§8.3).
///
/// Every accessor is total: with no active capture (or no snapshot yet) it returns
/// defaults — `rms`/`peak` of 0, empty `bands`, and no `beat`.
pub struct AudioView<'a> {
    snap: Option<&'a AudioSnapshot>,
}

impl<'a> AudioView<'a> {
    /// Wrap an optional borrowed snapshot.
    #[must_use]
    pub(crate) fn new(snap: Option<&'a AudioSnapshot>) -> Self {
        Self { snap }
    }

    /// The window RMS level (0 when there is no capture).
    #[must_use]
    pub fn rms(&self) -> f32 {
        self.snap.map_or(0.0, |s| s.rms)
    }

    /// The window peak magnitude (0 when there is no capture).
    #[must_use]
    pub fn peak(&self) -> f32 {
        self.snap.map_or(0.0, |s| s.peak)
    }

    /// The smoothed, unit-ranged bands (empty when there is no capture).
    #[must_use]
    pub fn bands(&self) -> &[f32] {
        self.snap.map_or(&[], |s| s.bands.as_slice())
    }

    /// The current beat/onset, if any.
    #[must_use]
    pub fn beat(&self) -> Option<Beat> {
        self.snap.and_then(|s| s.beat)
    }
}
