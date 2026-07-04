//! Crate-root re-export proof for the accent palette (cubekit#10, deliverable C6).
//!
//! The closed core-owned [`cube_config::Accent`] enum is the element type of
//! [`cubekit::AppInfo::accent`]. Before C6 the only way for an app to name a
//! variant was the doc-hidden internal path — exactly what Pongcube reaches for
//! today:
//!
//! ```ignore
//! accent: Some(cubekit::__private::cube_config::Accent::Cyan),
//! ```
//!
//! C6 promotes that enum to a first-class crate-root re-export (`pub use
//! cube_config::Accent;`) so apps write `cubekit::Accent::Cyan` and depend only
//! on `cubekit`, never on the transitive `cube-config` crate.
//!
//! The contract this test pins is that the promoted path is the **very same
//! type** as the `__private` one — a re-export, not a parallel copy — so a value
//! constructed through either path fills the same [`AppInfo::accent`] field.
//! [`std::any::type_name`] reports a type's canonical *defining* path regardless
//! of how many aliases re-export it, so the two names are equal only when the
//! crate root genuinely re-exports `cube_config::Accent`.
//!
//! RED: against the placeholder stub in `lib.rs`, `cubekit::Accent` names a
//! distinct crate-local type (`"cubekit::Accent"`), so the assertion fails.
//! Green replaces the stub with the re-export and the two names coincide at
//! `"cube_config::Accent"`.

/// The crate-root `cubekit::Accent` must resolve to the identical type as the
/// internal `cubekit::__private::cube_config::Accent` — a re-export, not a copy.
#[test]
fn accent_public_path_is_the_same_type_as_private() {
    let public = std::any::type_name::<cubekit::Accent>();
    let private = std::any::type_name::<cubekit::__private::cube_config::Accent>();
    assert_eq!(
        public, private,
        "crate-root cubekit::Accent must re-export cube_config::Accent \
         (same defining type), got public={public:?} private={private:?}",
    );
}
