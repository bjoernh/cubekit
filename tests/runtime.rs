//! Phase 5 red tests for `cubekit::runtime` (cubekit-spec §7).

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use cubekit::runtime::{LifecycleState, PauseCauses, Runtime, Task, paused_aware_interval};

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

/// Poll a task to completion with a bounded busy-wait (the runtime runs on its
/// own thread, so we sleep between polls).
fn wait_take<T>(t: &mut Task<T>) -> T {
    for _ in 0..400 {
        if let Some(v) = t.take() {
            return v;
        }
        std::thread::sleep(ms(5));
    }
    panic!("task did not complete within budget");
}

// ── pure: paused-aware interval ──────────────────────────────────────────────

#[test]
fn paused_interval_stretches_only_when_paused() {
    let base = Duration::from_secs(10);
    let paused = Duration::from_secs(60);
    assert_eq!(paused_aware_interval(true, base, Some(paused)), base);
    assert_eq!(paused_aware_interval(false, base, Some(paused)), paused);
    assert_eq!(paused_aware_interval(false, base, None), base);
    assert_eq!(paused_aware_interval(true, base, None), base);
}

// ── spawn / take ─────────────────────────────────────────────────────────────

#[test]
fn spawn_runs_and_take_yields_once() {
    let rt = Runtime::new().unwrap();
    let mut t = rt.spawn(async { 21 * 2 });
    assert_eq!(wait_take(&mut t), 42);
    assert!(t.take().is_none(), "result is taken only once");
}

#[test]
fn spawn_blocking_runs_on_pool() {
    let rt = Runtime::new().unwrap();
    let mut t = rt.spawn_blocking(|| (0u64..1000).sum::<u64>());
    assert_eq!(wait_take(&mut t), 499_500);
}

#[test]
fn dropping_a_task_aborts_it() {
    static DONE: AtomicBool = AtomicBool::new(false);
    let rt = Runtime::new().unwrap();
    let t = rt.spawn(async {
        tokio::time::sleep(Duration::from_secs(10)).await;
        DONE.store(true, Ordering::SeqCst);
    });
    drop(t); // abort before it can complete
    std::thread::sleep(ms(150));
    assert!(
        !DONE.load(Ordering::SeqCst),
        "aborted task must not complete"
    );
}

// ── events: in-order drain ───────────────────────────────────────────────────

#[test]
fn events_drain_preserves_order() {
    let rt = Runtime::new().unwrap();
    let (tx, mut drain) = rt.events::<u32>();
    for i in 0..5 {
        tx.send(i).unwrap();
    }
    std::thread::sleep(ms(20));
    assert_eq!(drain.drain(), vec![0, 1, 2, 3, 4]);
    assert!(drain.drain().is_empty(), "second drain is empty");
}

// ── resource: snapshot / age / error ─────────────────────────────────────────

#[test]
fn resource_publishes_latest_success() {
    let rt = Runtime::new().unwrap();
    let calls = std::sync::Arc::new(AtomicU32::new(0));
    let c = calls.clone();
    let r = rt.resource(ms(20), None, move || {
        let c = c.clone();
        async move {
            let n = c.fetch_add(1, Ordering::SeqCst);
            Ok::<u32, anyhow::Error>(n)
        }
    });
    std::thread::sleep(ms(200));
    assert!(r.get().is_some(), "resource should have a value");
    assert!(r.age().is_some(), "resource should have an update time");
    assert!(r.last_error().is_none(), "no error on success");
    assert!(
        calls.load(Ordering::SeqCst) >= 2,
        "should have polled repeatedly"
    );
}

#[test]
fn resource_records_last_error() {
    let rt = Runtime::new().unwrap();
    let r = rt.resource(ms(20), None, || async {
        Err::<u32, anyhow::Error>(anyhow::anyhow!("boom"))
    });
    std::thread::sleep(ms(120));
    assert!(r.get().is_none(), "no value on failure");
    assert_eq!(r.last_error().as_deref(), Some("boom"));
}

#[test]
fn resource_from_stream_is_latest_value_wins() {
    let rt = Runtime::new().unwrap();
    let r = rt.resource_from_stream(tokio_stream::iter(0u32..50));
    std::thread::sleep(ms(150));
    assert_eq!(r.get().map(|v| *v), Some(49), "latest stream value wins");
}

// ── lifecycle watch ──────────────────────────────────────────────────────────

#[test]
fn lifecycle_watch_observes_updates() {
    let rt = Runtime::new().unwrap();
    let mut w = rt.lifecycle_watch();
    rt.set_lifecycle(LifecycleState {
        running: true,
        causes: PauseCauses::default(),
    });
    std::thread::sleep(ms(20));
    let state = *w.borrow_and_update();
    assert!(state.running);
}

// ── shutdown budget ──────────────────────────────────────────────────────────

#[test]
fn shutdown_timeout_aborts_stragglers_within_budget() {
    let rt = Runtime::new().unwrap();
    // A straggler that never finishes; forget the handle so Drop doesn't abort it,
    // forcing shutdown_timeout to be what tears it down.
    let t = rt.spawn(async {
        tokio::time::sleep(Duration::from_secs(3600)).await;
    });
    std::mem::forget(t);
    let start = Instant::now();
    rt.shutdown_timeout(ms(300));
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "shutdown took {:?}",
        start.elapsed()
    );
}
