use laravel::model::model;
use laravel::str::Ulid;
use laravel::time::Timestamp;

use crate::privileges::{GranteeType, Privilege, PrivilegeLevel};

/// One privilege of a user or of a role, on the whole instance (no project), on a project (no table) or on one of its
/// tables.
#[model]
pub struct Grant {
    pub id: u64,
    pub grantee_type: GranteeType,
    pub grantee_id: u64,
    pub privilege: Privilege,
    pub project_id: Option<Ulid>,
    pub table_name: Option<String>,
    pub grant_option: bool,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl Grant {
    pub fn level(&self) -> PrivilegeLevel {
        match (&self.project_id, &self.table_name) {
            (None, _) => PrivilegeLevel::Global,
            (Some(_), None) => PrivilegeLevel::Project,
            (Some(_), Some(_)) => PrivilegeLevel::Table,
        }
    }
}
