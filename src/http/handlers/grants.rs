//! The privileges of the users and the roles, granted and revoked like GRANT and REVOKE do in MySQL.

use laravel::auth::Authenticated;
use laravel::container::Inject;
use laravel::http::Json;
use laravel::prelude::*;
use laravel::str::Ulid;
use laravel::validation::{InvalidInput, invalid};
use serde::Serialize;
use serde_json::{Value, json};

use crate::models::{AccessRole, DriverConfig, Project, ProjectPolicy, User, UserPolicy};
use crate::privileges::{self, GrantError, Grantee, GranteeType, Privilege, PrivilegeLevel, PrivilegeSet, TableAccess};
use crate::ssh::Tunnels;
use crate::tables::{Browser, Schemas};

/// Whose privileges are read: a user or a role, and only those on a project when one is given.
#[laravel::query]
pub struct GranteeQuery {
    grantee_type: GranteeType,
    grantee_id: u64,
    project_id: Option<String>,
}

/// Privileges granted to or revoked from a user or a role, on the whole instance, on a project or on one of its
/// tables. Who sends it must hold them with the grant option, which the privileges check once the request is valid.
#[laravel::input]
#[validate(authenticated)]
pub struct GrantInput {
    #[validate(required.message("validation.required"))]
    pub grantee_type: GranteeType,
    #[validate(required.message("validation.required"))]
    pub grantee_id: u64,
    #[validate(bail, required.message("validation.required"), min_items(1).message("validation.required"), max_items(16))]
    pub privileges: Vec<String>,
    pub project_id: Option<String>,
    #[validate(max_length(255).message(r#"{"key":"validation.max.string","params":{"max":":max"}}"#))]
    pub table: Option<String>,
    #[serde(default)]
    pub grant_option: bool,
}

/// What a user may read of the privileges of a grantee.
#[derive(Serialize)]
struct GranteePrivileges {
    grants: Vec<privileges::GranteeGrant>,
    statements: Vec<String>,
}

/// The privileges of a user or a role, each on its line and as SHOW GRANTS writes them. Who manages the accounts reads
/// them all; who may only share a project reads those on the project.
pub async fn index(
    Authenticated(actor): Authenticated<User>,
    Query(query): Query<GranteeQuery>,
) -> laravel::Result<Json<Value>> {
    let grantee = Grantee::find(query.grantee_type, query.grantee_id)
        .await?
        .ok_or_else(|| laravel::abort(404))?;
    let project = match query.project_id.as_deref().filter(|id| !id.is_empty()) {
        Some(id) => Some(find_project(id).await?.ok_or_else(|| laravel::abort(404))?),
        None => None,
    };

    Ok(Json(
        json!({ "data": privileges_of(&actor, &grantee, project.as_ref()).await? }),
    ))
}

/// The privileges the user may offer, and the projects they may grant on.
pub async fn catalog(Authenticated(actor): Authenticated<User>) -> laravel::Result<Json<Value>> {
    Ok(Json(
        json!({ "data": privileges::catalog(&PrivilegeSet::of(&actor).await?).await? }),
    ))
}

/// Who holds which privileges on the project and its tables, with the tables the user may grant on, and the users and
/// roles who could be given some.
pub async fn project(
    project: Project,
    Authenticated(actor): Authenticated<User>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
) -> laravel::Result<Json<Value>> {
    actor.authorize(ProjectPolicy::share, &project).await?;

    let tables = match DriverConfig::query()
        .filter(DriverConfig::project_id.eq(project.id))
        .first()
        .await?
    {
        Some(config) => {
            let access = TableAccess::of(&actor, &project.key()).await?;

            match Browser::open_as(&config, access, &tunnels, &schemas, false).await {
                Ok(browser) => {
                    let tables: Vec<String> = browser.visible_tables().map(|table| table.name.clone()).collect();

                    browser.close().await;

                    tables
                }
                Err(_) => Vec::new(),
            }
        }
        None => Vec::new(),
    };

    let users: Vec<Value> = User::query()
        .filter(User::is_root.eq(false))
        .order_by(User::name)
        .get()
        .await?
        .into_iter()
        .map(|user| json!({ "id": user.id, "name": user.name }))
        .collect();
    let roles: Vec<Value> = AccessRole::query()
        .order_by(AccessRole::name)
        .get()
        .await?
        .into_iter()
        .map(|role| json!({ "id": role.id, "name": role.name }))
        .collect();

    Ok(Json(json!({
        "data": {
            "grants": privileges::grants_on(&project).await?,
            "tables": tables,
            "users": users,
            "roles": roles,
        },
    })))
}

pub async fn store(
    Authenticated(actor): Authenticated<User>,
    Valid(input): Valid<GrantInput>,
) -> laravel::Result<Json<Value>> {
    change(actor, input, true).await
}

pub async fn destroy(
    Authenticated(actor): Authenticated<User>,
    Valid(input): Valid<GrantInput>,
) -> laravel::Result<Json<Value>> {
    change(actor, input, false).await
}

/// Grant the privileges, or revoke them (only the grant option when it is sent), then give what the grantee now holds.
async fn change(actor: User, input: GrantInput, grants: bool) -> laravel::Result<Json<Value>> {
    let (grantee, project) = apply(&actor, &input, grants).await?;

    Ok(Json(json!({
        "data": privileges_of(&actor, &grantee, project.as_ref()).await?,
        "message": { "key": if grants { "users.messages.granted" } else { "users.messages.revoked" } },
    })))
}

/// Grant the privileges of a valid input, or revoke them, once the actor's own privileges allow it, and give the
/// grantee and the project. The console grants and revokes through it too.
pub async fn apply(actor: &User, input: &GrantInput, grants: bool) -> laravel::Result<(Grantee, Option<Project>)> {
    let actor_privileges = PrivilegeSet::of(actor).await?;
    let project_id = input.project_id.clone().filter(|id| !id.is_empty());
    let table = input.table.clone().filter(|table| !table.is_empty());

    if !actor_privileges.can_grant_any(project_id.as_deref(), table.as_deref()) {
        return Err(laravel::abort_with(403, crate::models::UNAUTHORIZED));
    }

    let (grantee, privileges, project) = checked(input, project_id.as_deref(), table.as_deref()).await?;

    let changed = if grants {
        privileges::grant(
            Some(&actor_privileges),
            &grantee,
            &privileges,
            project.as_ref(),
            table.as_deref(),
            input.grant_option,
        )
        .await
    } else {
        privileges::revoke(
            Some(&actor_privileges),
            &grantee,
            &privileges,
            project.as_ref(),
            table.as_deref(),
            input.grant_option,
        )
        .await
    };

    match changed {
        Ok(()) => Ok((grantee, project)),
        Err(GrantError::Database(error)) => Err(error),
        Err(refused) => {
            let message = refused.message().map(|message| message.to_string()).unwrap_or_default();

            invalid!(privileges => message);
        }
    }
}

/// The grantee, the privileges and the project of a valid request, or the errors of its fields.
async fn checked(
    input: &GrantInput,
    project_id: Option<&str>,
    table: Option<&str>,
) -> laravel::Result<(Grantee, Vec<Privilege>, Option<Project>)> {
    let mut errors = InvalidInput::new();
    let grantee = Grantee::find(input.grantee_type, input.grantee_id).await?;
    let project = match project_id {
        Some(id) => find_project(id).await?,
        None => None,
    };
    let mut privileges: Vec<Privilege> = Vec::new();

    for (index, value) in input.privileges.iter().enumerate() {
        match Privilege::named(value) {
            Some(privilege) => privileges.push(privilege),
            None => {
                errors.add(format!("privileges.{index}"), "validation.enum");
            }
        }
    }

    privileges.sort();
    privileges.dedup();

    if grantee.is_none() {
        errors.add("grantee_id", "validation.exists");
    }

    if project_id.is_some() && project.is_none() {
        errors.add("project_id", "validation.exists");
    }

    if !errors.is_empty() {
        return Err(errors.into());
    }

    if table.is_some() && project_id.is_none() {
        invalid!(table => "privileges.errors.table_without_project");
    }

    let grantee = grantee.expect("the grantee was found");

    if grantee.is_root() {
        invalid!(grantee_id => "privileges.errors.root");
    }

    let level = PrivilegeLevel::of(project_id, table);

    if let Some(privilege) = privileges.iter().find(|privilege| !privilege.allows_level(level)) {
        let message = GrantError::InvalidLevel {
            privilege: *privilege,
            level,
        }
        .message()
        .map(|message| message.to_string())
        .unwrap_or_default();

        invalid!(privileges => message);
    }

    Ok((grantee, privileges, project))
}

/// What the user may read of the privileges of the grantee: all of them when they manage the accounts, else those on the
/// project they may share.
async fn privileges_of(
    actor: &User,
    grantee: &Grantee,
    project: Option<&Project>,
) -> laravel::Result<GranteePrivileges> {
    let scope = if actor.can(UserPolicy::view_any, ()).await? {
        None
    } else {
        let project = project.ok_or_else(|| laravel::abort_with(403, crate::models::UNAUTHORIZED))?;

        actor.authorize(ProjectPolicy::share, project).await?;

        Some(project)
    };

    Ok(GranteePrivileges {
        grants: privileges::grants_of(grantee, scope).await?,
        statements: privileges::show_grants(grantee, scope).await?,
    })
}

async fn find_project(id: &str) -> laravel::Result<Option<Project>> {
    match id.parse::<Ulid>() {
        Ok(id) => Project::find(id).await,
        Err(_) => Ok(None),
    }
}
