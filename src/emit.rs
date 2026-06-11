//! Metadata emission (cubekit-spec §9.4): `schema.toml`, `manifest.toml`, and the
//! systemd network drop-in are generated FROM the app's `#[derive(Params)]` schema
//! and its `AppInfo`, never hand-maintained. The `#[cubekit::main]` macro invokes
//! these via the `--cubekit-emit-*` flags before constructing any backend/runtime.
//!
//! Deviation (cubekit-spec §9.4 "agree by construction"): `cube-config`'s manifest
//! structs derive only `Deserialize`, so we serialize the TOML here by building a
//! `toml::Table` and pretty-printing it rather than round-tripping through
//! `cube-config` types. The output is verified to parse back via `cube-config`'s
//! loaders (the contract). `// TODO(core-serialize)`: delete this once the core
//! structs derive `Serialize`.

use cube_config::ParamType;
use cube_proto::ParamValue;
use toml::value::{Table, Value};

use crate::app::{AppInfo, Category, Input, Requires, Sensor};
use crate::params::Params;

/// The cubekit SDK version range emitted into `[requires] cubekit`. We emit the
/// crate's `MAJOR.MINOR`, which `VersionReq::parse` accepts as a caret-style
/// requirement (e.g. `"0.1"`).
fn cubekit_version_req() -> String {
    let full = env!("CARGO_PKG_VERSION");
    let mut parts = full.split('.');
    let major = parts.next().unwrap_or("0");
    let minor = parts.next().unwrap_or("0");
    format!("{major}.{minor}")
}

/// Lowercase manifest token for an [`Input`] (`[requires] inputs`).
fn input_token(input: Input) -> &'static str {
    match input {
        Input::Joystick => "joystick",
    }
}

/// Lowercase manifest token for a [`Sensor`] (`[requires] sensors`).
fn sensor_token(sensor: Sensor) -> &'static str {
    match sensor {
        Sensor::Imu => "imu",
    }
}

/// Lowercase manifest token for a [`Category`] (`[app] category`).
///
/// Kept only for completeness — the manifest loader's `[app]` table has no
/// `category` field (it is cubekit-side metadata), so this is **not** emitted.
#[allow(dead_code)]
fn category_token(category: Category) -> &'static str {
    match category {
        Category::Animation => "visualizer",
        Category::Game => "game",
        Category::Info => "utility",
    }
}

/// Lowercase TOML token for a schema [`ParamType`] (`[params.<key>] type`).
fn param_type_token(ty: ParamType) -> &'static str {
    match ty {
        ParamType::Bool => "bool",
        ParamType::Int => "int",
        ParamType::Float => "float",
        ParamType::String => "string",
        ParamType::Enum => "enum",
        ParamType::Color => "color",
        ParamType::Vec2 => "vec2",
        ParamType::Vec3 => "vec3",
    }
}

/// Map a [`ParamValue`] to a TOML scalar for the schema's `default`/`min`/`max`/
/// `step` fields. Int→integer, Float→float, Bool→bool, String/Enum→string,
/// Color→hex string, Vec2/Vec3→`{ x, y[, z] }` tables.
fn param_value_to_toml(v: &ParamValue) -> Value {
    match v {
        ParamValue::Bool(b) => Value::Boolean(*b),
        ParamValue::Int(i) => Value::Integer(*i),
        ParamValue::Float(f) => Value::Float(*f),
        ParamValue::String(s) | ParamValue::Enum(s) => Value::String(s.clone()),
        ParamValue::Color(c) => {
            // `Color` has no `Display`, but its `Serialize` emits the `#RRGGBB`
            // hex form the schema loader parses back.
            Value::try_from(c).expect("Color serializes to a TOML string")
        }
        ParamValue::Vec2(p) => {
            let mut t = Table::new();
            t.insert("x".into(), Value::Float(f64::from(p.x)));
            t.insert("y".into(), Value::Float(f64::from(p.y)));
            Value::Table(t)
        }
        ParamValue::Vec3(p) => {
            let mut t = Table::new();
            t.insert("x".into(), Value::Float(f64::from(p.x)));
            t.insert("y".into(), Value::Float(f64::from(p.y)));
            t.insert("z".into(), Value::Float(f64::from(p.z)));
            Value::Table(t)
        }
    }
}

/// Emit `schema.toml` for `P` under `app` (the SDS §5.4 schema), parseable by
/// `cube_config::load_schema`.
#[must_use]
pub fn emit_schema<P: Params>(app: &str) -> String {
    let schema = P::schema(app);

    let mut root = Table::new();
    root.insert(
        "schema_version".into(),
        Value::Integer(i64::from(schema.schema_version)),
    );

    let mut params_tbl = Table::new();
    for (key, def) in &schema.params {
        let mut t = Table::new();
        t.insert("key".into(), Value::String(def.key.clone()));
        t.insert("type".into(), Value::String(param_type_token(def.ty).into()));
        t.insert("default".into(), param_value_to_toml(&def.default));

        if let Some(min) = &def.min {
            t.insert("min".into(), param_value_to_toml(min));
        }
        if let Some(max) = &def.max {
            t.insert("max".into(), param_value_to_toml(max));
        }
        if let Some(step) = &def.step {
            t.insert("step".into(), param_value_to_toml(step));
        }
        if let Some(unit) = &def.unit {
            t.insert("unit".into(), Value::String(unit.clone()));
        }

        t.insert("required".into(), Value::Boolean(def.required));
        t.insert("readonly".into(), Value::Boolean(def.readonly));
        t.insert("shareable".into(), Value::Boolean(def.shareable));

        if let Some(values) = &def.enum_values {
            let arr = values.iter().map(|s| Value::String(s.clone())).collect();
            t.insert("values".into(), Value::Array(arr));
        }

        // UI metadata lives in a nested `ui` table (matching `RawParamDef::ui`).
        let mut ui = Table::new();
        if let Some(group) = &def.ui.group {
            ui.insert("group".into(), Value::String(group.clone()));
        }
        if let Some(label) = &def.ui.label {
            ui.insert("label".into(), Value::String(label.clone()));
        }
        if let Some(description) = &def.ui.description {
            ui.insert("description".into(), Value::String(description.clone()));
        }
        if !ui.is_empty() {
            t.insert("ui".into(), Value::Table(ui));
        }

        params_tbl.insert(key.clone(), Value::Table(t));
    }
    root.insert("params".into(), Value::Table(params_tbl));

    toml::to_string_pretty(&Value::Table(root))
        .expect("emitted schema is a valid toml::Table")
}

/// Emit `manifest.toml` from `info` (cubekit fills `[requires] cubekit` with its
/// SDK version), parseable by `cube_config::load_manifest`.
#[must_use]
pub fn emit_manifest(info: &AppInfo) -> String {
    let mut root = Table::new();

    // [app] — note: NO `category` field; category is cubekit-side metadata, not a
    // manifest field. The loader requires `category`, however, so emit it.
    let mut app = Table::new();
    app.insert("name".into(), Value::String(info.name.into()));
    app.insert("display_name".into(), Value::String(info.display_name.into()));
    app.insert("version".into(), Value::String(info.version.into()));
    app.insert(
        "category".into(),
        Value::String(category_token(info.category).into()),
    );
    root.insert("app".into(), Value::Table(app));

    // [requires] — exactly one of libcube/cubekit; cubekit fills `cubekit`.
    let Requires { inputs, sensors, network } = info.requires;
    let mut requires = Table::new();
    requires.insert("cubekit".into(), Value::String(cubekit_version_req()));
    requires.insert(
        "inputs".into(),
        Value::Array(
            inputs
                .iter()
                .map(|i| Value::String(input_token(*i).into()))
                .collect(),
        ),
    );
    requires.insert(
        "sensors".into(),
        Value::Array(
            sensors
                .iter()
                .map(|s| Value::String(sensor_token(*s).into()))
                .collect(),
        ),
    );
    requires.insert("network".into(), Value::Boolean(network));
    root.insert("requires".into(), Value::Table(requires));

    // [power]
    let mut power = Table::new();
    power.insert("idle_blank".into(), Value::Boolean(info.idle_blank));
    root.insert("power".into(), Value::Table(power));

    toml::to_string_pretty(&Value::Table(root))
        .expect("emitted manifest is a valid toml::Table")
}

/// The content of the systemd network drop-in (`50-network.conf`) for an app that
/// declares `[requires] network = true`.
const NETWORK_DROPIN: &str = "\
[Service]
# Generated by cubekit (do not edit). Grants outbound network for an app that
# declares [requires] network = true (cubekit-spec §9.4, SDS v6 §3).
IPAddressDeny=
IPAddressAllow=any
RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6
";

/// Emit the systemd network drop-in (`50-network.conf`) content when
/// `info.requires.network`, else `None` (cubekit-spec §9.4, SDS v6 §3).
#[must_use]
pub fn emit_network_dropin(info: &AppInfo) -> Option<String> {
    info.requires.network.then(|| NETWORK_DROPIN.to_owned())
}

/// If a `--cubekit-emit-{schema,manifest,systemd}` flag is present in the process
/// args, print the corresponding artifact to stdout and return `true` (the caller
/// must exit before constructing any backend). Otherwise return `false`.
///
/// This is the §9.4 ordering guarantee: emission happens before any backend,
/// runtime, or app construction.
#[must_use]
pub fn run_emit_if_requested<P: Params>(info: &AppInfo) -> bool {
    for arg in std::env::args() {
        match arg.as_str() {
            "--cubekit-emit-schema" => {
                print!("{}", emit_schema::<P>(info.name));
                return true;
            }
            "--cubekit-emit-manifest" => {
                print!("{}", emit_manifest(info));
                return true;
            }
            "--cubekit-emit-systemd" => {
                // No drop-in is emitted for an app that doesn't need network;
                // print nothing but still treat the flag as handled.
                if let Some(content) = emit_network_dropin(info) {
                    print!("{content}");
                }
                return true;
            }
            _ => {}
        }
    }
    false
}
