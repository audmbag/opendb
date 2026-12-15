//! The settings of a project already created: its information, the connection to its database, and the tables its
//! agent may read.

use laravel::container::Inject;
use laravel::db::DatabaseManager;
use laravel::http::Json;
use laravel::model::update;
use laravel::prelude::*;
use laravel::validation::invalid;
use serde_json::{Value, json};

use crate::http::handlers::driver_config::ConnectionInput;
use crate::http::handlers::project::{ProjectInfo, TableInfos, check_info};
use crate::models::{ConnectionError, DriverConfig, Project};
use crate::ssh::Tunnels;

/// Change the name, the description or the folder of the project. The files of the former folder stay where they are.
pub async fn update_info(mut project: Project, input: Valid<ProjectInfo>) -> laravel::Result<Json<Value>> {
    save_info(&mut project, input.into_inner()).await?;

    Ok(Json(
        json!({ "data": project, "message": "projects.messages.info_saved" }),
    ))
}

/// Keep the information of the project, once its name is unique and its folder writable.
pub async fn save_info(project: &mut Project, input: ProjectInfo) -> laravel::Result<()> {
    check_info(&input, Some(project.id)).await?;

    let ProjectInfo {
        name,
        description,
        path,
        ..
    } = input;

    update!(project {
        name,
        description: Some(description),
        path
    })
    .await
}

#[laravel::input]
#[validate(authenticated)]
#[serde(rename_all = "camelCase")]
pub struct ReadOnlyInput {
    #[validate(required.message("validation.required"))]
    pub read_only: bool,
}

/// Make the project read-only, or let its database change again. Read-only, nothing changes it: neither the editor, nor
/// the Tables page, nor the imports, nor the agent.
pub async fn update_read_only(project: Project, Valid(input): Valid<ReadOnlyInput>) -> laravel::Result<Json<Value>> {
    set_read_only(&project, input.read_only).await?;

    Ok(Json(json!({ "data": { "readOnly": input.read_only } })))
}

/// Make the project read-only, or let its database change again.
pub async fn set_read_only(project: &Project, read_only: bool) -> laravel::Result<()> {
    let mut config = DriverConfig::query()
        .filter(DriverConfig::project_id.eq(project.id))
        .first_or_fail()
        .await?;

    update!(config { read_only }).await
}

/// Save another connection for the project, once its database answers. The page never receives the secrets: those
/// left empty keep the saved ones while the connection still reaches the same server.
pub async fn update_database(
    project: Project,
    database: Inject<DatabaseManager>,
    tunnels: Inject<Tunnels>,
    input: Valid<ConnectionInput>,
) -> laravel::Result<Json<Value>> {
    save_connection(&project, &input, &database, &tunnels).await?;

    Ok(Json(json!({ "message": "projects.settings.database.saved" })))
}

/// Keep the connection of the input for the project once its database answers, the secrets left empty taken from the
/// saved one. A server met for the first time is an error of `hostKey`, its fingerprint, for the user to trust it.
pub async fn save_connection(
    project: &Project,
    input: &ConnectionInput,
    database: &DatabaseManager,
    tunnels: &Tunnels,
) -> laravel::Result<()> {
    let mut config = DriverConfig::query()
        .filter(DriverConfig::project_id.eq(project.id))
        .first_or_fail()
        .await?;
    let settings = input.settings_keeping(Some(&config.settings()))?;

    match settings.test(database, tunnels).await {
        Ok(()) => {}
        Err(ConnectionError::UnknownHostKey { server, fingerprint }) => {
            invalid!(hostKey => fingerprint, hostKeyServer => server)
        }
        Err(error) => invalid!(connectionFailed => error.to_string()),
    }

    config.save_settings(&settings).await
}

/// Save the tables the agent may not read.
pub async fn update_agent_tables(project: Project, input: Valid<TableInfos>) -> laravel::Result<Json<Value>> {
    save_agent_tables(&project, input.into_inner().agent_disabled).await?;

    Ok(Json(json!({ "message": "projects.messages.agent_tables_saved" })))
}

/// Keep the tables the agent of the project may not read.
pub async fn save_agent_tables(project: &Project, disabled_tables: Vec<String>) -> laravel::Result<()> {
    let mut config = DriverConfig::query()
        .filter(DriverConfig::project_id.eq(project.id))
        .first_or_fail()
        .await?;

    update!(config { disabled_tables }).await
}
