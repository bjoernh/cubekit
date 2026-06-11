//! `#[cubekit::main]` requires `info` to be a `const fn`: the expansion evaluates
//! it in const context, so a non-`const` `info` must fail to compile.

#[derive(Clone, Debug, cubekit::Params)]
#[params(schema_version = 1)]
struct Cfg {
    #[param(default = 1)]
    n: u32,
}

struct Foo;

impl cubekit::App for Foo {
    type Params = Cfg;

    fn init(_ctx: &mut cubekit::Ctx<Self::Params>) -> anyhow::Result<Self> {
        Ok(Foo)
    }

    fn frame(&mut self, _f: &mut cubekit::Frame<Self::Params>) {}
}

// NON-const `info` — this must fail to compile.
#[cubekit::main(app = Foo)]
fn info() -> cubekit::AppInfo {
    cubekit::AppInfo::defaults()
}
