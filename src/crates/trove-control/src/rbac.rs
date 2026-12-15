//! Core RBAC

use std::collections::HashSet;

/// Permission
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Permission(pub String);

/// Role
#[derive(Debug, Clone)]
pub struct Role {
    pub name: String,
    pub permissions: HashSet<Permission>,
}

impl Role {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            permissions: HashSet::new(),
        }
    }

    pub fn grant(&mut self, perm: Permission) {
        self.permissions.insert(perm);
    }

    pub fn has(&self, perm: &Permission) -> bool {
        self.permissions.contains(perm)
    }
}

/// RBAC manager
pub struct Rbac {
    pub roles: Vec<Role>,
}

impl Rbac {
    pub fn new() -> Self {
        Self { roles: Vec::new() }
    }

    pub fn add_role(&mut self, role: Role) {
        self.roles.push(role);
    }
}

impl Default for Rbac {
    fn default() -> Self {
        Self::new()
    }
}
