//! The privileges of the users and the roles, after those of MySQL: each one is granted on the whole instance, on a
//! project or on one of its tables, with or without the right to grant it in turn. The root holds them all.

mod default_roles;
mod formatter;
pub mod guard;
mod reader;
mod set;
mod writer;

use laravel::prelude::*;
use serde::{Deserialize, Serialize};

pub use default_roles::DefaultRoles;
pub use formatter::show_grants;
pub use reader::{GranteeGrant, ProjectGrant, catalog, grants_of, grants_on};
pub use set::{PrivilegeSet, TableAccess, TablePrivileges};
pub use writer::{GrantError, Grantee, forget_table, grant, grant_ownership, rename_table, revoke};

/// A privilege a user or a role may be granted: those of MySQL, with the ones opendb adds for its own features.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum Privilege {
    Select,
    Insert,
    Update,
    Delete,
    Create,
    Alter,
    Drop,
    Index,
    Export,
    Import,
    SendMail,
    Clone,
    ManageProject,
    CreateProject,
    ManageProviders,
    CreateUser,
}

impl Privilege {
    pub const ALL: [Privilege; 16] = [
        Privilege::Select,
        Privilege::Insert,
        Privilege::Update,
        Privilege::Delete,
        Privilege::Create,
        Privilege::Alter,
        Privilege::Drop,
        Privilege::Index,
        Privilege::Export,
        Privilege::Import,
        Privilege::SendMail,
        Privilege::Clone,
        Privilege::ManageProject,
        Privilege::CreateProject,
        Privilege::ManageProviders,
        Privilege::CreateUser,
    ];

    /// The privileges changing the rows or the structure of a database.
    pub const WRITING: [Privilege; 8] = [
        Privilege::Insert,
        Privilege::Update,
        Privilege::Delete,
        Privilege::Create,
        Privilege::Alter,
        Privilege::Drop,
        Privilege::Index,
        Privilege::Import,
    ];

    /// The name of the privilege in the requests and in the database, like `send_mail`.
    pub fn value(self) -> &'static str {
        match self {
            Privilege::Select => "select",
            Privilege::Insert => "insert",
            Privilege::Update => "update",
            Privilege::Delete => "delete",
            Privilege::Create => "create",
            Privilege::Alter => "alter",
            Privilege::Drop => "drop",
            Privilege::Index => "index",
            Privilege::Export => "export",
            Privilege::Import => "import",
            Privilege::SendMail => "send_mail",
            Privilege::Clone => "clone",
            Privilege::ManageProject => "manage_project",
            Privilege::CreateProject => "create_project",
            Privilege::ManageProviders => "manage_providers",
            Privilege::CreateUser => "create_user",
        }
    }

    /// The privilege named as in the requests, or none.
    pub fn named(value: &str) -> Option<Privilege> {
        Privilege::ALL.into_iter().find(|privilege| privilege.value() == value)
    }

    /// The keyword of the privilege in a GRANT statement, like `SEND MAIL`.
    /// The privilege a user types, like `send-mail`, `SEND MAIL` or `send_mail`.
    pub fn from_keyword(keyword: &str) -> Option<Privilege> {
        let words: Vec<&str> = keyword
            .split(|character: char| character.is_whitespace() || character == '-' || character == '_')
            .filter(|word| !word.is_empty())
            .collect();

        Privilege::named(&words.join("_").to_lowercase())
    }

    pub fn keyword(self) -> String {
        self.value().replace('_', " ").to_uppercase()
    }

    /// The levels the privilege may be granted at: a privilege about the rows or the structure of a table may be given
    /// for one table, one about a whole project for a project, and the administration of opendb only for the whole
    /// instance.
    pub fn levels(self) -> &'static [PrivilegeLevel] {
        match self {
            Privilege::Select
            | Privilege::Insert
            | Privilege::Update
            | Privilege::Delete
            | Privilege::Alter
            | Privilege::Drop
            | Privilege::Index
            | Privilege::Export
            | Privilege::Import => &PrivilegeLevel::ALL,
            Privilege::Create | Privilege::SendMail | Privilege::Clone | Privilege::ManageProject => {
                &[PrivilegeLevel::Global, PrivilegeLevel::Project]
            }
            Privilege::CreateProject | Privilege::ManageProviders | Privilege::CreateUser => &[PrivilegeLevel::Global],
        }
    }

    pub fn allows_level(self, level: PrivilegeLevel) -> bool {
        self.levels().contains(&level)
    }

    /// Whether the privilege lets its holder change the database of a project.
    pub fn writes(self) -> bool {
        Privilege::WRITING.contains(&self)
    }

    /// Every privilege that may be granted at the level, which `ALL PRIVILEGES` stands for.
    pub fn for_level(level: PrivilegeLevel) -> impl Iterator<Item = Privilege> {
        Privilege::ALL
            .into_iter()
            .filter(move |privilege| privilege.allows_level(level))
    }
}

/// Where a privilege applies, like the `*.*`, `db.*` and `db.table` of MySQL: the whole instance, a project or a table
/// of its database.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PrivilegeLevel {
    Global,
    Project,
    Table,
}

impl PrivilegeLevel {
    pub const ALL: [PrivilegeLevel; 3] = [PrivilegeLevel::Global, PrivilegeLevel::Project, PrivilegeLevel::Table];

    /// The level of a grant on the project and the table given, or on the whole instance without a project.
    pub fn of(project: Option<&str>, table: Option<&str>) -> PrivilegeLevel {
        match (project, table) {
            (None, _) => PrivilegeLevel::Global,
            (Some(_), None) => PrivilegeLevel::Project,
            (Some(_), Some(_)) => PrivilegeLevel::Table,
        }
    }

    /// The key of the name of the level in lang/.
    pub fn label_key(self) -> &'static str {
        match self {
            PrivilegeLevel::Global => "privileges.levels.global",
            PrivilegeLevel::Project => "privileges.levels.project",
            PrivilegeLevel::Table => "privileges.levels.table",
        }
    }
}

/// Who holds a grant: a user, or a role whose users all hold it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum GranteeType {
    User,
    Role,
}

impl GranteeType {
    pub fn value(self) -> &'static str {
        match self {
            GranteeType::User => "user",
            GranteeType::Role => "role",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_privilege_is_named_and_spelled_like_in_a_grant_statement() {
        assert_eq!(Privilege::SendMail.keyword(), "SEND MAIL");
        assert_eq!(Privilege::named("manage_project"), Some(Privilege::ManageProject));
        assert_eq!(Privilege::named("drop table"), None);
        assert_eq!(Privilege::from_keyword(" send-mail "), Some(Privilege::SendMail));
        assert_eq!(
            Privilege::from_keyword("MANAGE PROJECT"),
            Some(Privilege::ManageProject)
        );
        assert_eq!(Privilege::from_keyword("drop table"), None);
    }

    #[test]
    fn the_administration_is_only_granted_on_the_whole_instance() {
        assert!(!Privilege::CreateUser.allows_level(PrivilegeLevel::Project));
        assert!(Privilege::Create.allows_level(PrivilegeLevel::Project));
        assert!(!Privilege::Create.allows_level(PrivilegeLevel::Table));
        assert_eq!(Privilege::for_level(PrivilegeLevel::Table).count(), 9);
    }
}
