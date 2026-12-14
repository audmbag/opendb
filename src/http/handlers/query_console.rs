//! The console of the Tables page: the statements the user types, run with the first rows of each result, and the
//! statements the agent writes from what the user describes, to be read before they run them.

use laravel::auth::Authenticated;
use laravel::container::Inject;
use laravel::http::Json;
use laravel::prelude::*;
use laravel::validation::invalid;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::ai::instructions::AccessMode;
use crate::ai::tools::Toolbox;
use crate::http::handlers::sql_editor::{body, check_bindings, check_sql};
use crate::http::handlers::tables::respond;
use crate::models::{DriverConfig, Project, Provider, User};
use crate::privileges::TableAccess;
use crate::query_console::run::{self, Bindings, ROW_LIMIT, RunOptions};
use crate::query_console::writer::{self, WriteRequest};
use crate::ssh::Tunnels;
use crate::tables::{Browser, Schemas};

pub(crate) use crate::http::handlers::conversations::selected_provider;

#[derive(Deserialize)]
struct ConsoleInput {
    #[serde(default)]
    sql: String,
}

/// Run the statements typed in the console, with the first rows of each result. Like the editor, the console of a
/// read-only project runs only reads.
pub async fn run(
    project: Project,
    Authenticated(user): Authenticated<User>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let input: ConsoleInput = body(&request)?;

    check_sql(&input.sql)?;

    let config = DriverConfig::query()
        .filter(DriverConfig::project_id.eq(project.id))
        .first_or_fail()
        .await?;
    let mut browser = match Browser::open_for(&config, &user, &tunnels, &schemas, false).await {
        Ok(browser) => browser,
        Err(error) => return respond::<()>(Err(error)),
    };
    let options = RunOptions {
        read_only: config.read_only,
        ..RunOptions::default()
    };
    let result = run::run(&mut browser, &input.sql, &options, ROW_LIMIT).await;

    if let Ok(console_run) = &result
        && console_run.schema_changed
    {
        let _ = browser.refresh(&config, &schemas).await;
    }

    browser.close().await;

    match result {
        Ok(console_run) => {
            let mut data = serde_json::to_value(&console_run).unwrap_or_default();

            data["schemaChanged"] = json!(console_run.schema_changed);

            Ok(Json(json!({ "data": data })))
        }
        Err(error) => invalid!(query => error.to_string()),
    }
}

#[derive(Deserialize)]
struct CheckInput {
    #[serde(default)]
    sql: String,
    #[serde(default)]
    bindings: Bindings,
}

/// Whether the user may run every statement of the script, asked before a statement that may lose data is confirmed:
/// a refused script then runs at once, to show why, without having been confirmed for nothing. Nothing runs here.
pub async fn check(
    project: Project,
    Authenticated(user): Authenticated<User>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let input: CheckInput = body(&request)?;

    check_sql(&input.sql)?;
    check_bindings(&input.bindings)?;

    let config = DriverConfig::query()
        .filter(DriverConfig::project_id.eq(project.id))
        .first_or_fail()
        .await?;
    let browser = match Browser::open_for(&config, &user, &tunnels, &schemas, false).await {
        Ok(browser) => browser,
        Err(error) => return respond::<()>(Err(error)),
    };
    let options = RunOptions {
        bindings: input.bindings,
        read_only: config.read_only,
        ..RunOptions::default()
    };
    let refused = run::check(&browser, &input.sql, &options);

    browser.close().await;

    match refused {
        Ok(refusal) => Ok(Json(json!({ "data": { "refused": refusal.is_some() } }))),
        Err(error) => invalid!(query => error.to_string()),
    }
}

#[laravel::input]
#[validate(authenticated)]
pub struct WriteInput {
    #[validate(required.message("validation.required"))]
    pub provider: String,
    #[validate(required.message("validation.required"))]
    pub model: String,
    pub locale: Option<String>,
    #[validate(
        required.message("validation.required"),
        max_length(2000).message(r#"{"key":"validation.max.string","params":{"max":":max"}}"#),
    )]
    pub prompt: String,
    #[validate(max_length(1_000_000).message(r#"{"key":"validation.max.string","params":{"max":":max"}}"#))]
    pub script: Option<String>,
}

/// The statements the user describes, written by the agent to be put in the console. Only the tables the agent may
/// read are named to it.
pub async fn write(
    project: Project,
    Authenticated(user): Authenticated<User>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
    Valid(input): Valid<WriteInput>,
) -> laravel::Result<Json<Value>> {
    let provider: Provider = selected_provider(&input.provider, &input.model).await?;
    let config = DriverConfig::query()
        .filter(DriverConfig::project_id.eq(project.id))
        .first_or_fail()
        .await?;
    let tables = match Browser::open_for(&config, &user, &tunnels, &schemas, false).await {
        Ok(browser) => {
            let disabled = config.disabled_tables.as_deref().map_or(&[][..], Vec::as_slice);
            let tables: Vec<String> = browser
                .visible_tables()
                .map(|table| table.name.clone())
                .filter(|name| !disabled.contains(name))
                .collect();

            browser.close().await;

            tables
        }
        Err(error) => return respond::<()>(Err(error)),
    };
    let written = writer::write(
        WriteRequest {
            driver: config.driver_id,
            prompt: &input.prompt,
            script: input.script.as_deref().unwrap_or_default(),
            tables: &tables,
            locale: input.locale.as_deref(),
            read_only: config.read_only,
        },
        &provider,
        &input.model,
        toolbox_for(&config, &user, &tunnels, &schemas).await?,
    )
    .await;

    match written {
        Ok(written) => Ok(Json(json!({ "data": written }))),
        Err(error) => invalid!(ai => error.0.to_string()),
    }
}

/// The tools of a helper of the agent: they read the schema of the database, without the tables it may not read.
pub(crate) async fn toolbox_for(
    config: &DriverConfig,
    user: &User,
    tunnels: &Inject<Tunnels>,
    schemas: &Inject<Schemas>,
) -> laravel::Result<Toolbox> {
    let access = TableAccess::of(user, &config.project_id.to_string()).await?;

    Ok(Toolbox::new(
        AccessMode::ReadOnly,
        Some(config.clone()),
        tunnels.clone().into(),
        schemas.clone().into(),
    )
    .with_access(access))
}
