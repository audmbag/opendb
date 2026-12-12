//! Writes the privileges of a user or a role as the GRANT statements SHOW GRANTS gives in MySQL.

use std::collections::{BTreeMap, HashMap};

use laravel::db::{self, col};

use crate::models::{AccessRole, Grant, Project};
use crate::privileges::{Grantee, Privilege, PrivilegeLevel};

/// The GRANT statements of the grantee, or only those on the project and its tables when one is given.
pub async fn show_grants(grantee: &Grantee, project: Option<&Project>) -> laravel::Result<Vec<String>> {
    let name = quote(grantee.name(), '\'');

    if grantee.is_root() {
        return Ok(vec![format!("GRANT ALL PRIVILEGES ON *.* TO {name} WITH GRANT OPTION")]);
    }

    let mut query = grantee.grants();

    if let Some(project) = project {
        query = query.filter(Grant::project_id.eq(project.id));
    }

    let grants = query.get().await?;
    let names = project_names(&grants).await?;

    // The statements by level, project and table: the whole instance first, then each project before its tables.
    let mut groups: BTreeMap<(PrivilegeLevel, String, String, bool), Vec<Privilege>> = BTreeMap::new();

    for grant in &grants {
        let project = grant.project_id.map(|id| id.to_string()).unwrap_or_default();
        let key = (
            grant.level(),
            names.get(&project).cloned().unwrap_or_default(),
            grant.table_name.clone().unwrap_or_default(),
            grant.grant_option,
        );

        groups.entry(key).or_default().push(grant.privilege);
    }

    let mut statements: Vec<String> = groups
        .into_iter()
        .map(|((level, project, table, grant_option), privileges)| {
            format!(
                "GRANT {} ON {} TO {name}{}",
                listed(&privileges, level),
                target(level, &project, &table),
                if grant_option { " WITH GRANT OPTION" } else { "" },
            )
        })
        .collect();

    if let (Grantee::User(user), None) = (grantee, project) {
        let roles: Vec<u64> = db::table("role_user")
            .filter(col("user_id").eq(user.id))
            .pluck::<u64>("role_id")
            .await?;

        for role in AccessRole::query()
            .filter(AccessRole::id.is_in(&roles))
            .order_by(AccessRole::name)
            .get()
            .await?
        {
            statements.push(format!("GRANT {} TO {name}", quote(&role.name, '\'')));
        }
    }

    if statements.is_empty() {
        statements.push(format!("GRANT USAGE ON *.* TO {name}"));
    }

    Ok(statements)
}

/// The names of the projects of the grants, by id.
async fn project_names(grants: &[Grant]) -> laravel::Result<HashMap<String, String>> {
    let ids: Vec<_> = grants.iter().filter_map(|grant| grant.project_id).collect();

    if ids.is_empty() {
        return Ok(HashMap::new());
    }

    Ok(Project::query()
        .filter(Project::id.is_in(&ids))
        .get()
        .await?
        .into_iter()
        .map(|project| (project.id.to_string(), project.name))
        .collect())
}

/// The privileges held on the level, or ALL PRIVILEGES when they are every one the level allows.
fn listed(held: &[Privilege], level: PrivilegeLevel) -> String {
    let all: Vec<Privilege> = Privilege::for_level(level).collect();

    if all.iter().all(|privilege| held.contains(privilege)) {
        return "ALL PRIVILEGES".to_owned();
    }

    all.into_iter()
        .filter(|privilege| held.contains(privilege))
        .map(Privilege::keyword)
        .collect::<Vec<_>>()
        .join(", ")
}

fn target(level: PrivilegeLevel, project: &str, table: &str) -> String {
    match level {
        PrivilegeLevel::Global => "*.*".to_owned(),
        PrivilegeLevel::Project => format!("{}.*", quote(project, '`')),
        PrivilegeLevel::Table => format!("{}.{}", quote(project, '`'), quote(table, '`')),
    }
}

fn quote(name: &str, quote: char) -> String {
    format!("{quote}{}{quote}", name.replace(quote, &format!("{quote}{quote}")))
}
