//! Control plane with PostgreSQL authority
//! Implements F031: Define schema, migrations, cluster UUID and revision checks

pub mod schema;
pub mod migrations;
pub mod authority;
pub mod reconciliation;
pub mod registry;
pub mod adapters;
pub mod identity;
pub mod recovery;
pub mod rbac;

pub use authority::{ControlPlane, ControlPlaneConfig};
pub use schema::{Cluster, ConfigRevision, Node, Operation, AuditEvent};
pub use migrations::{run_migrations, Migration};
pub use reconciliation::Reconciler;
pub use registry::Registry;
pub use identity::IdentityBootstrap;
pub use rbac::Rbac;