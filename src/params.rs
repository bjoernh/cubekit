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

use cube_config::{ParamDef, ParamType, Schema, UiMeta};
use cube_proto::ParamValue;
use indexmap::IndexMap;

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
    ///
    /// An instance method rather than an associated `const` so a runtime-declared
    /// parameter set (e.g. [`DynParams`]) can carry its version as data instead of
    /// baking it into the type (cubekit#10). The `#[derive(Params)]` impl returns
    /// the compile-time constant regardless of the receiver.
    fn schema_version(&self) -> u32;

    /// Build the `cube-config` schema for this parameter set under `app`.
    ///
    /// Takes `&self` so a runtime-declared set can render its schema from its live
    /// specs; the `#[derive(Params)]` impl ignores the receiver (cubekit#10).
    fn schema(&self, app: &str) -> Schema;

    /// All parameter keys, in declaration order.
    ///
    /// Borrowed from `self` (not `&'static`) so a runtime-declared set can return
    /// keys owned by the instance (cubekit#10).
    fn keys(&self) -> Vec<&str>;

    /// Read one parameter as a [`ParamValue`], or `None` for an unknown key.
    fn get(&self, key: &str) -> Option<ParamValue>;

    /// All parameters as `(key, value)` pairs, in declaration order. Keys are
    /// borrowed from `self` so a runtime-declared set can own them (cubekit#10).
    fn all(&self) -> Vec<(&str, ParamValue)>;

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

// ─────────────────────────────────────────────────────────────────────────────
// DynParams — a runtime-declared parameter set (cubekit#10)
// ─────────────────────────────────────────────────────────────────────────────

/// The type and bounds of a runtime-declared parameter (cubekit#10).
///
/// Mirrors the axes a `#[param(...)]` field carries, but as data rather than
/// type. `Int`/`Float` carry optional **inclusive** `min`/`max` — `None` on a
/// side means unbounded there, exactly like an omitted `#[param(min = …)]` —
/// `Bool` is a plain flag, and `Enum` carries its declared variant names.
#[derive(Clone, Debug, PartialEq)]
pub enum ParamKind {
    /// An integer parameter with optional inclusive bounds.
    Int {
        /// Inclusive lower bound, or `None` for unbounded below.
        min: Option<i64>,
        /// Inclusive upper bound, or `None` for unbounded above.
        max: Option<i64>,
    },
    /// A float parameter with optional inclusive bounds.
    Float {
        /// Inclusive lower bound, or `None` for unbounded below.
        min: Option<f64>,
        /// Inclusive upper bound, or `None` for unbounded above.
        max: Option<f64>,
    },
    /// A boolean parameter.
    Bool,
    /// An enum parameter over a fixed set of variant names (declaration order).
    Enum {
        /// The accepted variant names.
        variants: Vec<String>,
    },
}

/// One runtime-declared parameter — the data-level equivalent of a single
/// `#[param(...)]` field (cubekit#10).
///
/// A binding (e.g. the Python SDK) builds a `Vec<ParamSpec>` at runtime and hands
/// it to [`DynParams::new`] to get a [`Params`] impl whose validation and schema
/// match a `#[derive(Params)]` struct exactly. Use [`ParamSpec::new`] for the
/// common no-frills case, or the struct literal to set `step`/`group`/`shareable`/
/// `read_only`.
#[derive(Clone, Debug, PartialEq)]
pub struct ParamSpec {
    /// The parameter key.
    pub key: String,
    /// The type + bounds.
    pub kind: ParamKind,
    /// The default (and initial) value. Its `ParamValue` variant must agree with
    /// `kind`.
    pub default: ParamValue,
    /// Optional UI step hint (schema `step`).
    pub step: Option<ParamValue>,
    /// Optional UI grouping (schema `ui.group`).
    pub group: Option<String>,
    /// Whether cubed may share this parameter across a room (schema `shareable`).
    pub shareable: bool,
    /// Whether writes are rejected (schema `readonly`).
    pub read_only: bool,
}

impl ParamSpec {
    /// A minimal spec — `key` + `kind` + `default`, with no step/group and both
    /// `shareable` and `read_only` `false` (cubekit#10).
    #[must_use]
    pub fn new(key: impl Into<String>, kind: ParamKind, default: ParamValue) -> Self {
        Self {
            key: key.into(),
            kind,
            default,
            step: None,
            group: None,
            shareable: false,
            read_only: false,
        }
    }
}

/// A runtime-declared parameter set: a [`Params`] impl built from a
/// `Vec<ParamSpec>` instead of a `#[derive(Params)]` struct (cubekit#10).
///
/// This is the binding prerequisite — it lets a non-Rust front-end (e.g. the
/// Python SDK) declare a real schema at runtime and get **identical** validation
/// to the derive macro: numeric clamping to `min`/`max`, unknown-key /
/// type-mismatch / bad-enum rejection, and read-only enforcement (read-only is
/// checked before type, matching the derive). Seed it into the runtime with
/// [`crate::app::run_with_backend_seeded`], since [`Default`] yields an empty set.
#[derive(Clone, Debug)]
pub struct DynParams {
    specs: Vec<ParamSpec>,
    schema_version: u32,
    /// Current values, keyed by spec key, in declaration order.
    values: IndexMap<String, ParamValue>,
}

/// Clamp `v` into the inclusive range bounded by `min`/`max`, where either bound
/// may be absent (`None` ⇒ unbounded on that side). Applies `min` then `max`,
/// matching the derive macro's `clamp_int`/`clamp_float` codegen exactly — a
/// `NaN` (which compares `false` against both bounds) passes through unclamped,
/// as it does in the derive (cubekit#10).
fn clamp_opt<T: PartialOrd + Copy>(v: T, min: Option<T>, max: Option<T>) -> T {
    let v = if let Some(lo) = min
        && v < lo
    {
        lo
    } else {
        v
    };
    if let Some(hi) = max
        && v > hi
    {
        hi
    } else {
        v
    }
}

impl DynParams {
    /// Build a runtime parameter set from `specs` at `schema_version`; each spec's
    /// `default` seeds its initial value (cubekit#10).
    #[must_use]
    pub fn new(specs: Vec<ParamSpec>, schema_version: u32) -> Self {
        let values = specs
            .iter()
            .map(|s| (s.key.clone(), s.default.clone()))
            .collect();
        Self {
            specs,
            schema_version,
            values,
        }
    }
}

impl Default for DynParams {
    /// An empty, useless parameter set (no specs, version 0).
    ///
    /// It exists only to satisfy the `Params: Default` bound so `DynParams` can be
    /// used behind the trait. A usable set is always built with [`DynParams::new`]
    /// and handed to the loop via [`crate::app::run_with_backend_seeded`] — the
    /// derive-style "`default()` then overlay persisted config" bring-up cannot
    /// produce a real runtime schema, which is exactly why the seeded entry point
    /// exists (cubekit#10).
    fn default() -> Self {
        Self {
            specs: Vec::new(),
            schema_version: 0,
            values: indexmap::IndexMap::new(),
        }
    }
}

impl Params for DynParams {
    fn schema_version(&self) -> u32 {
        self.schema_version
    }

    fn schema(&self, app: &str) -> Schema {
        // Render each spec into a `ParamDef` with the SAME field values the derive
        // macro emits for the equivalent `#[param(...)]` field: `required` is always
        // `true`, and `unit`/`label`/`description` are always `None` (a `ParamSpec`
        // models none of them), so the two schemas compare equal (cubekit#10).
        let mut params: IndexMap<String, ParamDef> = IndexMap::new();
        for spec in &self.specs {
            let (ty, min, max, enum_values) = match &spec.kind {
                ParamKind::Int { min, max } => (
                    ParamType::Int,
                    min.map(ParamValue::Int),
                    max.map(ParamValue::Int),
                    None,
                ),
                ParamKind::Float { min, max } => (
                    ParamType::Float,
                    min.map(ParamValue::Float),
                    max.map(ParamValue::Float),
                    None,
                ),
                ParamKind::Bool => (ParamType::Bool, None, None, None),
                ParamKind::Enum { variants } => {
                    (ParamType::Enum, None, None, Some(variants.clone()))
                }
            };
            params.insert(
                spec.key.clone(),
                ParamDef {
                    key: spec.key.clone(),
                    ty,
                    default: spec.default.clone(),
                    min,
                    max,
                    step: spec.step.clone(),
                    unit: None,
                    required: true,
                    readonly: spec.read_only,
                    shareable: spec.shareable,
                    enum_values,
                    ui: UiMeta {
                        group: spec.group.clone(),
                        label: None,
                        description: None,
                    },
                },
            );
        }
        Schema {
            app: app.to_string(),
            schema_version: self.schema_version,
            params,
            gamepad: cube_config::GamepadSchema::default(),
        }
    }

    fn keys(&self) -> Vec<&str> {
        self.specs.iter().map(|s| s.key.as_str()).collect()
    }

    fn get(&self, key: &str) -> Option<ParamValue> {
        self.values.get(key).cloned()
    }

    fn all(&self) -> Vec<(&str, ParamValue)> {
        self.values
            .iter()
            .map(|(k, v)| (k.as_str(), v.clone()))
            .collect()
    }

    fn set(&mut self, key: &str, value: ParamValue) -> Result<(), ParamError> {
        let Some(spec) = self.specs.iter().find(|s| s.key == key) else {
            return Err(ParamError::UnknownKey(key.to_string()));
        };
        // Read-only is checked BEFORE the type check, exactly as the derive's
        // `set_arm` does (a read-only field rejects unconditionally).
        if spec.read_only {
            return Err(ParamError::ReadOnly(key.to_string()));
        }
        // Type-check + clamp, mirroring the derive: numerics clamp min-then-max to
        // their inclusive bounds; a mismatched `ParamValue` variant is a
        // `TypeMismatch`; an out-of-set enum is a `BadEnum`.
        let stored = match (&spec.kind, value) {
            (ParamKind::Int { min, max }, ParamValue::Int(v)) => {
                ParamValue::Int(clamp_opt(v, *min, *max))
            }
            (ParamKind::Float { min, max }, ParamValue::Float(v)) => {
                ParamValue::Float(clamp_opt(v, *min, *max))
            }
            (ParamKind::Bool, ParamValue::Bool(b)) => ParamValue::Bool(b),
            (ParamKind::Enum { variants }, ParamValue::Enum(s)) => {
                if variants.iter().any(|variant| variant == &s) {
                    ParamValue::Enum(s)
                } else {
                    return Err(ParamError::BadEnum {
                        key: key.to_string(),
                        value: s,
                    });
                }
            }
            _ => {
                return Err(ParamError::TypeMismatch {
                    key: key.to_string(),
                });
            }
        };
        self.values.insert(key.to_string(), stored);
        Ok(())
    }
}
