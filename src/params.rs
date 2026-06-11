//! Parameters: the typed snapshot, the schema, and the snapshot store
//! (cubekit-spec §9.1–9.3).
//!
//! One `#[derive(Params)]` struct is simultaneously the schema (`schema()`),
//! the snapshot type, and the typed accessor. `#[derive(ParamEnum)]` turns a
//! fieldless enum into a schema `enum` parameter. The proc-macros live in the
//! `cubekit-macros` crate and are re-exported from the crate root as
//! `cubekit::Params` / `cubekit::ParamEnum`.
//!
//! Runtime semantics (SDS §5.4): the control side validates and clamps incoming
//! values then publishes a new immutable snapshot via [`ParamStore`]
//! (`arc-swap`); the frame loop reads at most one snapshot per frame. Numeric
//! values are **clamped** to their declared `min`/`max`; type mismatches,
//! unknown keys, read-only writes, and invalid enum variants are errors.

use std::sync::Arc;

use cube_config::Schema;
use cube_proto::ParamValue;

/// An error from validating or applying a parameter write.
///
/// These map onto the SDS §5.3 control-plane error codes at the socket boundary
/// (`UnknownKey`→`ENOKEY`, `TypeMismatch`→`ETYPE`, `ReadOnly`→`EREADONLY`,
/// `BadEnum`→`EENUM`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ParamError {
    /// No parameter with this key exists in the schema.
    #[error("unknown parameter: {0}")]
    UnknownKey(String),
    /// The supplied value's type does not match the parameter's declared type.
    #[error("type mismatch for parameter `{key}`")]
    TypeMismatch { key: String },
    /// The parameter is declared `readonly` and cannot be written.
    #[error("read-only parameter: {0}")]
    ReadOnly(String),
    /// The supplied enum value is not one of the declared variants.
    #[error("invalid enum value `{value}` for parameter `{key}`")]
    BadEnum { key: String, value: String },
}

/// A typed parameter snapshot. Implemented by `#[derive(Params)]`.
///
/// The derive generates `Default` from the per-field `#[param(default = …)]`
/// attributes, the schema from the field metadata, and validating/clamping
/// accessors — there is no hand-written `Default` or imperative validation hook
/// (SDS §5.4: declarative only).
pub trait Params: Default + Clone + Send + Sync + 'static {
    /// The schema version declared via `#[params(schema_version = N)]`.
    const SCHEMA_VERSION: u32;

    /// Build the `cube-config` schema for this parameter set under `app`.
    fn schema(app: &str) -> Schema;

    /// All parameter keys, in declaration order.
    fn keys() -> &'static [&'static str];

    /// Read one parameter as a [`ParamValue`], or `None` for an unknown key.
    fn get(&self, key: &str) -> Option<ParamValue>;

    /// All parameters as `(key, value)` pairs, in declaration order.
    fn all(&self) -> Vec<(&'static str, ParamValue)>;

    /// Validate and apply one write: type-checked, numeric values clamped to the
    /// declared `min`/`max`, read-only/unknown/invalid-enum rejected.
    fn set(&mut self, key: &str, value: ParamValue) -> Result<(), ParamError>;
}

/// A fieldless enum usable as a schema `enum` parameter. Implemented by
/// `#[derive(ParamEnum)]`.
pub trait ParamEnum: Sized + Copy + Default + 'static {
    /// The variant names, in declaration order (the schema `enum_values`).
    fn variants() -> &'static [&'static str];
    /// This variant's schema string.
    fn as_param_str(self) -> &'static str;
    /// Parse a variant from its schema string, or `None` if unknown.
    fn from_param_str(s: &str) -> Option<Self>;
}

/// An immutable parameter snapshot tagged with its publish sequence number.
#[derive(Debug, Clone)]
pub struct Snapshot<P> {
    /// The parameter values at this sequence.
    pub params: P,
    /// Monotonic publish sequence (SDS §5.4). Starts at 0 for the initial value.
    pub seq: u64,
}

/// Latest-value-wins snapshot store (`arc-swap`).
///
/// Writes clone the current snapshot, validate/clamp, and atomically publish a
/// new snapshot with `seq + 1`; readers always observe a whole, consistent
/// snapshot (so `preset.load` / [`ParamStore::replace`] is atomic). The store
/// assumes a single writer (the runtime thread); many readers are fine.
pub struct ParamStore<P: Params> {
    inner: arc_swap::ArcSwap<Snapshot<P>>,
}

impl<P: Params> ParamStore<P> {
    /// Create a store seeded with `initial` at `seq = 0`.
    #[must_use]
    pub fn new(initial: P) -> Self {
        Self {
            inner: arc_swap::ArcSwap::from_pointee(Snapshot {
                params: initial,
                seq: 0,
            }),
        }
    }

    /// Load the current snapshot (params + seq).
    #[must_use]
    pub fn snapshot(&self) -> Arc<Snapshot<P>> {
        self.inner.load_full()
    }

    /// The current publish sequence number.
    #[must_use]
    pub fn seq(&self) -> u64 {
        self.inner.load().seq
    }

    /// Validate, clamp, and apply one write, publishing a new snapshot. Returns
    /// the new sequence number. On error the published snapshot is unchanged.
    pub fn set(&self, key: &str, value: ParamValue) -> Result<u64, ParamError> {
        let current = self.inner.load();
        let mut params = current.params.clone();
        params.set(key, value)?;
        let seq = current.seq + 1;
        self.inner.store(Arc::new(Snapshot { params, seq }));
        Ok(seq)
    }

    /// Apply many writes atomically: validate all against a working copy, and
    /// publish once if every write succeeds, else apply none. Returns the new
    /// sequence number.
    pub fn set_many(&self, values: Vec<(String, ParamValue)>) -> Result<u64, ParamError> {
        let current = self.inner.load();
        let mut params = current.params.clone();
        for (key, value) in values {
            params.set(&key, value)?;
        }
        let seq = current.seq + 1;
        self.inner.store(Arc::new(Snapshot { params, seq }));
        Ok(seq)
    }

    /// Replace the whole snapshot atomically (e.g. `preset.load`), publishing a
    /// new sequence. Returns the new sequence number.
    pub fn replace(&self, params: P) -> u64 {
        let seq = self.inner.load().seq + 1;
        self.inner.store(Arc::new(Snapshot { params, seq }));
        seq
    }
}
