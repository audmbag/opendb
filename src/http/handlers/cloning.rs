use laravel::auth::Authenticated;
use laravel::container::Inject;
use laravel::db;
use laravel::http::{Json, NoContent};
use laravel::model::{create, update};
use laravel::prelude::*;
use laravel::routing::Params;
use laravel::validation::{Rules, ValidatesRequest, invalid};
use serde_json::{Value, json};

use std::collections::HashMap;

use crate::cloning::anonymisation::faker::Locale;
use crate::cloning::anonymisation::{AnonymisationRequest, propose};
use crate::cloning::connection::Database;
use crate::cloning::progress::Clonings;
use crate::cloning::schema::DatabaseSchema;
use crate::cloning::{CloningError, CloningOptions, CloningRequest, clone_database};
use crate::http::handlers::driver_config::ConnectionInput;
use crate::models::{ConnectionSettings, DriverConfig, Project, ProjectStatus, User};
use crate::ssh::Tunnels;

/// A clone of the project's database, chosen in the cloning wizard. A draft then works on the clone; a project already
/// open keeps its database, and the clone becomes a new project.
#[laravel::input]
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
    pub anonymisation: Option<AnonymisationInput>,
}

impl ValidatesRequest for CloningInput {
    async fn authorize(request: &Request) -> laravel::Result<bool> {
        request.authenticated().await
    }

    async fn rules(&self, _request: &Request, rules: Rules) -> laravel::Result<Rules> {
        Ok(self.target.password_rules(rules, "cloningDriverConfig.password"))
    }
}

/// The anonymisation chosen in the wizard: without it, or until its automatic proposal is loaded, every value is
/// kept.
#[laravel::input]
pub struct AnonymisationInput {
    #[serde(default)]
    pub automatic: bool,
    /// The language of the page, which the fake names and addresses take.
    pub locale: Option<String>,
    /// The transformation of each column of each table, checked against the source once the cloning starts.
    #[serde(default)]
    pub tables: HashMap<String, HashMap<String, Value>>,
}

impl AnonymisationInput {
    fn request(self) -> Option<AnonymisationRequest> {
        self.automatic.then(|| AnonymisationRequest {
            locale: Locale::from_page(self.locale.as_deref()),
            tables: self.tables,
        })
    }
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

/// Clone the database of the project: a draft then works on the clone, a project already open opens it as a new
/// project, named after it. A failed table is in the report; a cloning that can't start is a validation error.
pub async fn store(
    user: Authenticated<User>,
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
    let target = input.target.settings(&user).await?;

    if is_same_database(&source, &target) {
        invalid!(cloningFailed => "requests.cloning.same_database");
    }

    let CloningInput {
        cloning_id,
        target: target_input,
        options,
        agent_disabled,
        cloning_disabled,
        anonymisation,
    } = input.into_inner();
    let request = CloningRequest {
        source,
        target,
        create_database: target_input.creates_database(),
        options: options
            .as_ref()
            .map_or_else(CloningOptions::default, OptionsInput::options),
        excluded: cloning_disabled,
        anonymisation: anonymisation.and_then(AnonymisationInput::request),
    };
    let running = clonings.start(&cloning_id);

    let report = match clone_database(&request, &tunnels, &running.progress).await {
        Ok(report) => report,
        Err(CloningError::Cancelled) => {
            return Ok(Json(json!({ "status": "cancelled", "successful": false })));
        }
        Err(CloningError::Anonymisation(error)) => invalid!(error.field() => error.message()),
        Err(error) => invalid!(cloningFailed => error.to_string()),
    };

    let target = request.target;
    let project_id = match project.status {
        ProjectStatus::Draft => {
            db::transaction(async |_| {
                config.save_settings(&target).await?;
                update!(config {
                    disabled_tables: agent_disabled
                })
                .await?;

                update!(project {
                    status: ProjectStatus::Active
                })
                .await
            })
            .await?;

            project.id
        }
        _ => {
            let name = clone_name(&project.name).await?;

            db::transaction(async |_| {
                let clone = create!(Project {
                    user_id: user.id,
                    name,
                    description: project.description.clone(),
                    path: project.path.clone(),
                    status: ProjectStatus::Active,
                })
                .await?;
                create!(DriverConfig {
                    project_id: clone.id,
                    driver_id: target.driver,
                    host: target.host.clone(),
                    port: target.port.clone(),
                    username: target.username.clone(),
                    password: target.password.clone(),
                    database: target.database.clone(),
                    disabled_tables: agent_disabled,
                })
                .await?;

                Ok::<_, laravel::Error>(clone.id)
            })
            .await?
        }
    };

    Ok(Json(json!({
        "status": report.status,
        "successful": report.successful,
        "report": report,
        "projectId": project_id,
    })))
}

/// The name of a project cloned from `name`, free among the projects: « name (clone) », then « name (clone 2) »…
async fn clone_name(name: &str) -> laravel::Result<String> {
    for number in 1.. {
        let candidate = match number {
            1 => format!("{name} (clone)"),
            _ => format!("{name} (clone {number})"),
        };

        if Project::query().filter(Project::name.eq(&candidate)).count().await? == 0 {
            return Ok(candidate);
        }
    }

    unreachable!("the names of the projects are finite")
}

/// The automatic anonymisation proposed for the project's database: the personal data recognized by the names of its
/// columns, and what each column may become. A database that does not answer is an error of the field `connection`.
pub async fn anonymisation(project: Project, tunnels: Inject<Tunnels>) -> laravel::Result<Json<Value>> {
    let config = DriverConfig::query()
        .filter(DriverConfig::project_id.eq(project.id))
        .first_or_fail()
        .await?;
    let schema = async {
        let mut database = Database::open(&config.settings(), &tunnels, false).await?;
        let schema = DatabaseSchema::read(&mut database).await;

        database.close().await;

        Ok::<_, CloningError>(schema?)
    };

    match schema.await {
        Ok(schema) => Ok(Json(json!({ "data": propose(&schema) }))),
        Err(error) => invalid!(connection => error.to_string()),
    }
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
            source.normalized_host() == target.normalized_host()
                && source.port() == target.port()
                && source.database == target.database
                && source.ssh.as_ref().map(|ssh| &ssh.host) == target.ssh.as_ref().map(|ssh| &ssh.host)
        }
    }
}
