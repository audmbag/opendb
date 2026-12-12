//! Grants and revokes privileges like GRANT and REVOKE do in MySQL: someone may only give what they hold with the grant
//! option, on the same level or on a level above, and the root keeps every privilege whatever is revoked.

use laravel::db::{self, Builder};
use laravel::model::{create, update};
use serde_json::{Value, json};

use crate::models::{AccessRole, Grant, Project, User};
use crate::privileges::{GranteeType, Privilege, PrivilegeLevel, PrivilegeSet};

/// Who privileges are granted to: a user, or a role whose users all hold them.
#[derive(Clone, Debug)]
pub enum Grantee {
    User(User),
    Role(AccessRole),
}

impl Grantee {
    pub fn grantee_type(&self) -> GranteeType {
        match self {
            Grantee::User(_) => GranteeType::User,
            Grantee::Role(_) => GranteeType::Role,
        }
    }

    pub fn id(&self) -> u64 {
        match self {
            Grantee::User(user) => user.id,
            Grantee::Role(role) => role.id,
        }
    }

    pub fn name(&self) -> &str {
        match self {
            Grantee::User(user) => &user.name,
            Grantee::Role(role) => &role.name,
        }
    }

    pub fn is_root(&self) -> bool {
        matches!(self, Grantee::User(user) if user.is_root)
    }

    /// The grants of the grantee.
    pub fn grants(&self) -> Builder<Grant> {
        Grant::query().filter(Grant::grantee_type.eq(self.grantee_type()) & Grant::grantee_id.eq(self.id()))
    }

    /// The user or role of the type and id, or none.
    pub async fn find(grantee_type: GranteeType, id: u64) -> laravel::Result<Option<Grantee>> {
        Ok(match grantee_type {
            GranteeType::User => User::find(id).await?.map(Grantee::User),
            GranteeType::Role => AccessRole::find(id).await?.map(Grantee::Role),
        })
    }
}

/// A grant or a revocation opendb refuses, with a message the user can read, or that could not be saved.
#[derive(Debug)]
pub enum GrantError {
    InvalidLevel {
        privilege: Privilege,
        level: PrivilegeLevel,
    },
    NotGrantable(Privilege),
    Root,
    TableWithoutProject,
    Database(laravel::Error),
}

impl From<laravel::Error> for GrantError {
    fn from(error: laravel::Error) -> Self {
        Self::Database(error)
    }
}

impl GrantError {
    /// The refusal as the `{key, params}` the page translates; the level is named by the key of its own name.
    pub fn message(&self) -> Option<Value> {
        Some(match self {
            GrantError::InvalidLevel { privilege, level } => json!({
                "key": "privileges.errors.invalid_level",
                "params": { "privilege": privilege.keyword(), "level": { "key": level.label_key() } },
            }),
            GrantError::NotGrantable(privilege) => json!({
                "key": "privileges.errors.not_grantable",
                "params": { "privilege": privilege.keyword() },
            }),
            GrantError::Root => json!({ "key": "privileges.errors.root" }),
            GrantError::TableWithoutProject => json!({ "key": "privileges.errors.table_without_project" }),
            GrantError::Database(_) => return None,
        })
    }
}

/// Give the privileges, keeping the grant option of those already held with it. The actor is who grants them, whose
/// own privileges are checked, or nobody for opendb itself.
pub async fn grant(
    actor: Option<&PrivilegeSet>,
    grantee: &Grantee,
    privileges: &[Privilege],
    project: Option<&Project>,
    table: Option<&str>,
    grant_option: bool,
) -> Result<(), GrantError> {
    let project_id = project.map(|project| project.id.to_string());

    assert_allowed(actor, grantee, privileges, project_id.as_deref(), table)?;

    db::transaction(async |_| {
        for &privilege in privileges {
            let held = on_level(grantee, project, table)
                .filter(Grant::privilege.eq(privilege))
                .first()
                .await?;

            match held {
                Some(mut held) => {
                    if grant_option && !held.grant_option {
                        update!(held { grant_option: true }).await?;
                    }
                }
                None => {
                    create!(Grant {
                        grantee_type: grantee.grantee_type(),
                        grantee_id: grantee.id(),
                        privilege,
                        project_id: project.map(|project| project.id),
                        table_name: table.map(str::to_owned),
                        grant_option,
                    })
                    .await?;
                }
            }
        }

        Ok(())
    })
    .await?;

    Ok(())
}

/// Take the privileges back, or only the right to grant them.
pub async fn revoke(
    actor: Option<&PrivilegeSet>,
    grantee: &Grantee,
    privileges: &[Privilege],
    project: Option<&Project>,
    table: Option<&str>,
    grant_option_only: bool,
) -> Result<(), GrantError> {
    let project_id = project.map(|project| project.id.to_string());

    assert_allowed(actor, grantee, privileges, project_id.as_deref(), table)?;

    let grants = on_level(grantee, project, table).filter(Grant::privilege.is_in(privileges));

    if grant_option_only {
        update!(grants { grant_option: false }).await?;
    } else {
        grants.delete().await?;
    }

    Ok(())
}

/// Give every privilege on the project, with the grant option, to the user who created it.
pub async fn grant_ownership(project: &Project, owner: &User) -> laravel::Result<()> {
    if owner.is_root {
        return Ok(());
    }

    let privileges: Vec<Privilege> = Privilege::for_level(PrivilegeLevel::Project).collect();

    match grant(
        None,
        &Grantee::User(owner.clone()),
        &privileges,
        Some(project),
        None,
        true,
    )
    .await
    {
        Err(GrantError::Database(error)) => Err(error),
        _ => Ok(()),
    }
}

/// Keep the privileges on a table once it is renamed.
pub async fn rename_table(project: &Project, from: &str, to: &str) -> laravel::Result<()> {
    update!(Grant::query().filter(Grant::project_id.eq(project.id) & Grant::table_name.eq(from)) {
        table_name: to.to_owned(),
    })
    .await?;

    Ok(())
}

/// Drop the privileges on a table once it is dropped, so that a new table of the same name does not inherit them.
pub async fn forget_table(project: &Project, table: &str) -> laravel::Result<()> {
    Grant::query()
        .filter(Grant::project_id.eq(project.id) & Grant::table_name.eq(table))
        .delete()
        .await?;

    Ok(())
}

fn assert_allowed(
    actor: Option<&PrivilegeSet>,
    grantee: &Grantee,
    privileges: &[Privilege],
    project: Option<&str>,
    table: Option<&str>,
) -> Result<(), GrantError> {
    if grantee.is_root() {
        return Err(GrantError::Root);
    }

    if project.is_none() && table.is_some() {
        return Err(GrantError::TableWithoutProject);
    }

    let level = PrivilegeLevel::of(project, table);

    for &privilege in privileges {
        if !privilege.allows_level(level) {
            return Err(GrantError::InvalidLevel { privilege, level });
        }

        if actor.is_some_and(|actor| !actor.can_grant(privilege, project, table)) {
            return Err(GrantError::NotGrantable(privilege));
        }
    }

    Ok(())
}

/// The grants of the grantee on exactly this level.
fn on_level(grantee: &Grantee, project: Option<&Project>, table: Option<&str>) -> Builder<Grant> {
    grantee
        .grants()
        .filter(Grant::project_id.eq(project.map(|project| project.id)))
        .filter(Grant::table_name.eq(table.map(str::to_owned)))
}
