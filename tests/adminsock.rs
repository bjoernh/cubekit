//! Phase 10 red tests for the fallback admin socket (cubekit-spec §10).
//!
//! Speaks the canonical `cube_proto` Request/Response/Event codec as JSON Lines
//! over a Unix socket, so the wire format is correct by construction.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::time::Duration;

use cube_proto::error::CubeErrno;
use cube_proto::{ParamValue, Request, Response, ResponseBody};
use cubekit::adminsock::AdminServer;
use cubekit::params::ParamStore;
use cubekit::runtime::Runtime;

#[derive(Clone, Copy, PartialEq, Eq, Debug, cubekit::ParamEnum)]
pub enum Mode {
    Calm,
    Wild,
}

#[derive(Clone, Debug, cubekit::Params)]
#[params(schema_version = 1)]
pub struct Cfg {
    #[param(default = 4000, min = 0, max = 100_000)]
    pub particles: u32,
    #[param(default = Mode::Calm)]
    pub mode: Mode,
    #[param(readonly, default = "dev")]
    pub build: String,
}

const APP: &str = "demo";

struct Harness {
    _rt: Runtime,
    _server: AdminServer,
    path: std::path::PathBuf,
}

fn start() -> Harness {
    let dir = Box::leak(Box::new(tempfile::tempdir().unwrap()));
    let path = dir.path().join("demo.sock");
    let presets = dir.path().join("presets");
    let rt = Runtime::new().unwrap();
    let store = Arc::new(ParamStore::new(Cfg::default()));
    let server = AdminServer::start(&rt, APP.to_string(), path.clone(), store, presets).unwrap();
    Harness {
        _rt: rt,
        _server: server,
        path,
    }
}

fn connect(path: &std::path::Path) -> UnixStream {
    for _ in 0..100 {
        if let Ok(s) = UnixStream::connect(path) {
            s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            return s;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("admin socket never came up at {}", path.display());
}

fn rpc(reader: &mut impl BufRead, writer: &mut impl Write, req: &Request) -> Response {
    writer
        .write_all(serde_json::to_string(req).unwrap().as_bytes())
        .unwrap();
    writer.write_all(b"\n").unwrap();
    writer.flush().unwrap();
    read_line(reader)
}

fn read_line(reader: &mut impl BufRead) -> Response {
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    serde_json::from_str(&line).unwrap_or_else(|e| panic!("bad response {line:?}: {e}"))
}

fn err_code(r: &Response) -> Option<CubeErrno> {
    match &r.body {
        ResponseBody::Error { error } => Some(error.code),
        ResponseBody::Result { .. } => None,
    }
}

fn result_json(r: &Response) -> String {
    match &r.body {
        ResponseBody::Result { result } => serde_json::to_string(result).unwrap(),
        ResponseBody::Error { .. } => panic!("expected ok, got error"),
    }
}

#[test]
fn hello_describe_get_set_roundtrip() {
    let h = start();
    let stream = connect(&h.path);
    let mut writer = stream.try_clone().unwrap();
    let mut reader = BufReader::new(stream);

    assert!(
        rpc(
            &mut reader,
            &mut writer,
            &Request::Hello {
                id: 1,
                protocol_version: "1.1".into()
            }
        )
        .ok
    );
    assert!(
        rpc(
            &mut reader,
            &mut writer,
            &Request::Describe {
                id: 2,
                app: APP.into(),
                key: None
            }
        )
        .ok
    );

    // set then get round-trips the value.
    let set = rpc(
        &mut reader,
        &mut writer,
        &Request::Set {
            id: 3,
            app: APP.into(),
            key: "particles".into(),
            value: ParamValue::Int(500),
        },
    );
    assert!(set.ok, "set ok");
    let got = rpc(
        &mut reader,
        &mut writer,
        &Request::Get {
            id: 4,
            app: APP.into(),
            key: "particles".into(),
        },
    );
    assert!(got.ok);
    assert!(
        result_json(&got).contains("500"),
        "get reflects the set: {}",
        result_json(&got)
    );
}

#[test]
fn set_errors_map_to_cube_codes() {
    let h = start();
    let stream = connect(&h.path);
    let mut writer = stream.try_clone().unwrap();
    let mut reader = BufReader::new(stream);

    let mismatch = rpc(
        &mut reader,
        &mut writer,
        &Request::Set {
            id: 1,
            app: APP.into(),
            key: "particles".into(),
            value: ParamValue::Float(1.0),
        },
    );
    assert_eq!(err_code(&mismatch), Some(CubeErrno::ETYPE));

    let readonly = rpc(
        &mut reader,
        &mut writer,
        &Request::Set {
            id: 2,
            app: APP.into(),
            key: "build".into(),
            value: ParamValue::String("x".into()),
        },
    );
    assert_eq!(err_code(&readonly), Some(CubeErrno::EREADONLY));

    let unknown = rpc(
        &mut reader,
        &mut writer,
        &Request::Set {
            id: 3,
            app: APP.into(),
            key: "ghost".into(),
            value: ParamValue::Int(1),
        },
    );
    assert_eq!(err_code(&unknown), Some(CubeErrno::ENOKEY));
}

#[test]
fn subscribe_delivers_param_changed() {
    let h = start();

    // Subscriber connection.
    let sub = connect(&h.path);
    let mut sub_w = sub.try_clone().unwrap();
    let mut sub_r = BufReader::new(sub);
    assert!(
        rpc(
            &mut sub_r,
            &mut sub_w,
            &Request::Subscribe {
                id: 1,
                app: APP.into(),
                events: None,
                interval_ms: None,
                snapshot: None,
                max_events: None,
                timeout_ms: None,
            }
        )
        .ok
    );

    // A second connection makes a change.
    let setter = connect(&h.path);
    let mut set_w = setter.try_clone().unwrap();
    let mut set_r = BufReader::new(setter);
    assert!(
        rpc(
            &mut set_r,
            &mut set_w,
            &Request::Set {
                id: 1,
                app: APP.into(),
                key: "particles".into(),
                value: ParamValue::Int(777)
            }
        )
        .ok
    );

    // The subscriber receives a param.changed event line.
    let mut line = String::new();
    sub_r.read_line(&mut line).unwrap();
    let v: serde_json::Value =
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("bad event {line:?}: {e}"));
    assert_eq!(v["event"], "param.changed", "got {line}");
    assert!(
        line.contains("particles") && line.contains("777"),
        "event payload: {line}"
    );
}

#[test]
fn preset_save_list_load_delete() {
    let h = start();
    let stream = connect(&h.path);
    let mut writer = stream.try_clone().unwrap();
    let mut reader = BufReader::new(stream);

    assert!(
        rpc(
            &mut reader,
            &mut writer,
            &Request::PresetSave {
                id: 1,
                app: APP.into(),
                name: "p1".into()
            }
        )
        .ok
    );
    let listed = rpc(
        &mut reader,
        &mut writer,
        &Request::PresetList {
            id: 2,
            app: APP.into(),
        },
    );
    assert!(
        listed.ok && result_json(&listed).contains("p1"),
        "list has p1: {}",
        result_json(&listed)
    );

    assert!(
        rpc(
            &mut reader,
            &mut writer,
            &Request::PresetLoad {
                id: 3,
                app: APP.into(),
                name: "p1".into()
            }
        )
        .ok
    );
    assert!(
        rpc(
            &mut reader,
            &mut writer,
            &Request::PresetDelete {
                id: 4,
                app: APP.into(),
                name: "p1".into()
            }
        )
        .ok
    );

    let after = rpc(
        &mut reader,
        &mut writer,
        &Request::PresetList {
            id: 5,
            app: APP.into(),
        },
    );
    assert!(
        after.ok && !result_json(&after).contains("\"p1\""),
        "p1 gone after delete: {}",
        result_json(&after)
    );
}

#[test]
fn unknown_command_returns_eunknown() {
    let h = start();
    let stream = connect(&h.path);
    let mut writer = stream.try_clone().unwrap();
    let mut reader = BufReader::new(stream);

    // Raw line: valid JSON, unknown command — not a known Request variant.
    writer
        .write_all(b"{\"id\":99,\"cmd\":\"frobnicate\"}\n")
        .unwrap();
    writer.flush().unwrap();
    let resp = read_line(&mut reader);
    assert!(!resp.ok);
    assert_eq!(err_code(&resp), Some(CubeErrno::EUNKNOWN));
}
