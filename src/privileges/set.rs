use std::collections::HashMap;

use laravel::db::{self, col};
use serde::Serialize;

use crate::models::{Grant, User};
use crate::privileges::guard::Denial;
use crate::privileges::{GranteeType, Privilege, PrivilegeLevel};

/// Whether each privilege held on a level may be granted in turn, by privilege.
type Held = HashMap<Privilege, bool>;

/// Every privilege a user holds, theirs and those of their roles: a privilege on the whole instance reaches every
/// project, and a privilege on a project every one of its tables, as in MySQL.
#[derive(Clone, Debug, Default)]
pub struct PrivilegeSet {
    root: bool,
    global: Held,
    projects: HashMap<String, Held>,
    /// By project, then by table named in lower case.
    tables: HashMap<String, HashMap<String, Held>>,
}

impl PrivilegeSet {
    pub fn root() -> PrivilegeSet {
        PrivilegeSet {
            root: true,
            ..PrivilegeSet::default()
        }
    }

    pub fn from_grants<'a>(grants: impl IntoIterator<Item = &'a Grant>) -> PrivilegeSet {
        Self::from_held(grants.into_iter().map(|grant| HeldGrant {
            privilege: grant.privilege,
            project: grant.project_id.map(|project| project.to_string()),
            table: grant.table_name.clone(),
            grant_option: grant.grant_option,
        }))
    }

    fn from_held(grants: impl IntoIterator<Item = HeldGrant>) -> PrivilegeSet {
        let mut set = PrivilegeSet::default();

        for grant in grants {
            let held = match (grant.project, grant.table) {
                (None, _) => &mut set.global,
                (Some(project), None) => set.projects.entry(project).or_default(),
                (Some(project), Some(table)) => set
                    .tables
                    .entry(project)
                    .or_default()
                    .entry(table.to_lowercase())
                    .or_default(),
            };

            *held.entry(grant.privilege).or_default() |= grant.grant_option;
        }

        set
    }

    /// The privileges of the user and of their roles, read in two queries.
    pub async fn of(user: &User) -> laravel::Result<PrivilegeSet> {
        if user.is_root {
            return Ok(PrivilegeSet::root());
        }

        let roles: Vec<u64> = db::table("role_user")
            .filter(col("user_id").eq(user.id))
            .pluck::<u64>("role_id")
            .await?;
        let grants = Grant::query()
            .filter(
                (Grant::grantee_type.eq(GranteeType::User) & Grant::grantee_id.eq(user.id))
                    | (Grant::grantee_type.eq(GranteeType::Role) & Grant::grantee_id.is_in(&roles)),
            )
            .get()
            .await?;

        Ok(PrivilegeSet::from_grants(&grants))
    }

    pub fn is_root(&self) -> bool {
        self.root
    }

    /// Whether the user holds the privilege on the level given: the whole instance without a project, a project
    /// without a table, or a table.
    pub fn allows(&self, privilege: Privilege, project: Option<&str>, table: Option<&str>) -> bool {
        self.holds(privilege, project, table, false)
    }

    /// Whether the user may grant the privilege on the level given to someone else: they must hold it there, or on a
    /// level above, with the grant option.
    pub fn can_grant(&self, privilege: Privilege, project: Option<&str>, table: Option<&str>) -> bool {
        self.holds(privilege, project, table, true)
    }

    /// Whether the user may grant something on the level given.
    pub fn can_grant_any(&self, project: Option<&str>, table: Option<&str>) -> bool {
        Privilege::ALL
            .into_iter()
            .any(|privilege| self.can_grant(privilege, project, table))
    }

    /// Whether the user may open the project at all: they hold a privilege on it, on one of its tables, or on every
    /// project.
    pub fn has_any_on(&self, project: &str) -> bool {
        self.reaches_every_project()
            || self.projects.get(project).is_some_and(|held| !held.is_empty())
            || self.tables.get(project).is_some_and(|tables| !tables.is_empty())
    }

    /// The projects the user may open, or none when they may open every one.
    pub fn project_ids(&self) -> Option<Vec<String>> {
        if self.reaches_every_project() {
            return None;
        }

        let mut ids: Vec<String> = self.projects.keys().chain(self.tables.keys()).cloned().collect();

        ids.sort();
        ids.dedup();

        Some(ids)
    }

    /// The privileges the user holds on the whole instance.
    pub fn global_privileges(&self) -> Vec<Privilege> {
        if self.root {
            return Privilege::ALL.to_vec();
        }

        let mut privileges: Vec<Privilege> = self.global.keys().copied().collect();

        privileges.sort();

        privileges
    }

    /// What the user may do with the tables of the project.
    pub fn table_privileges(&self, project: &str) -> TablePrivileges {
        if self.root {
            return TablePrivileges::unrestricted();
        }

        let mut on_project: Vec<Privilege> = self
            .global
            .keys()
            .filter(|privilege| privilege.allows_level(PrivilegeLevel::Project))
            .chain(self.projects.get(project).into_iter().flat_map(HashMap::keys))
            .copied()
            .collect();

        on_project.sort();
        on_project.dedup();

        let tables = self
            .tables
            .get(project)
            .map(|tables| {
                tables
                    .iter()
                    .map(|(table, held)| {
                        let mut privileges: Vec<Privilege> = held.keys().copied().collect();

                        privileges.sort();

                        (table.clone(), privileges)
                    })
                    .collect()
            })
            .unwrap_or_default();

        TablePrivileges {
            project: on_project,
            tables,
            unrestricted: false,
        }
    }

    fn holds(&self, privilege: Privilege, project: Option<&str>, table: Option<&str>, grantable: bool) -> bool {
        if self.root {
            return true;
        }

        let matches = |held: Option<&Held>| {
            held.and_then(|held| held.get(&privilege))
                .is_some_and(|option| !grantable || *option)
        };

        matches(Some(&self.global))
            || project.is_some_and(|project| matches(self.projects.get(project)))
            || project.zip(table).is_some_and(|(project, table)| {
                matches(
                    self.tables
                        .get(project)
                        .and_then(|tables| tables.get(&table.to_lowercase())),
                )
            })
    }

    /// Whether a privilege on the whole instance opens every project, unlike the administration of opendb alone.
    fn reaches_every_project(&self) -> bool {
        self.root
            || self
                .global
                .keys()
                .any(|privilege| privilege.allows_level(PrivilegeLevel::Project))
    }
}

/// What a user may do with the tables of one project: the privileges they hold on the whole project (theirs on the
/// whole instance included) and those they hold on single tables, whose names are compared whatever their case.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct TablePrivileges {
    pub project: Vec<Privilege>,
    /// The privileges by table, named in lower case.
    pub tables: HashMap<String, Vec<Privilege>>,
    pub unrestricted: bool,
}

impl TablePrivileges {
    /// Every privilege on every table, for the root.
    pub fn unrestricted() -> TablePrivileges {
        TablePrivileges {
            project: Privilege::for_level(PrivilegeLevel::Project).collect(),
            tables: HashMap::new(),
            unrestricted: true,
        }
    }

    pub fn allows(&self, privilege: Privilege, table: Option<&str>) -> bool {
        self.allows_on_project(privilege)
            || table.is_some_and(|table| {
                self.tables
                    .get(&table.to_lowercase())
                    .is_some_and(|privileges| privileges.contains(&privilege))
            })
    }

    pub fn allows_on_project(&self, privilege: Privilege) -> bool {
        self.unrestricted || self.project.contains(&privilege)
    }

    /// Whether the user holds the privilege on the project or on at least one of its tables.
    pub fn allows_somewhere(&self, privilege: Privilege) -> bool {
        self.allows_on_project(privilege) || self.tables.values().any(|privileges| privileges.contains(&privilege))
    }

    /// Whether a privilege on the whole project reaches every table, so that none of them is out of sight.
    pub fn reaches_every_table(&self) -> bool {
        self.unrestricted
            || self
                .project
                .iter()
                .any(|privilege| privilege.allows_level(PrivilegeLevel::Table))
    }

    /// Whether the user may change the database, on the whole project or on one of its tables.
    pub fn writes(&self) -> bool {
        Privilege::WRITING
            .into_iter()
            .any(|privilege| self.allows_somewhere(privilege))
    }

    /// The tables the user holds no privilege on, which stay out of their sight like the tables hidden from the agent.
    pub fn hidden_among<'a>(&self, tables: impl IntoIterator<Item = &'a str>) -> Vec<String> {
        if self.reaches_every_table() {
            return Vec::new();
        }

        tables
            .into_iter()
            .filter(|table| {
                self.tables
                    .get(&table.to_lowercase())
                    .is_none_or(|privileges| privileges.is_empty())
            })
            .map(str::to_owned)
            .collect()
    }
}

/// The privileges of a user on the tables of the project they work on, with their name, which the refusals give, like
/// MySQL does.
#[derive(Clone, Debug)]
pub struct TableAccess {
    pub privileges: TablePrivileges,
    pub user: String,
}

impl TableAccess {
    /// The access of the root, or of opendb itself: nothing is checked.
    pub fn unrestricted() -> TableAccess {
        TableAccess {
            privileges: TablePrivileges::unrestricted(),
            user: String::new(),
        }
    }

    /// The access of the user to the tables of the project.
    pub async fn of(user: &User, project: &str) -> laravel::Result<TableAccess> {
        Ok(TableAccess {
            privileges: PrivilegeSet::of(user).await?.table_privileges(project),
            user: user.name.clone(),
        })
    }

    /// Refuse an operation without the privilege on the table, or on the whole project without a table.
    pub fn require(&self, privilege: Privilege, table: Option<&str>) -> Result<(), Denial> {
        if self.privileges.allows(privilege, table) {
            return Ok(());
        }

        Err(match table {
            Some(table) => Denial::Denied {
                privilege,
                user: self.user.clone(),
                table: table.to_owned(),
            },
            None => Denial::DeniedOnProject {
                privilege,
                user: self.user.clone(),
            },
        })
    }
}

/// A privilege held on a level, as a grant gives it.
struct HeldGrant {
    privilege: Privilege,
    project: Option<String>,
    table: Option<String>,
    grant_option: bool,
}

#[cfg(test)]
mod tests {
    use laravel::str::Ulid;

    use super::*;

    fn grant(privilege: Privilege, project: Option<Ulid>, table: Option<&str>, grant_option: bool) -> HeldGrant {
        HeldGrant {
            privilege,
            project: project.map(|project| project.to_string()),
            table: table.map(str::to_owned),
            grant_option,
        }
    }

    #[test]
    fn a_privilege_on_the_whole_instance_reaches_every_project_and_table() {
        let project = Ulid::new().to_string();
        let set = PrivilegeSet::from_held([grant(Privilege::Select, None, None, false)]);

        assert!(set.allows(Privilege::Select, None, None));
        assert!(set.allows(Privilege::Select, Some(&project), Some("orders")));
        assert!(!set.allows(Privilege::Update, Some(&project), Some("orders")));
        assert_eq!(set.project_ids(), None);
    }

    #[test]
    fn a_privilege_on_a_project_reaches_its_tables_and_no_other_project() {
        let project = Ulid::new();
        let other = Ulid::new().to_string();
        let set = PrivilegeSet::from_held([grant(Privilege::Select, Some(project), None, false)]);
        let project = project.to_string();

        assert!(set.allows(Privilege::Select, Some(&project), Some("orders")));
        assert!(!set.allows(Privilege::Select, Some(&other), Some("orders")));
        assert!(!set.allows(Privilege::Select, None, None));
        assert_eq!(set.project_ids(), Some(vec![project]));
    }

    #[test]
    fn a_privilege_on_a_table_reaches_only_it_whatever_the_case_of_its_name() {
        let project = Ulid::new();
        let set = PrivilegeSet::from_held([grant(Privilege::Select, Some(project), Some("Orders"), false)]);
        let tables = set.table_privileges(&project.to_string());

        assert!(tables.allows(Privilege::Select, Some("orders")));
        assert!(!tables.allows(Privilege::Select, Some("customers")));
        assert_eq!(tables.hidden_among(["orders", "customers"]), vec!["customers"]);
        assert!(set.has_any_on(&project.to_string()));
    }

    #[test]
    fn the_administration_alone_opens_no_project() {
        let set = PrivilegeSet::from_held([grant(Privilege::CreateUser, None, None, false)]);

        assert!(!set.has_any_on(&Ulid::new().to_string()));
        assert_eq!(set.project_ids(), Some(Vec::new()));
    }

    #[test]
    fn only_a_privilege_held_with_the_grant_option_may_be_granted() {
        let project = Ulid::new();
        let set = PrivilegeSet::from_held([
            grant(Privilege::Select, Some(project), None, true),
            grant(Privilege::Update, Some(project), None, false),
        ]);
        let project = project.to_string();

        assert!(set.can_grant(Privilege::Select, Some(&project), Some("orders")));
        assert!(!set.can_grant(Privilege::Update, Some(&project), None));
        assert!(!set.can_grant(Privilege::Select, None, None));
    }

    #[test]
    fn the_root_holds_everything() {
        let tables = PrivilegeSet::root().table_privileges("any");

        assert!(tables.allows(Privilege::Drop, Some("orders")));
        assert!(tables.hidden_among(["orders"]).is_empty());
    }
}
