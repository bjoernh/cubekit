//! The fallback admin socket (cubekit-spec §10).
//!
//! In fallback mode there is no `cubed`, but parameter tooling must still work or
//! the dev loop lies. This hosts a real `SOCK_STREAM` Unix socket speaking JSON
//! Lines (the `cube-proto` `Request`/`Response`/`Event` codec) at
//! `$XDG_RUNTIME_DIR/cubekit/<app>.sock`, exposing a subset of the control plane
//! over the app's [`ParamStore`] and a `cube-presets` store: `hello`, `describe`,
//! `get`/`get-all`, `set`/`set-many`, `subscribe`/`unsubscribe`, `preset.*`, and a
//! minimal `status`. Unsupported commands return `EUNKNOWN`, exactly as `cubed`.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use cube_presets::{PresetError, PresetFile, PresetMeta, PresetStore, RealFsOps};
use cube_proto::error::{CubeErrno, CubeError};
use cube_proto::event::{ChangeSource, Event};
use cube_proto::{ParamValue, Request, Response, ResponseBody};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::broadcast;

use crate::params::{ParamError, ParamStore, Params};

/// The default admin socket path for `app`: `$XDG_RUNTIME_DIR/cubekit/<app>.sock`
/// (falling back to `/tmp` when `XDG_RUNTIME_DIR` is unset).
#[must_use]
pub fn socket_path(app: &str) -> PathBuf {
    let base =
        std::env::var_os("XDG_RUNTIME_DIR").map_or_else(|| PathBuf::from("/tmp"), PathBuf::from);
    base.join("cubekit").join(format!("{app}.sock"))
}

/// A running admin socket server. Dropping it stops the server and removes the
/// socket file.
pub struct AdminServer {
    socket_path: PathBuf,
    _task: crate::runtime::Task<()>,
}

/// Shared state every connection task reads. One per [`AdminServer`].
struct Shared<P: Params> {
    app_name: String,
    store: Arc<ParamStore<P>>,
    /// `cube-presets` store rooted under `presets_root` (system + user). Behind a
    /// mutex because the operations are synchronous filesystem work and the store
    /// itself is not async-aware.
    presets: tokio::sync::Mutex<PresetStore<RealFsOps>>,
    /// Fan-out of parameter-change events to subscribed connections.
    events: broadcast::Sender<Event>,
    /// Root the preset store is rooted under (system + user live beneath it).
    presets_root: PathBuf,
}

impl AdminServer {
    /// Bind `socket_path` and start serving JSON-Lines admin requests against
    /// `store` and a preset store rooted at `presets_root`, on `runtime`.
    pub fn start<P: Params>(
        runtime: &Runtime,
        app_name: String,
        socket_path: PathBuf,
        store: Arc<crate::params::ParamStore<P>>,
        presets_root: PathBuf,
    ) -> std::io::Result<AdminServer> {
        // Create the parent dir and clear any stale socket file before binding.
        if let Some(parent) = socket_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let _ = std::fs::remove_file(&socket_path);

        let listener = bind_listener(runtime, &socket_path)?;

        let presets = PresetStore::new(
            presets_root.join("system"),
            presets_root.join("user"),
            RealFsOps,
        );
        let (events, _) = broadcast::channel::<Event>(256);
        let shared = Arc::new(Shared {
            app_name,
            store,
            presets: tokio::sync::Mutex::new(presets),
            events,
            presets_root,
        });

        let task = runtime.spawn(async move {
            accept_loop(listener, shared).await;
        });

        Ok(AdminServer {
            socket_path,
            _task: task,
        })
    }

    /// The bound socket path.
    #[must_use]
    pub fn path(&self) -> &std::path::Path {
        &self.socket_path
    }
}

impl Drop for AdminServer {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.socket_path);
    }
}

use crate::runtime::Runtime;

/// Bind the listener from within the runtime so it registers with the right
/// reactor (`UnixListener::bind` needs a tokio context).
fn bind_listener(runtime: &Runtime, path: &std::path::Path) -> std::io::Result<UnixListener> {
    let path = path.to_path_buf();
    runtime
        .handle()
        .block_on(async move { UnixListener::bind(path) })
}

/// Accept connections forever, spawning a per-connection task for each.
async fn accept_loop<P: Params>(listener: UnixListener, shared: Arc<Shared<P>>) {
    while let Ok((stream, _addr)) = listener.accept().await {
        let shared = shared.clone();
        tokio::spawn(async move {
            let _ = serve_connection(stream, shared).await;
        });
    }
}

/// Serve one connection: read JSON-Lines requests, dispatch, write responses,
/// and forward broadcast events while subscribed.
async fn serve_connection<P: Params>(
    stream: UnixStream,
    shared: Arc<Shared<P>>,
) -> std::io::Result<()> {
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let mut line = String::new();

    // The broadcast receiver this connection forwards from once subscribed.
    let mut sub: Option<broadcast::Receiver<Event>> = None;

    loop {
        if let Some(rx) = sub.as_mut() {
            // Subscribed: race a new request line against an incoming event.
            tokio::select! {
                read = reader.read_line(&mut line) => {
                    let n = read?;
                    if n == 0 {
                        return Ok(());
                    }
                    if let Some(resp) =
                        handle_line(line.trim_end(), &shared, &mut sub).await
                    {
                        write_response(&mut write_half, &resp).await?;
                    }
                    line.clear();
                }
                ev = rx.recv() => {
                    match ev {
                        Ok(event) => write_event(&mut write_half, &event).await?,
                        Err(broadcast::error::RecvError::Closed) => return Ok(()),
                        Err(broadcast::error::RecvError::Lagged(_)) => {}
                    }
                }
            }
        } else {
            let n = reader.read_line(&mut line).await?;
            if n == 0 {
                return Ok(());
            }
            if let Some(resp) = handle_line(line.trim_end(), &shared, &mut sub).await {
                write_response(&mut write_half, &resp).await?;
            }
            line.clear();
        }
    }
}

/// Parse and dispatch a single request line, returning the response to write
/// (or `None` for a blank line). The `sub` slot is mutated for
/// subscribe/unsubscribe.
async fn handle_line<P: Params>(
    line: &str,
    shared: &Arc<Shared<P>>,
    sub: &mut Option<broadcast::Receiver<Event>>,
) -> Option<Response> {
    if line.is_empty() {
        return None;
    }

    // Parse loosely first to recover the id (default 0) and to allow the
    // EUNKNOWN path for shapes that are not a known Request variant.
    let raw: serde_json::Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(e) => {
            return Some(error_response(
                0,
                CubeErrno::EBADREQ,
                &format!("invalid JSON: {e}"),
            ));
        }
    };
    let id = raw
        .get("id")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);

    let request: Request = match serde_json::from_value(raw) {
        Ok(r) => r,
        Err(e) => {
            return Some(error_response(
                id,
                CubeErrno::EUNKNOWN,
                &format!("unknown command: {e}"),
            ));
        }
    };

    Some(dispatch(id, request, shared, sub).await)
}

/// Dispatch a parsed, known request to the right handler.
async fn dispatch<P: Params>(
    id: u64,
    request: Request,
    shared: &Arc<Shared<P>>,
    sub: &mut Option<broadcast::Receiver<Event>>,
) -> Response {
    match request {
        Request::Hello { .. } => ok_response(id, None),

        Request::Describe { app, .. } => {
            // `schema()` is an instance method now (cubekit#10); render it from the
            // live snapshot's params (schema is value-independent for derived sets,
            // but a runtime-declared set needs a real instance).
            let snap = shared.store.snapshot();
            let schema_json = describe_json(&snap.params, &app);
            ok_response(id, Some(schema_json))
        }

        Request::Get { key, .. } => {
            let snap = shared.store.snapshot();
            match snap.params.get(&key) {
                Some(value) => ok_response(id, Some(param_value_json(&value))),
                None => error_response(id, CubeErrno::ENOKEY, &format!("unknown parameter: {key}")),
            }
        }

        Request::GetAll { .. } => {
            let snap = shared.store.snapshot();
            let mut map = serde_json::Map::new();
            for (k, v) in snap.params.all() {
                map.insert(k.to_owned(), param_value_json(&v));
            }
            ok_response(id, Some(serde_json::Value::Object(map)))
        }

        Request::Set { key, value, .. } => match shared.store.set(&key, value.clone()) {
            Ok(seq) => {
                broadcast_changed(shared, seq, key, value);
                ok_response(id, None)
            }
            Err(e) => param_error_response(id, &e),
        },

        Request::SetMany { values, .. } => {
            let pairs: Vec<(String, ParamValue)> = values.into_iter().collect();
            match shared.store.set_many(pairs.clone()) {
                Ok(seq) => {
                    broadcast_changed_many(shared, seq, &pairs);
                    ok_response(id, None)
                }
                Err(e) => param_error_response(id, &e),
            }
        }

        Request::Subscribe { .. } => {
            *sub = Some(shared.events.subscribe());
            ok_response(id, None)
        }

        Request::Unsubscribe { .. } => {
            *sub = None;
            ok_response(id, None)
        }

        Request::PresetList { .. }
        | Request::PresetSave { .. }
        | Request::PresetLoad { .. }
        | Request::PresetDelete { .. } => dispatch_preset(id, request, shared).await,

        Request::Status { .. } => ok_response(
            id,
            Some(serde_json::json!({
                "app": shared.app_name,
                "running": true,
                "seq": shared.store.seq(),
                "mode": "fallback",
            })),
        ),

        // Everything else in the control-plane enum is not part of the fallback
        // surface (lifecycle, frames, brightness, power, register, …).
        _ => error_response(
            id,
            CubeErrno::EUNKNOWN,
            "command not supported on the fallback admin socket",
        ),
    }
}

/// Dispatch the `preset.*` subset (split out of [`dispatch`] for size).
async fn dispatch_preset<P: Params>(
    id: u64,
    request: Request,
    shared: &Arc<Shared<P>>,
) -> Response {
    match request {
        Request::PresetList { app, .. } => {
            let store = shared.presets.lock().await;
            match store.list(&app) {
                Ok(entries) => {
                    let names: Vec<String> = entries.into_iter().map(|(n, _)| n).collect();
                    ok_response(id, Some(serde_json::json!({ "presets": names })))
                }
                Err(e) => preset_error_response(id, &e),
            }
        }

        Request::PresetSave { app, name, .. } => {
            let preset = build_preset_file::<P>(&app, &name, &shared.store);
            // `schema()` is an instance method now (cubekit#10); take it from the
            // live snapshot's params.
            let schema = shared.store.snapshot().params.schema(&app);
            let store = shared.presets.lock().await;
            // `PresetStore::save` writes the temp file directly into the per-app
            // presets dir but only `create_dir_all`s the app dir itself, so make
            // sure the `presets` subdir exists first.
            if let Err(e) = ensure_presets_dir(&shared.presets_root, &app) {
                return error_response(id, CubeErrno::EUNKNOWN, &e.to_string());
            }
            match store.save(&app, &name, &preset, &schema) {
                Ok(_) => ok_response(id, None),
                Err(e) => preset_error_response(id, &e),
            }
        }

        Request::PresetLoad { app, name, .. } => {
            let store = shared.presets.lock().await;
            match store.export(&app, &name) {
                Ok(pf) => {
                    drop(store);
                    apply_preset(shared, id, pf)
                }
                Err(e) => preset_error_response(id, &e),
            }
        }

        Request::PresetDelete { app, name, .. } => {
            let store = shared.presets.lock().await;
            match store.delete(&app, &name) {
                Ok(()) => ok_response(id, None),
                Err(e) => preset_error_response(id, &e),
            }
        }

        // Unreachable: callers only route the four preset variants here.
        _ => error_response(id, CubeErrno::EUNKNOWN, "not a preset command"),
    }
}

/// Apply each key from a loaded preset via `store.set`, broadcasting changes.
fn apply_preset<P: Params>(shared: &Arc<Shared<P>>, id: u64, pf: PresetFile) -> Response {
    for (key, value) in &pf.params {
        // Skip keys that no longer apply (read-only, unknown) — preset load is
        // best-effort over the live schema, matching import semantics.
        if let Ok(seq) = shared.store.set(key, value.clone()) {
            broadcast_changed(shared, seq, key.clone(), value.clone());
        }
    }
    ok_response(id, None)
}

/// Ensure `<presets_root>/user/<app>/presets` exists so `PresetStore::save`'s
/// write-temp-rename has a directory to land in.
fn ensure_presets_dir(presets_root: &std::path::Path, app: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(presets_root.join("user").join(app).join("presets"))
}

/// Build a `PresetFile` capturing the current live parameter snapshot.
fn build_preset_file<P: Params>(app: &str, name: &str, store: &Arc<ParamStore<P>>) -> PresetFile {
    let snap = store.snapshot();
    let mut params: BTreeMap<String, ParamValue> = BTreeMap::new();
    for (k, v) in snap.params.all() {
        params.insert(k.to_owned(), v);
    }
    PresetFile {
        meta: PresetMeta {
            app: app.to_owned(),
            schema_version: snap.params.schema_version(),
            preset_name: name.to_owned(),
            author: None,
            description: None,
            created: chrono::Utc::now(),
            version: "1".to_owned(),
        },
        params,
    }
}

/// Broadcast a single `param.changed` event. Ignores the error when there are
/// no subscribers.
fn broadcast_changed<P: Params>(shared: &Arc<Shared<P>>, seq: u64, key: String, value: ParamValue) {
    let _ = shared.events.send(Event::ParamChanged {
        app: shared.app_name.clone(),
        seq,
        key,
        value,
        source: ChangeSource::Cubectl,
        preset: None,
    });
}

/// Broadcast one `param.changed` per key for a `set-many`.
fn broadcast_changed_many<P: Params>(
    shared: &Arc<Shared<P>>,
    seq: u64,
    pairs: &[(String, ParamValue)],
) {
    for (key, value) in pairs {
        broadcast_changed(shared, seq, key.clone(), value.clone());
    }
}

/// Serialize the schema for `describe` into a JSON value. `cube_config::Schema`
/// is not `Serialize`, so build the value by hand from the `ParamDef`s.
fn describe_json<P: Params>(params: &P, app: &str) -> serde_json::Value {
    let schema = params.schema(app);
    let mut params = serde_json::Map::new();
    for (key, def) in &schema.params {
        let mut entry = serde_json::Map::new();
        entry.insert(
            "type".to_owned(),
            serde_json::json!(format!("{:?}", def.ty).to_lowercase()),
        );
        entry.insert("default".to_owned(), param_value_json(&def.default));
        entry.insert("readonly".to_owned(), serde_json::Value::Bool(def.readonly));
        if let Some(values) = &def.enum_values {
            entry.insert("enum_values".to_owned(), serde_json::json!(values));
        }
        params.insert(key.clone(), serde_json::Value::Object(entry));
    }
    serde_json::json!({
        "app": app,
        "schema_version": schema.schema_version,
        "params": serde_json::Value::Object(params),
    })
}

/// Serialize a [`ParamValue`] to JSON in its tagged wire form.
fn param_value_json(value: &ParamValue) -> serde_json::Value {
    serde_json::to_value(value).unwrap_or(serde_json::Value::Null)
}

// ── Response/event writers ──────────────────────────────────────────────────

async fn write_response(
    write_half: &mut tokio::net::unix::OwnedWriteHalf,
    resp: &Response,
) -> std::io::Result<()> {
    let mut s = serde_json::to_string(resp).unwrap_or_else(|_| "{}".to_owned());
    s.push('\n');
    write_half.write_all(s.as_bytes()).await?;
    write_half.flush().await
}

async fn write_event(
    write_half: &mut tokio::net::unix::OwnedWriteHalf,
    event: &Event,
) -> std::io::Result<()> {
    let mut s = serde_json::to_string(event).unwrap_or_else(|_| "{}".to_owned());
    s.push('\n');
    write_half.write_all(s.as_bytes()).await?;
    write_half.flush().await
}

// ── Response builders ───────────────────────────────────────────────────────

fn ok_response(id: u64, result: Option<serde_json::Value>) -> Response {
    Response {
        id,
        ok: true,
        body: ResponseBody::Result { result },
    }
}

fn error_response(id: u64, code: CubeErrno, message: &str) -> Response {
    Response {
        id,
        ok: false,
        body: ResponseBody::Error {
            error: CubeError {
                code,
                message: message.to_owned(),
                context: BTreeMap::new(),
            },
        },
    }
}

/// Map a [`ParamError`] to its control-plane error code (SDS §5.3).
fn param_error_response(id: u64, err: &ParamError) -> Response {
    let code = match err {
        ParamError::UnknownKey(_) => CubeErrno::ENOKEY,
        ParamError::TypeMismatch { .. } => CubeErrno::ETYPE,
        ParamError::ReadOnly(_) => CubeErrno::EREADONLY,
        ParamError::BadEnum { .. } => CubeErrno::EENUM,
    };
    error_response(id, code, &err.to_string())
}

/// Map a [`PresetError`] to its control-plane error code (SDS §5.3, §5.5).
fn preset_error_response(id: u64, err: &PresetError) -> Response {
    let code = match err {
        PresetError::NotFound => CubeErrno::ENOENT,
        PresetError::BadRequest(_) => CubeErrno::EBADREQ,
        PresetError::SchemaVersionMismatch { .. } => CubeErrno::EVERSION,
        PresetError::AppMismatch => CubeErrno::ENOAPP,
        PresetError::TypeMismatch(_) => CubeErrno::ETYPE,
        PresetError::Io(_) => CubeErrno::EUNKNOWN,
    };
    error_response(id, code, &err.to_string())
}
