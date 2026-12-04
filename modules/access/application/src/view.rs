use access_domain::Role;

/// A role as use cases return it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleView {
    pub name: String,
    pub description: String,
    pub grants: Vec<String>,
}

impl From<&Role> for RoleView {
    fn from(role: &Role) -> Self {
        Self {
            name: role.name().as_str().to_owned(),
            description: role.description().to_owned(),
            grants: role.grants().to_vec(),
        }
    }
}
