//! The privileges as the interface edits them: one line by privilege, with the project, the table and the grantee named.

use std::collections::HashMap;

use serde::Serialize;
use serde_json::{Value, json};

use crate::models::{AccessRole, Grant, Project, User};
use crate::privileges::{Grantee, GranteeType, Privilege, PrivilegeSet};

/// One privilege of a user or a role.
#[derive(Debug, Serialize)]
pub struct GranteeGrant {
    pub privilege: Privilege,
    pub project_id: Option<String>,
    pub project_name: Option<String>,
    pub table_name: Option<String>,
    pub grant_option: bool,
}

/// One privilege granted on a project or on one of its tables, with who holds it.
#[derive(Debug, Serialize)]
pub struct ProjectGrant {
    pub grantee_type: GranteeType,
    pub grantee_id: u64,
    pub grantee_name: String,
    pub privilege: Privilege,
    pub table_name: Option<String>,
    pub grant_option: bool,
}

/// The privileges of the grantee, or only those on the project and its tables when one is given.
pub async fn grants_of(grantee: &Grantee, project: Option<&Project>) -> laravel::Result<Vec<GranteeGrant>> {
    let mut query = grantee.grants();

    if let Some(project) = project {
        query = query.filter(Grant::project_id.eq(project.id));
    }

    let grants = query.get().await?;
    let ids: Vec<_> = grants.iter().filter_map(|grant| grant.project_id).collect();
    let names: HashMap<String, String> = if ids.is_empty() {
        HashMap::new()
    } else {
        Project::query()
            .filter(Project::id.is_in(&ids))
            .get()
            .await?
            .into_iter()
            .map(|project| (project.id.to_string(), project.name))
            .collect()
    };

    Ok(grants
        .into_iter()
        .map(|grant| {
            let project_id = grant.project_id.map(|id| id.to_string());

            GranteeGrant {
                privilege: grant.privilege,
                project_name: project_id.as_ref().and_then(|id| names.get(id).cloned()),
                project_id,
                table_name: grant.table_name,
                grant_option: grant.grant_option,
            }
        })
        .collect())
}

/// Every privilege granted on the project or on one of its tables, by user and role.
pub async fn grants_on(project: &Project) -> laravel::Result<Vec<ProjectGrant>> {
    let grants = Grant::query().filter(Grant::project_id.eq(project.id)).get().await?;
    let ids_of = |grantee_type: GranteeType| -> Vec<u64> {
        grants
            .iter()
            .filter(|grant| grant.grantee_type == grantee_type)
            .map(|grant| grant.grantee_id)
            .collect()
    };

    let users: HashMap<u64, String> = User::query()
        .filter(User::id.is_in(ids_of(GranteeType::User)))
        .get()
        .await?
        .into_iter()
        .map(|user| (user.id, user.name))
        .collect();
    let roles: HashMap<u64, String> = AccessRole::query()
        .filter(AccessRole::id.is_in(ids_of(GranteeType::Role)))
        .get()
        .await?
        .into_iter()
        .map(|role| (role.id, role.name))
        .collect();

    Ok(grants
        .into_iter()
        .filter_map(|grant| {
            let names = match grant.grantee_type {
                GranteeType::User => &users,
                GranteeType::Role => &roles,
            };

            Some(ProjectGrant {
                grantee_type: grant.grantee_type,
                grantee_id: grant.grantee_id,
                grantee_name: names.get(&grant.grantee_id)?.clone(),
                privilege: grant.privilege,
                table_name: grant.table_name,
                grant_option: grant.grant_option,
            })
        })
        .collect())
}

/// What the interface needs to offer privileges: each privilege with its levels, and the projects the user may grant
/// on. The page names and describes each privilege in its language.
pub async fn catalog(privileges: &PrivilegeSet) -> laravel::Result<Value> {
    let definitions: Vec<Value> = Privilege::ALL
        .into_iter()
        .map(|privilege| {
            json!({
                "value": privilege,
                "keyword": privilege.keyword(),
                "levels": privilege.levels(),
            })
        })
        .collect();

    let projects: Vec<Value> = Project::accessible_by(
        Project::query().filter(Project::is_not_draft()).order_by(Project::name),
        privileges,
    )
    .get()
    .await?
    .into_iter()
    .filter(|project| privileges.can_grant_any(Some(&project.id.to_string()), None))
    .map(|project| json!({ "id": project.id.to_string(), "name": project.name }))
    .collect();

    Ok(json!({ "privileges": definitions, "projects": projects }))
}
