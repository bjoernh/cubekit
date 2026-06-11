use cubekit::Params;

#[derive(Clone, Debug, Params)]
#[params(schema_version = 1)]
pub struct Bad {
    #[param(default = vec![])]
    pub items: Vec<u8>,
}

fn main() {}
