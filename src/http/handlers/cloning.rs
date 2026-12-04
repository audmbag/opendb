use laravel::container::Inject;
use laravel::db;
use laravel::http::{Json, NoContent};
use laravel::model::update;
use laravel::prelude::*;
use laravel::routing::Params;
use laravel::validation::invalid;
use serde_json::{Value, json};

use crate::cloning::progress::Clonings;
use crate::cloning::{CloningError, CloningOptions, CloningRequest, clone_database};
use crate::http::handlers::driver_config::ConnectionInput;
use crate::models::{ConnectionSettings, DriverConfig, Project, ProjectStatus};
use crate::ssh::Tunnels;

/// A clone of the project's database, chosen in the cloning wizard: the project then works on the clone.
#[laravel::input]
#[validate(authenticated)]
pub struct CloningInput {
    /// Chosen by the page, to follow the cloning while it runs.
    #[serde(rename = "cloningId")]
    #[validate(required.message("validation.required"))]
    pub cloning_id: String,
    #[serde(rename = "cloningDriverConfig")]
    pub target: ConnectionInput,
    pub options: Option<OptionsInput>,
    /// The tables of the clone that its agent may not read.
    #[serde(rename = "agentDisabled", default)]
    pub agent_disabled: Vec<String>,
    /// The tables left out of the clone.
    #[serde(rename = "cloningDisabled", default)]
    pub cloning_disabled: Vec<String>,
}

/// The switches of the cloning; a switch left out keeps its default.
#[laravel::input]
pub struct OptionsInput {
    pub enforce_column_types: Option<bool>,
    pub disable_fk_checks: Option<bool>,
    pub drop_unknown_tables: Option<bool>,
    pub drop_extra_columns: Option<bool>,
    pub break_on_failure: Option<bool>,
}

impl OptionsInput {
    fn options(&self) -> CloningOptions {
        let defaults = CloningOptions::default();

        CloningOptions {
            enforce_column_types: self.enforce_column_types.unwrap_or(defaults.enforce_column_types),
            disable_fk_checks: self.disable_fk_checks.unwrap_or(defaults.disable_fk_checks),
            drop_unknown_tables: self.drop_unknown_tables.unwrap_or(defaults.drop_unknown_tables),
            drop_extra_columns: self.drop_extra_columns.unwrap_or(defaults.drop_extra_columns),
            break_on_failure: self.break_on_failure.unwrap_or(defaults.break_on_failure),
        }
    }
}

/// Clone the database of the project, then switch the project to the clone. A failed table is in the report; a
/// cloning that can't start is a validation error.
pub async fn store(
    mut project: Project,
    tunnels: Inject<Tunnels>,
    clonings: Inject<Clonings>,
    input: Valid<CloningInput>,
) -> laravel::Result<Json<Value>> {
    let mut config = DriverConfig::query()
        .filter(DriverConfig::project_id.eq(project.id))
        .first_or_fail()
        .await?;
    let source = config.settings();
    let target = input.target.settings()?;

    if is_same_database(&source, &target) {
        invalid!(cloningFailed => "requests.cloning.same_database");
    }

    let CloningInput {
        cloning_id,
        target: target_input,
        options,
        agent_disabled,
        cloning_disabled,
    } = input.into_inner();
    let request = CloningRequest {
        source,
        target,
        create_database: target_input.creates_database(),
        options: options
            .as_ref()
            .map_or_else(CloningOptions::default, OptionsInput::options),
        excluded: cloning_disabled,
    };
    let running = clonings.start(&cloning_id);

    let report = match clone_database(&request, &tunnels, &running.progress).await {
        Ok(report) => report,
        Err(CloningError::Cancelled) => {
            return Ok(Json(json!({ "status": "cancelled", "successful": false })));
        }
        Err(error) => invalid!(cloningFailed => error.to_string()),
    };

    let target = request.target;

    db::transaction(async |_| {
        update!(config {
            driver_id: target.driver,
            host: target.host.clone(),
            port: target.port.clone(),
            username: target.username.clone(),
            password: target.password.clone(),
            database: target.database.clone(),
            ssh: None::<crate::ssh::SshSettings>,
            disabled_tables: agent_disabled,
        })
        .await?;

        update!(project {
            status: ProjectStatus::Active
        })
        .await
    })
    .await?;

    Ok(Json(json!({
        "status": report.status,
        "successful": report.successful,
        "report": report,
    })))
}

/// The progress of a cloning, read each second by its page; empty once it is over.
pub async fn progress(
    _project: Project,
    Params((_, cloning_id)): Params<(String, String)>,
    clonings: Inject<Clonings>,
) -> Json<Value> {
    Json(match clonings.poll(&cloning_id) {
        Some(progress) => json!(progress),
        None => json!({}),
    })
}

/// Stop a cloning: its Cancel button, or its page left while it runs.
pub async fn cancel(
    _project: Project,
    Params((_, cloning_id)): Params<(String, String)>,
    clonings: Inject<Clonings>,
) -> NoContent {
    clonings.cancel(&cloning_id);

    NoContent
}

/// Whether both settings reach one database: a clone into its own source would delete its rows.
fn is_same_database(source: &ConnectionSettings, target: &ConnectionSettings) -> bool {
    if source.driver != target.driver {
        return false;
    }

    let host = |settings: &ConnectionSettings| match settings.host.as_deref().map(str::trim) {
        Some("localhost") | Some("") | None => "127.0.0.1".to_owned(),
        Some(host) => host.to_lowercase(),
    };
    let same_file = || match (
        std::fs::canonicalize(&source.database),
        std::fs::canonicalize(&target.database),
    ) {
        (Ok(source), Ok(target)) => source == target,
        _ => source.database == target.database,
    };

    match source.driver {
        crate::models::Driver::Sqlite => same_file(),
        _ => {
            host(source) == host(target)
                && source.port() == target.port()
                && source.database == target.database
                && source.ssh.as_ref().map(|ssh| &ssh.host) == target.ssh.as_ref().map(|ssh| &ssh.host)
        }
    }
}
