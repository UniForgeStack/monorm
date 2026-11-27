//! The admin app (and the auth app of `auth.prisma`) as a labelled app of a test project: `import "app:monorm-admin"` gives its models the identities `admin.<Name>`.
#![allow(dead_code)]
use monorm_core::dsl::{self, Installed};
use monorm_core::ir::SchemaIr;

pub const ADMIN: &str = "import \"app:monorm-admin\"\n";
pub const SHOP: &str = "import \"app:monorm-shop\"\n";
pub const ADMIN_AUTH: &str = "import \"app:monorm-admin\"\nimport \"app:monorm-auth\"\n";

pub fn compile(source: &str) -> Result<SchemaIr, String> {
    let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../apps/admin/schema.prisma");
    let auth = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/common/auth.prisma");
    let shop = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/common/shop.prisma");
    let installed = Installed::from([("monorm-admin".to_owned(), file), ("monorm-auth".to_owned(), auth), ("monorm-shop".to_owned(), shop)]);
    dsl::compile_project_with(source, None, &installed).map(|project| project.ir)
}
