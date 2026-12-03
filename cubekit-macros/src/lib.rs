//! Proc-macros for cubekit.
//!
//! - `#[cubekit::main]` turns `fn main` into the app entry point: it answers the
//!   `--cubekit-emit-{schema,manifest,systemd}` metadata flags, then selects a
//!   backend and runs the app.
//! - `#[derive(ParamEnum)]` turns a fieldless enum into a schema `enum`
//!   parameter (variants, round-trip, `Default` = first variant).
//! - `#[derive(Params)]` turns a struct annotated with `#[params(...)]` /
//!   per-field `#[param(...)]` into a [`cubekit::params::Params`] impl plus a
//!   `Default` built from the declared defaults.
//!
//! Apps use these through the `cubekit` re-exports, not by depending on this
//! crate directly.

use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use quote::quote;
use syn::{
    Data, DeriveInput, Expr, Fields, Ident, ItemFn, LitInt, LitStr, Path, Token, Type,
    parse::{Parse, ParseStream},
    parse_macro_input,
    spanned::Spanned,
};

// ─────────────────────────────────────────────────────────────────────────────
// #[cubekit::main(app = Type)]
// ─────────────────────────────────────────────────────────────────────────────

/// The attribute argument: `app = SomeType`.
struct MainArgs {
    app: Path,
}

impl Parse for MainArgs {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let key: Ident = input.parse()?;
        if key != "app" {
            return Err(syn::Error::new(key.span(), "expected `app = <Type>`"));
        }
        let _eq: Token![=] = input.parse()?;
        let app: Path = input.parse()?;
        Ok(MainArgs { app })
    }
}

/// Generate `fn main()` for a cubekit app from a `const fn info() -> AppInfo`.
///
/// Usage: `#[cubekit::main(app = MyApp)]` on `const fn info() -> cubekit::AppInfo`.
///
/// The `info` fn MUST be `const`: the expansion evaluates it in const context
/// (`const _CUBEKIT_INFO: AppInfo = info();`), so a non-`const` `info` fails to
/// compile. Emission (`--cubekit-emit-*`) is handled before `run_app`, so those
/// flags exit before any backend/runtime/app construction (the §9.4 ordering
/// guarantee).
#[proc_macro_attribute]
pub fn main(attr: TokenStream, item: TokenStream) -> TokenStream {
    let args = parse_macro_input!(attr as MainArgs);
    let info_fn = parse_macro_input!(item as ItemFn);
    expand_main(&args, &info_fn).into()
}

fn expand_main(args: &MainArgs, info_fn: &ItemFn) -> TokenStream2 {
    let app = &args.app;
    let info_ident = &info_fn.sig.ident;

    quote! {
        // Keep the original `info` function in the output.
        #info_fn

        // Force `info` to be evaluable in const context: a non-`const fn info`
        // makes this line a compile error (the §11 const-ness requirement).
        const _CUBEKIT_INFO: ::cubekit::AppInfo = #info_ident();

        fn main() {
            let info = #info_ident();
            if ::cubekit::emit::run_emit_if_requested::<
                <#app as ::cubekit::App>::Params,
            >(&info)
            {
                return;
            }
            if let Err(e) = ::cubekit::run_app::<#app>(info) {
                eprintln!("{e:?}");
                ::std::process::exit(1);
            }
        }
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// ParamEnum
// ─────────────────────────────────────────────────────────────────────────────

/// Derive `cubekit::params::ParamEnum` (and `Default`) for a fieldless enum.
#[proc_macro_derive(ParamEnum)]
pub fn derive_param_enum(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    expand_param_enum(&input)
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

fn expand_param_enum(input: &DeriveInput) -> syn::Result<TokenStream2> {
    let name = &input.ident;

    let Data::Enum(data) = &input.data else {
        return Err(syn::Error::new(
            input.span(),
            "ParamEnum can only be derived for fieldless enums",
        ));
    };

    if data.variants.is_empty() {
        return Err(syn::Error::new(
            input.span(),
            "ParamEnum requires at least one variant",
        ));
    }

    let mut idents = Vec::new();
    let mut names = Vec::new();
    for v in &data.variants {
        if !matches!(v.fields, Fields::Unit) {
            return Err(syn::Error::new(
                v.span(),
                "ParamEnum can only be derived for fieldless enums (no variant data)",
            ));
        }
        idents.push(v.ident.clone());
        names.push(v.ident.to_string());
    }

    let first = &idents[0];
    let (impl_g, ty_g, where_g) = input.generics.split_for_impl();

    Ok(quote! {
        impl #impl_g ::core::default::Default for #name #ty_g #where_g {
            fn default() -> Self {
                #name::#first
            }
        }

        impl #impl_g ::cubekit::params::ParamEnum for #name #ty_g #where_g {
            fn variants() -> &'static [&'static str] {
                &[ #( #names ),* ]
            }

            fn as_param_str(self) -> &'static str {
                match self {
                    #( #name::#idents => #names, )*
                }
            }

            fn from_param_str(s: &str) -> ::core::option::Option<Self> {
                match s {
                    #( #names => ::core::option::Option::Some(#name::#idents), )*
                    _ => ::core::option::Option::None,
                }
            }
        }
    })
}

// ─────────────────────────────────────────────────────────────────────────────
// Params
// ─────────────────────────────────────────────────────────────────────────────

/// The kind of a parameter field, used to pick the `ParamType`/`ParamValue`
/// mapping and the conversion code.
#[derive(Clone, Copy, PartialEq, Eq)]
enum FieldKind {
    Bool,
    Int,
    Float32,
    Float64,
    Str,
    Enum,
    Color,
    Vec2,
    Vec3,
}

struct FieldInfo {
    ident: Ident,
    ty: Type,
    kind: FieldKind,
    default: Expr,
    min: Option<Expr>,
    max: Option<Expr>,
    step: Option<Expr>,
    unit: Option<LitStr>,
    group: Option<LitStr>,
    label: Option<LitStr>,
    description: Option<String>,
    shareable: bool,
    readonly: bool,
    required: bool,
}

/// Derive `cubekit::params::Params` (and `Default`) for a struct.
#[proc_macro_derive(Params, attributes(params, param))]
pub fn derive_params(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    expand_params(&input)
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

fn expand_params(input: &DeriveInput) -> syn::Result<TokenStream2> {
    let name = &input.ident;

    let Data::Struct(data) = &input.data else {
        return Err(syn::Error::new(
            input.span(),
            "Params can only be derived for structs with named fields",
        ));
    };

    let Fields::Named(named) = &data.fields else {
        return Err(syn::Error::new(
            input.span(),
            "Params can only be derived for structs with named fields",
        ));
    };

    let schema_version = parse_schema_version(input)?;

    let mut fields = Vec::new();
    for field in &named.named {
        fields.push(parse_field(field)?);
    }

    let default_impl = gen_default(name, &fields);
    let params_impl = gen_params(name, schema_version, &fields);

    Ok(quote! {
        #default_impl
        #params_impl
    })
}

fn parse_schema_version(input: &DeriveInput) -> syn::Result<u32> {
    let mut version: Option<u32> = None;
    for attr in &input.attrs {
        if !attr.path().is_ident("params") {
            continue;
        }
        attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("schema_version") {
                let value = meta.value()?;
                let lit: LitInt = value.parse()?;
                version = Some(lit.base10_parse()?);
                Ok(())
            } else {
                Err(meta.error("unknown `params` attribute key (expected `schema_version`)"))
            }
        })?;
    }
    version.ok_or_else(|| {
        syn::Error::new(
            input.span(),
            "missing `#[params(schema_version = N)]` on the struct",
        )
    })
}

fn field_kind(ty: &Type) -> Option<FieldKind> {
    let Type::Path(tp) = ty else {
        return None;
    };
    let seg = tp.path.segments.last()?;
    let name = seg.ident.to_string();
    Some(match name.as_str() {
        "bool" => FieldKind::Bool,
        "i8" | "i16" | "i32" | "i64" | "isize" | "u8" | "u16" | "u32" | "u64" | "usize" => {
            FieldKind::Int
        }
        "f32" => FieldKind::Float32,
        "f64" => FieldKind::Float64,
        "String" => FieldKind::Str,
        "Color" => FieldKind::Color,
        "Vec2" => FieldKind::Vec2,
        "Vec3" => FieldKind::Vec3,
        // Anything else with a single path segment is treated as a ParamEnum
        // type. Known unsupported containers (Vec, Option, etc.) are rejected.
        "Vec" | "Option" | "Box" | "HashMap" | "BTreeMap" | "HashSet" => return None,
        _ => FieldKind::Enum,
    })
}

#[allow(clippy::too_many_lines)]
fn parse_field(field: &syn::Field) -> syn::Result<FieldInfo> {
    let ident = field
        .ident
        .clone()
        .ok_or_else(|| syn::Error::new(field.span(), "Params fields must be named"))?;

    let kind = field_kind(&field.ty).ok_or_else(|| {
        syn::Error::new(
            field.ty.span(),
            "unsupported parameter field type: expected bool, an integer, f32/f64, \
             String, a #[derive(ParamEnum)] type, or cube_proto::Color/Vec2/Vec3",
        )
    })?;

    let mut default: Option<Expr> = None;
    let mut min: Option<Expr> = None;
    let mut max: Option<Expr> = None;
    let mut step: Option<Expr> = None;
    let mut unit: Option<LitStr> = None;
    let mut group: Option<LitStr> = None;
    let mut label: Option<LitStr> = None;
    let mut shareable = false;
    let mut readonly = false;
    let mut required = true;

    for attr in &field.attrs {
        if !attr.path().is_ident("param") {
            continue;
        }
        attr.parse_nested_meta(|meta| {
            let path = &meta.path;
            if path.is_ident("default") {
                default = Some(meta.value()?.parse()?);
            } else if path.is_ident("min") {
                min = Some(meta.value()?.parse()?);
            } else if path.is_ident("max") {
                max = Some(meta.value()?.parse()?);
            } else if path.is_ident("step") {
                step = Some(meta.value()?.parse()?);
            } else if path.is_ident("unit") {
                unit = Some(meta.value()?.parse()?);
            } else if path.is_ident("group") {
                group = Some(meta.value()?.parse()?);
            } else if path.is_ident("label") {
                label = Some(meta.value()?.parse()?);
            } else if path.is_ident("shareable") {
                shareable = true;
            } else if path.is_ident("readonly") {
                readonly = true;
            } else if path.is_ident("required") {
                required = true;
            } else {
                return Err(meta.error("unknown `param` attribute key"));
            }
            Ok(())
        })?;
    }

    let default = default.ok_or_else(|| {
        syn::Error::new(
            field.span(),
            format!("field `{ident}` is missing the required `default` in #[param(default = ...)]"),
        )
    })?;

    let description = doc_comment(&field.attrs);

    Ok(FieldInfo {
        ident,
        ty: field.ty.clone(),
        kind,
        default,
        min,
        max,
        step,
        unit,
        group,
        label,
        description,
        shareable,
        readonly,
        required,
    })
}

/// Extract and trim the field's doc comment (`///`) into a single string.
fn doc_comment(attrs: &[syn::Attribute]) -> Option<String> {
    let mut lines = Vec::new();
    for attr in attrs {
        if !attr.path().is_ident("doc") {
            continue;
        }
        if let syn::Meta::NameValue(nv) = &attr.meta
            && let Expr::Lit(expr_lit) = &nv.value
            && let syn::Lit::Str(s) = &expr_lit.lit
        {
            lines.push(s.value().trim().to_string());
        }
    }
    if lines.is_empty() {
        None
    } else {
        Some(lines.join(" ").trim().to_string())
    }
}

// ── codegen: Default ──────────────────────────────────────────────────────────

fn gen_default(name: &Ident, fields: &[FieldInfo]) -> TokenStream2 {
    let assigns = fields.iter().map(|f| {
        let ident = &f.ident;
        let default = &f.default;
        // String defaults are typically written as `"..."` (`&str`); coerce.
        if f.kind == FieldKind::Str {
            quote! { #ident: ::std::string::ToString::to_string(&(#default)) }
        } else {
            quote! { #ident: #default }
        }
    });
    quote! {
        impl ::core::default::Default for #name {
            fn default() -> Self {
                Self {
                    #( #assigns ),*
                }
            }
        }
    }
}

// ── codegen: ParamValue construction / extraction per field ────────────────────

/// `ParamType::X` path for a field kind.
fn param_type_tokens(kind: FieldKind) -> TokenStream2 {
    match kind {
        FieldKind::Bool => quote! { ::cubekit::__private::cube_config::ParamType::Bool },
        FieldKind::Int => quote! { ::cubekit::__private::cube_config::ParamType::Int },
        FieldKind::Float32 | FieldKind::Float64 => {
            quote! { ::cubekit::__private::cube_config::ParamType::Float }
        }
        FieldKind::Str => quote! { ::cubekit::__private::cube_config::ParamType::String },
        FieldKind::Enum => quote! { ::cubekit::__private::cube_config::ParamType::Enum },
        FieldKind::Color => quote! { ::cubekit::__private::cube_config::ParamType::Color },
        FieldKind::Vec2 => quote! { ::cubekit::__private::cube_config::ParamType::Vec2 },
        FieldKind::Vec3 => quote! { ::cubekit::__private::cube_config::ParamType::Vec3 },
    }
}

/// Wrap a Rust expression `expr` (of the field's type) into the matching
/// `ParamValue` variant.
fn to_param_value(kind: FieldKind, expr: &TokenStream2) -> TokenStream2 {
    match kind {
        FieldKind::Bool => quote! { ::cubekit::__private::cube_proto::ParamValue::Bool(#expr) },
        FieldKind::Int => {
            // `i64::from` only exists for i8/i16/i32 (and u8/u16/u32), so it
            // fails to compile for u64/usize/isize. `i64::try_from` is defined
            // for every integer type the macro accepts; it can only fail on a
            // genuinely out-of-i64-range runtime value, which we surface as an
            // explicit panic.
            quote! {
                ::cubekit::__private::cube_proto::ParamValue::Int(
                    i64::try_from(#expr)
                        .expect("integer parameter value out of i64 range")
                )
            }
        }
        FieldKind::Float32 => {
            quote! { ::cubekit::__private::cube_proto::ParamValue::Float(f64::from(#expr)) }
        }
        FieldKind::Float64 => quote! { ::cubekit::__private::cube_proto::ParamValue::Float(#expr) },
        FieldKind::Str => {
            quote! { ::cubekit::__private::cube_proto::ParamValue::String((#expr).clone()) }
        }
        FieldKind::Enum => {
            quote! {
                ::cubekit::__private::cube_proto::ParamValue::Enum(
                    ::cubekit::params::ParamEnum::as_param_str(#expr).to_string()
                )
            }
        }
        FieldKind::Color => quote! { ::cubekit::__private::cube_proto::ParamValue::Color(#expr) },
        FieldKind::Vec2 => quote! { ::cubekit::__private::cube_proto::ParamValue::Vec2(#expr) },
        FieldKind::Vec3 => quote! { ::cubekit::__private::cube_proto::ParamValue::Vec3(#expr) },
    }
}

/// Build a `ParamValue` from a numeric literal-or-const `expr`, used for
/// min/max/step/default in the schema.
fn schema_scalar(kind: FieldKind, expr: &Expr) -> TokenStream2 {
    let expr_ts = quote! { #expr };
    match kind {
        // `i64::try_from` (not `i64::from`) so wide integer types
        // (u64/usize/isize) compile; the schema default/min/max/step exprs are
        // const-ish literals well within i64 range in practice.
        FieldKind::Int => quote! {
            ::cubekit::__private::cube_proto::ParamValue::Int(
                i64::try_from(#expr_ts).expect("integer parameter value out of i64 range")
            )
        },
        FieldKind::Float32 => {
            quote! { ::cubekit::__private::cube_proto::ParamValue::Float(f64::from(#expr_ts as f32)) }
        }
        FieldKind::Float64 => {
            quote! { ::cubekit::__private::cube_proto::ParamValue::Float(#expr_ts as f64) }
        }
        // String literal defaults (`"..."`) are `&str`; coerce to `String`.
        FieldKind::Str => quote! {
            ::cubekit::__private::cube_proto::ParamValue::String(::std::string::ToString::to_string(&(#expr_ts)))
        },
        // Other non-numeric kinds use their own default expression directly.
        _ => to_param_value(kind, &expr_ts),
    }
}

// ── codegen: Params impl ──────────────────────────────────────────────────────

#[allow(clippy::too_many_lines)]
fn gen_params(name: &Ident, schema_version: u32, fields: &[FieldInfo]) -> TokenStream2 {
    let keys: Vec<String> = fields.iter().map(|f| f.ident.to_string()).collect();

    // schema() ParamDef construction per field.
    let param_defs = fields.iter().map(|f| {
        let key = f.ident.to_string();
        let ty = param_type_tokens(f.kind);
        let default = schema_scalar(f.kind, &f.default);

        let min = opt_scalar(f.kind, f.min.as_ref());
        let max = opt_scalar(f.kind, f.max.as_ref());
        let step = opt_scalar(f.kind, f.step.as_ref());

        let unit = opt_str(f.unit.as_ref());
        let group = opt_str(f.group.as_ref());
        let label = opt_str(f.label.as_ref());
        let description = opt_string(f.description.as_ref());

        let required = f.required;
        let readonly = f.readonly;
        let shareable = f.shareable;

        let enum_values = if f.kind == FieldKind::Enum {
            let fty = &f.ty;
            quote! {
                ::core::option::Option::Some(
                    <#fty as ::cubekit::params::ParamEnum>::variants()
                        .iter()
                        .map(|s| (*s).to_string())
                        .collect::<::std::vec::Vec<String>>()
                )
            }
        } else {
            quote! { ::core::option::Option::None }
        };

        quote! {
            params.insert(
                #key.to_string(),
                ::cubekit::__private::cube_config::ParamDef {
                    key: #key.to_string(),
                    ty: #ty,
                    default: #default,
                    min: #min,
                    max: #max,
                    step: #step,
                    unit: #unit,
                    required: #required,
                    readonly: #readonly,
                    shareable: #shareable,
                    enum_values: #enum_values,
                    ui: ::cubekit::__private::cube_config::UiMeta {
                        group: #group,
                        label: #label,
                        description: #description,
                    },
                },
            );
        }
    });

    // get() arms.
    let get_arms = fields.iter().map(|f| {
        let key = f.ident.to_string();
        let ident = &f.ident;
        let access = quote! { self.#ident };
        let value = to_param_value(f.kind, &access);
        quote! { #key => ::core::option::Option::Some(#value), }
    });

    // all() entries.
    let all_entries = fields.iter().map(|f| {
        let key = f.ident.to_string();
        let ident = &f.ident;
        let access = quote! { self.#ident };
        let value = to_param_value(f.kind, &access);
        quote! { (#key, #value) }
    });

    // set() arms.
    let set_arms = fields.iter().map(set_arm);

    let keys_lit = keys.iter().map(|k| quote! { #k });

    quote! {
        impl ::cubekit::params::Params for #name {
            fn schema_version(&self) -> u32 {
                #schema_version
            }

            fn schema(&self, app: &str) -> ::cubekit::__private::cube_config::Schema {
                let mut params: ::cubekit::__private::IndexMap<String, ::cubekit::__private::cube_config::ParamDef> =
                    ::cubekit::__private::IndexMap::new();
                #( #param_defs )*
                ::cubekit::__private::cube_config::Schema {
                    app: app.to_string(),
                    schema_version: #schema_version,
                    params,
                    gamepad: ::core::default::Default::default(),
                }
            }

            fn keys(&self) -> ::std::vec::Vec<&str> {
                ::std::vec![ #( #keys_lit ),* ]
            }

            fn get(&self, key: &str) -> ::core::option::Option<::cubekit::__private::cube_proto::ParamValue> {
                match key {
                    #( #get_arms )*
                    _ => ::core::option::Option::None,
                }
            }

            fn all(&self) -> ::std::vec::Vec<(&str, ::cubekit::__private::cube_proto::ParamValue)> {
                ::std::vec![ #( #all_entries ),* ]
            }

            fn set(
                &mut self,
                key: &str,
                value: ::cubekit::__private::cube_proto::ParamValue,
            ) -> ::core::result::Result<(), ::cubekit::params::ParamError> {
                match key {
                    #( #set_arms )*
                    _ => ::core::result::Result::Err(
                        ::cubekit::params::ParamError::UnknownKey(key.to_string())
                    ),
                }
            }
        }
    }
}

fn opt_scalar(kind: FieldKind, expr: Option<&Expr>) -> TokenStream2 {
    if let Some(e) = expr {
        let v = schema_scalar(kind, e);
        quote! { ::core::option::Option::Some(#v) }
    } else {
        quote! { ::core::option::Option::None }
    }
}

fn opt_str(lit: Option<&LitStr>) -> TokenStream2 {
    if let Some(s) = lit {
        quote! { ::core::option::Option::Some(#s.to_string()) }
    } else {
        quote! { ::core::option::Option::None }
    }
}

fn opt_string(s: Option<&String>) -> TokenStream2 {
    if let Some(s) = s {
        quote! { ::core::option::Option::Some(#s.to_string()) }
    } else {
        quote! { ::core::option::Option::None }
    }
}

/// Generate the `set()` match arm for one field.
#[allow(clippy::too_many_lines)]
fn set_arm(f: &FieldInfo) -> TokenStream2 {
    let key = f.ident.to_string();
    let ident = &f.ident;
    let ty = &f.ty;

    // Read-only is checked before type, per the contract. A read-only field
    // rejects unconditionally, so its assignment body is never emitted.
    if f.readonly {
        return quote! {
            #key => {
                ::core::result::Result::Err(
                    ::cubekit::params::ParamError::ReadOnly(#key.to_string())
                )
            }
        };
    }

    let body = match f.kind {
        FieldKind::Bool => quote! {
            match value {
                ::cubekit::__private::cube_proto::ParamValue::Bool(b) => { self.#ident = b; }
                _ => return type_mismatch(#key),
            }
        },
        FieldKind::Int => {
            let clamp = clamp_int(f);
            quote! {
                match value {
                    ::cubekit::__private::cube_proto::ParamValue::Int(v) => {
                        let v = #clamp;
                        self.#ident = v as #ty;
                    }
                    _ => return type_mismatch(#key),
                }
            }
        }
        FieldKind::Float32 => {
            let clamp = clamp_float(f);
            quote! {
                match value {
                    ::cubekit::__private::cube_proto::ParamValue::Float(v) => {
                        let v = #clamp;
                        self.#ident = v as f32;
                    }
                    _ => return type_mismatch(#key),
                }
            }
        }
        FieldKind::Float64 => {
            let clamp = clamp_float(f);
            quote! {
                match value {
                    ::cubekit::__private::cube_proto::ParamValue::Float(v) => {
                        let v = #clamp;
                        self.#ident = v;
                    }
                    _ => return type_mismatch(#key),
                }
            }
        }
        FieldKind::Str => quote! {
            match value {
                ::cubekit::__private::cube_proto::ParamValue::String(s) => { self.#ident = s; }
                _ => return type_mismatch(#key),
            }
        },
        FieldKind::Enum => quote! {
            match value {
                ::cubekit::__private::cube_proto::ParamValue::Enum(s) => {
                    match <#ty as ::cubekit::params::ParamEnum>::from_param_str(&s) {
                        ::core::option::Option::Some(v) => { self.#ident = v; }
                        ::core::option::Option::None => {
                            return ::core::result::Result::Err(
                                ::cubekit::params::ParamError::BadEnum {
                                    key: #key.to_string(),
                                    value: s,
                                }
                            );
                        }
                    }
                }
                _ => return type_mismatch(#key),
            }
        },
        FieldKind::Color => quote! {
            match value {
                ::cubekit::__private::cube_proto::ParamValue::Color(c) => { self.#ident = c; }
                _ => return type_mismatch(#key),
            }
        },
        FieldKind::Vec2 => quote! {
            match value {
                ::cubekit::__private::cube_proto::ParamValue::Vec2(v) => { self.#ident = v; }
                _ => return type_mismatch(#key),
            }
        },
        FieldKind::Vec3 => quote! {
            match value {
                ::cubekit::__private::cube_proto::ParamValue::Vec3(v) => { self.#ident = v; }
                _ => return type_mismatch(#key),
            }
        },
    };

    quote! {
        #key => {
            // A local helper keeps the per-arm code small.
            #[allow(clippy::unnecessary_wraps)]
            fn type_mismatch(key: &str) -> ::core::result::Result<(), ::cubekit::params::ParamError> {
                ::core::result::Result::Err(
                    ::cubekit::params::ParamError::TypeMismatch { key: key.to_string() }
                )
            }
            #body
            ::core::result::Result::Ok(())
        }
    }
}

/// Clamp an `i64` value `v` to `[min, max]` when present, yielding an `i64`.
fn clamp_int(f: &FieldInfo) -> TokenStream2 {
    let lo = f.min.as_ref().map(|e| {
        let e = lit_int_expr(e);
        quote! { let v = if v < (#e) as i64 { (#e) as i64 } else { v }; }
    });
    let hi = f.max.as_ref().map(|e| {
        let e = lit_int_expr(e);
        quote! { let v = if v > (#e) as i64 { (#e) as i64 } else { v }; }
    });
    quote! {
        {
            #lo
            #hi
            v
        }
    }
}

/// Clamp an `f64` value `v` to `[min, max]` when present, yielding an `f64`.
fn clamp_float(f: &FieldInfo) -> TokenStream2 {
    let lo = f.min.as_ref().map(|e| {
        quote! { let v = if v < (#e) as f64 { (#e) as f64 } else { v }; }
    });
    let hi = f.max.as_ref().map(|e| {
        quote! { let v = if v > (#e) as f64 { (#e) as f64 } else { v }; }
    });
    quote! {
        {
            #lo
            #hi
            v
        }
    }
}

/// Strip a trailing-typed integer/float literal down to a plain numeric
/// expression so it can be cast with `as i64` / `as f64` in generated code.
/// For non-literal expressions, returns the expression unchanged.
fn lit_int_expr(e: &Expr) -> TokenStream2 {
    if let Expr::Lit(lit) = e {
        if let syn::Lit::Int(i) = &lit.lit
            && let Ok(v) = i.base10_parse::<i64>()
        {
            return quote! { #v };
        }
        if let syn::Lit::Float(fl) = &lit.lit
            && let Ok(v) = fl.base10_parse::<f64>()
        {
            return quote! { #v };
        }
    }
    quote! { #e }
}
