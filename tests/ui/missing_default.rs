use cubekit::Params;

#[derive(Clone, Debug, Params)]
#[params(schema_version = 1)]
pub struct Bad {
    #[param(min = 0, max = 10)]
    pub count: u32,
}

fn main() {}
