//! Phase 9 red tests for the backend-selection table (cubekit-spec §4).
//!
//! Inputs mirror `CUBE_BACKEND` / `CUBE_HOST` / `CUBE_FRAME_HOST` plus whether
//! `/run/cube/ctl` exists. The two ambiguous rows are deliberate `ConfigError`s
//! (deviation report A9 — refuse to guess).

use cubekit::backend::{BackendKind, select_backend};

#[test]
fn explicit_backend_wins() {
    assert_eq!(
        select_backend(Some("local"), None, None, false).unwrap(),
        BackendKind::Local
    );
    assert_eq!(
        select_backend(Some("remote"), None, None, false).unwrap(),
        BackendKind::Remote
    );
    assert_eq!(
        select_backend(Some("fallback"), None, None, true).unwrap(),
        BackendKind::Fallback
    );
}

#[test]
fn unset_uses_ctl_presence() {
    // Nothing set: Local if the control socket exists, else Fallback.
    assert_eq!(
        select_backend(None, None, None, true).unwrap(),
        BackendKind::Local
    );
    assert_eq!(
        select_backend(None, None, None, false).unwrap(),
        BackendKind::Fallback
    );
}

#[test]
fn unset_with_host_and_frame_host_is_remote() {
    assert_eq!(
        select_backend(
            None,
            Some("/run/user/1000/cube.sock"),
            Some("pi:9000"),
            false
        )
        .unwrap(),
        BackendKind::Remote
    );
}

#[test]
fn ambiguous_partial_remote_config_is_an_error() {
    // host set but frame host missing → refuse to guess.
    assert!(select_backend(None, Some("/sock"), None, false).is_err());
    // frame host set but host missing → refuse to guess.
    assert!(select_backend(None, None, Some("pi:9000"), false).is_err());
}
