//! Parameter persistence (cubekit-spec §9.3, SDS §5.6).
//!
//! The SDK owns the durability contract: a debounced `config.toml` writer (idle
//! timeout, forced on stop) under a per-app `flock`, with schema-default fallback
//! for missing keys at boot. The fallback backend uses XDG paths with identical
//! formats.
//!
//! Phase 8 skeleton: signatures pinned; logic is `todo!()` and filled by green.

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use cube_config::ParamType;
use cube_proto::ParamValue;
use fs4::fs_std::FileExt as _;
use tokio::sync::mpsc;

use crate::params::Params;

/// Default debounce idle before a dirty config is flushed (SDS §5.6: 5 minutes).
pub const DEFAULT_IDLE: Duration = Duration::from_secs(5 * 60);

/// The XDG `config.toml` path for `app`:
/// `$XDG_DATA_HOME/cubekit/<app>/config.toml` (falling back to `~/.local/share`).
#[must_use]
pub fn xdg_config_path(app: &str) -> PathBuf {
    let base = std::env::var_os("XDG_DATA_HOME").map_or_else(
        || {
            let home = std::env::var_os("HOME").map_or_else(|| PathBuf::from("."), PathBuf::from);
            home.join(".local/share")
        },
        PathBuf::from,
    );
    base.join("cubekit").join(app).join("config.toml")
}

/// The XDG presets directory for `app`:
/// `$XDG_DATA_HOME/cubekit/<app>/presets/`.
#[must_use]
pub fn xdg_presets_dir(app: &str) -> PathBuf {
    xdg_config_path(app).with_file_name("presets")
}

/// The per-app XDG **data directory** for `app`:
/// `$XDG_DATA_HOME/cubekit/<app>/` (falling back to `~/.local/share`, then `.`).
///
/// This is the directory `config.toml` and the presets dir already live in — the
/// sibling of [`xdg_config_path`], sharing its exact env handling — and the home
/// for general per-app blobs written with [`save_atomic`] / read with
/// [`load_blob`] (a high score, a battery save, …). (cubekit#10)
#[must_use]
pub fn xdg_data_dir(app: &str) -> PathBuf {
    let path = xdg_config_path(app);
    match path.parent() {
        Some(parent) => parent.to_path_buf(),
        None => path,
    }
}

/// Load a named blob from the app's [`xdg_data_dir`]: read
/// `$XDG_DATA_HOME/cubekit/<app>/<name>` and return its bytes.
///
/// Returns `None` when the file is absent or unreadable — a best-effort read that
/// never fails a launch — and `Some(bytes)` for a present file (including an empty
/// one, which reads back as `Some(vec![])`). (cubekit#10)
#[must_use]
pub fn load_blob(app: &str, name: &str) -> Option<Vec<u8>> {
    std::fs::read(xdg_data_dir(app).join(name)).ok()
}

/// Atomically persist `bytes` as the named blob in the app's [`xdg_data_dir`]:
/// create the directory tree, write to a temp file in the same directory, then
/// rename it over `$XDG_DATA_HOME/cubekit/<app>/<name>`.
///
/// The write-then-rename is the crash-safe pattern from cubeboy's battery save
/// (`src/core.rs`): an interrupted write leaves the old blob intact rather than a
/// truncated one, and no temp file is left behind on success. Replaces the naive
/// direct `std::fs::write` in Tron3D's high-score save. (cubekit#10)
pub fn save_atomic(app: &str, name: &str, bytes: &[u8]) -> io::Result<()> {
    let dir = xdg_data_dir(app);
    std::fs::create_dir_all(&dir)?;
    write_then_rename(&dir.join(format!("{name}.tmp")), &dir.join(name), bytes)
}

/// Crash-safely publish `bytes` at `target`: write them to `tmp` (which must sit
/// in the same directory as `target`, so the rename is atomic), flush and `fsync`
/// the temp file, then rename it over `target`. An interrupted write leaves the
/// previous `target` intact rather than a truncated one, and no temp file is left
/// behind once the rename succeeds. The caller is responsible for ensuring the
/// target directory already exists.
///
/// This is the shared write-then-rename core of [`save_atomic`] and
/// [`save_params`]. (cubekit#10)
fn write_then_rename(tmp: &Path, target: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write as _;

    {
        let mut file = std::fs::File::create(tmp)?;
        file.write_all(bytes)?;
        file.flush()?;
        file.sync_all()?;
    }
    std::fs::rename(tmp, target)
}

/// Convert a [`ParamValue`] to its TOML-native representation for `config.toml`.
fn param_value_to_toml(value: &ParamValue) -> toml::Value {
    match value {
        ParamValue::Bool(b) => toml::Value::Boolean(*b),
        ParamValue::Int(i) => toml::Value::Integer(*i),
        ParamValue::Float(f) => toml::Value::Float(*f),
        ParamValue::String(s) | ParamValue::Enum(s) => toml::Value::String(s.clone()),
        ParamValue::Color(c) => {
            toml::Value::try_from(c).unwrap_or_else(|_| toml::Value::String(String::new()))
        }
        ParamValue::Vec2(v) => {
            let mut t = toml::Table::new();
            t.insert("x".to_owned(), toml::Value::Float(f64::from(v.x)));
            t.insert("y".to_owned(), toml::Value::Float(f64::from(v.y)));
            toml::Value::Table(t)
        }
        ParamValue::Vec3(v) => {
            let mut t = toml::Table::new();
            t.insert("x".to_owned(), toml::Value::Float(f64::from(v.x)));
            t.insert("y".to_owned(), toml::Value::Float(f64::from(v.y)));
            t.insert("z".to_owned(), toml::Value::Float(f64::from(v.z)));
            toml::Value::Table(t)
        }
    }
}

/// Convert a TOML value into a [`ParamValue`] of the given schema type, or
/// `None` if the TOML value's shape doesn't match.
#[allow(clippy::many_single_char_names)]
fn toml_value_to_param(ty: ParamType, value: &toml::Value) -> Option<ParamValue> {
    match ty {
        ParamType::Bool => value.as_bool().map(ParamValue::Bool),
        ParamType::Int => value.as_integer().map(ParamValue::Int),
        ParamType::Float => match value {
            toml::Value::Float(f) => Some(ParamValue::Float(*f)),
            #[allow(clippy::cast_precision_loss)]
            toml::Value::Integer(i) => Some(ParamValue::Float(*i as f64)),
            _ => None,
        },
        ParamType::String => value.as_str().map(|s| ParamValue::String(s.to_owned())),
        ParamType::Enum => value.as_str().map(|s| ParamValue::Enum(s.to_owned())),
        ParamType::Color => value
            .as_str()
            .and_then(|s| toml::Value::String(s.to_owned()).try_into().ok())
            .map(ParamValue::Color),
        ParamType::Vec2 => {
            let table = value.as_table()?;
            let x = table_f32(table, "x")?;
            let y = table_f32(table, "y")?;
            Some(ParamValue::Vec2(cube_proto::Vec2 { x, y }))
        }
        ParamType::Vec3 => {
            let table = value.as_table()?;
            let x = table_f32(table, "x")?;
            let y = table_f32(table, "y")?;
            let z = table_f32(table, "z")?;
            Some(ParamValue::Vec3(cube_proto::Vec3 { x, y, z }))
        }
    }
}

/// Read an `f32` field from a TOML table, accepting both float and integer.
#[allow(clippy::cast_possible_truncation)]
fn table_f32(table: &toml::map::Map<String, toml::Value>, field: &str) -> Option<f32> {
    match table.get(field)? {
        toml::Value::Float(f) => Some(*f as f32),
        #[allow(clippy::cast_precision_loss)]
        toml::Value::Integer(i) => Some(*i as f32),
        _ => None,
    }
}

/// Load params from `path`, falling back to schema defaults for any missing or
/// unparseable key. A missing file yields `P::default()`.
#[must_use]
pub fn load_params<P: Params>(path: &Path) -> P {
    load_params_onto(path, P::default())
}

/// Overlay the persisted `config.toml` at `path` onto a caller-provided `base`,
/// returning `base` with each key present in the file applied over it (cubekit#10).
///
/// This is [`load_params`] with the starting point made explicit: `base` is the
/// seed, and any key the file carries overrides it while keys the file omits keep
/// their seeded value. [`load_params`] delegates here with `P::default()`; the
/// seeded runtime entry ([`crate::app::run_with_backend_seeded`]) delegates with a
/// caller value so a runtime-declared [`crate::params::DynParams`] — whose
/// `Default` is empty — can supply a real schema as the receiver of `schema()`.
#[must_use]
pub fn load_params_onto<P: Params>(path: &Path, base: P) -> P {
    let mut params = base;

    let Ok(raw) = std::fs::read_to_string(path) else {
        return params;
    };
    let Ok(table) = raw.parse::<toml::Table>() else {
        return params;
    };

    // `schema()` is an instance method now (cubekit#10); the `base` we were handed
    // serves as the receiver — crucial for `DynParams`, whose schema is carried as
    // instance data rather than baked into the type.
    let schema = params.schema("");
    for (key, raw_value) in &table {
        let Some(def) = schema.params.get(key) else {
            continue;
        };
        let Some(value) = toml_value_to_param(def.ty, raw_value) else {
            continue;
        };
        let _ = params.set(key, value);
    }

    params
}

/// Atomically persist params to `path` under an exclusive `flock`: write to a
/// temp file in the same directory, `fsync`, then rename over the target.
pub fn save_params<P: Params>(path: &Path, params: &P) -> io::Result<()> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(dir)?;

    // Hold the exclusive lock for the duration of the write.
    let lock_path = lock_path_for(path);
    let lock_file = open_lock_file(&lock_path)?;
    lock_file.lock_exclusive()?;

    let mut table = toml::Table::new();
    for (key, value) in params.all() {
        table.insert(key.to_owned(), param_value_to_toml(&value));
    }
    let contents = toml::to_string_pretty(&table)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;

    write_then_rename(&path.with_extension("toml.tmp"), path, contents.as_bytes())?;

    fs4::fs_std::FileExt::unlock(&lock_file)?;
    Ok(())
}

/// An held exclusive lock on a config file's lock sibling.
pub struct FileLock {
    _file: std::fs::File,
}

/// The sibling lock-file path for a config file at `path`.
fn lock_path_for(path: &Path) -> PathBuf {
    let mut name = path.file_name().map_or_else(
        || std::ffi::OsString::from("config.toml"),
        std::ffi::OsStr::to_owned,
    );
    name.push(".lock");
    path.with_file_name(name)
}

/// Open (creating if needed) the lock file at `lock_path`, ensuring its parent
/// directory exists.
fn open_lock_file(lock_path: &Path) -> io::Result<std::fs::File> {
    if let Some(dir) = lock_path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(lock_path)
}

/// Try to take the exclusive lock for `path` without blocking. Returns
/// `Ok(None)` if another holder currently has it.
pub fn try_exclusive_lock(path: &Path) -> io::Result<Option<FileLock>> {
    let lock_path = lock_path_for(path);
    let file = open_lock_file(&lock_path)?;
    if file.try_lock_exclusive()? {
        Ok(Some(FileLock { _file: file }))
    } else {
        Ok(None)
    }
}

/// A command to the debounced writer.
pub enum WriteCmd<P> {
    /// New params to persist (resets the idle timer).
    Update(P),
    /// Flush now (e.g. forced on stop).
    Flush,
    /// Flush and stop the writer.
    Stop,
}

/// Run the debounced writer loop: on `Update` mark dirty and (re)arm the idle
/// timer; flush when the timer elapses, on `Flush`, and on `Stop` (then return).
/// Writes go through [`save_params`]. Intended to run on the runtime thread.
pub async fn run_debounced_writer<P: Params>(
    path: PathBuf,
    idle: Duration,
    mut rx: mpsc::UnboundedReceiver<WriteCmd<P>>,
) {
    let mut latest: Option<P> = None;

    loop {
        if let Some(params) = &latest {
            tokio::select! {
                cmd = rx.recv() => {
                    match cmd {
                        Some(WriteCmd::Update(p)) => {
                            latest = Some(p);
                        }
                        Some(WriteCmd::Flush) => {
                            let _ = save_params(&path, params);
                            latest = None;
                        }
                        Some(WriteCmd::Stop) | None => {
                            let _ = save_params(&path, params);
                            return;
                        }
                    }
                }
                () = tokio::time::sleep(idle) => {
                    let _ = save_params(&path, params);
                    latest = None;
                }
            }
        } else {
            match rx.recv().await {
                Some(WriteCmd::Update(p)) => {
                    latest = Some(p);
                }
                Some(WriteCmd::Flush) => {
                    // Nothing dirty; nothing to do.
                }
                Some(WriteCmd::Stop) | None => {
                    return;
                }
            }
        }
    }
}
