//! The SQL editor of a project: its page, the runs of its tabs, kept in the history, their next rows, plans and
//! downloads, the interruption of a run, the review of a statement by the agent, and the .sql files, folders and
//! snippets of the user. The bodies holding SQL are read as sent: an empty value is not NULL, and the spaces of a file
//! are its content.

use std::collections::HashMap;

use laravel::auth::Authenticated;
use laravel::container::Inject;
use laravel::http::{Download, Json};
use laravel::inertia::{self, Page, props};
use laravel::model::update;
use laravel::prelude::*;
use laravel::validation::invalid;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};

use crate::ai::tools::bindings::{self, BoundQuery};
use crate::ai::tools::statement;
use crate::cloning::schema::DatabaseSchema;
use crate::http::handlers::project_home::project_page;
use crate::http::handlers::query_console::{selected_provider, toolbox_for};
use crate::http::handlers::tables::respond;
use crate::models::{DriverConfig, HistoryRecord, Project, ProjectPolicy, QueryHistoryEntry, User};
use crate::privileges::Privilege;
use crate::query_console::export::{self, ResultFormat};
use crate::query_console::run::{self, Bindings, ConsoleRun, ROW_LIMIT, RunOptions, TransactionMode};
use crate::query_console::running::RunningQueries;
use crate::query_console::source;
use crate::query_plan::{self, PlanRequest};
use crate::sql_editor::files::{FileError, SqlFiles, Workspace};
use crate::sql_editor::review::{self, ReviewMode, ReviewRequest};
use crate::sql_editor::snippets::{self, Snippet};
use crate::sql_editor::untitled;
use crate::ssh::Tunnels;
use crate::tables::{Browser, Schemas, TableError, structure};

/// The longest script, and the longest value of a parameter.
const MAX_SQL: usize = 1_000_000;
const MAX_BINDING: usize = 100_000;

/// The SQL editor: the .sql files of the user opened in tabs, the tables of the database to explore, and the columns
/// of every table for the completion, sent once the page is shown.
pub async fn index(
    project: Project,
    Authenticated(user): Authenticated<User>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
) -> laravel::Result<Page> {
    let workspace = Workspace::new(&project.path, user.id);
    let (page, config) = project_page(project, &user).await?;
    let config = config.ok_or_else(|| laravel::abort(404))?;
    let disabled_tables = config.disabled_tables.as_deref().map_or(&[][..], Vec::as_slice);

    let schema = match Browser::open_for(&config, &user, &tunnels, &schemas, true).await {
        Ok(browser) => {
            // The schema already lacks the tables out of the user's reach.
            let schema = browser.visible_schema();

            browser.close().await;

            Some(schema)
        }
        Err(_) => None,
    };
    let tables = schema
        .as_deref()
        .map(|schema| structure::summaries(schema, disabled_tables, &[]))
        .unwrap_or_default();

    Ok(inertia::render(
        "projects/sql-editor/index",
        props! {
            "project" => page,
            "tables" => tables,
            "files" => SqlFiles::new(workspace.clone()).tree().await,
            "readOnly" => config.read_only,
            "snippets" => snippets::read(&workspace).await,
            "completion" => inertia::defer(async move || completion(schema.as_deref())),
        },
    ))
}

/// The names of the columns of each table, for the completion of the editor.
pub fn completion(schema: Option<&DatabaseSchema>) -> Map<String, Value> {
    schema
        .map(|schema| {
            schema
                .tables
                .iter()
                .map(|table| {
                    let columns = table.columns.iter().map(|column| json!(column.name)).collect();

                    (table.name.clone(), Value::Array(columns))
                })
                .collect()
        })
        .unwrap_or_default()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RunInput {
    #[serde(default)]
    sql: String,
    file: Option<String>,
    #[serde(default)]
    bindings: Bindings,
    mode: Option<TransactionMode>,
    run_id: Option<String>,
}

/// The statements of the tab, with the values of their `:name` parameters, in the chosen transaction, then kept in the
/// history. The id the editor gives to the run lets another request interrupt it. Read-only, only reads run, and no
/// result can be changed.
pub async fn run(
    project: Project,
    Authenticated(user): Authenticated<User>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
    running: Inject<RunningQueries>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let input: RunInput = body(&request)?;

    check_sql(&input.sql)?;
    check_bindings(&input.bindings)?;

    if input.run_id.as_ref().is_some_and(|id| id.len() > 64) {
        invalid!(runId => "validation.uuid");
    }

    let config = config_of(&project).await?;
    let mut browser = match Browser::open_for(&config, &user, &tunnels, &schemas, false).await {
        Ok(browser) => browser,
        Err(error) => return respond::<()>(Err(error)),
    };
    let options = RunOptions {
        bindings: input.bindings.clone(),
        mode: input.mode.unwrap_or_default(),
        read_only: config.read_only,
    };
    let guard = match &input.run_id {
        Some(run_id) => running.start(project.id, run_id, &mut browser.database).await,
        None => None,
    };
    let result = run::run(&mut browser, &input.sql, &options, ROW_LIMIT).await;

    drop(guard);

    let console_run = match result {
        Ok(console_run) => console_run,
        Err(error) => {
            browser.close().await;

            invalid!(query => error.to_string());
        }
    };

    if console_run.schema_changed {
        let _ = browser.refresh(&config, &schemas).await;
    }

    QueryHistoryEntry::record(
        project.id,
        user.id,
        history_record(input.file, &input.sql, &console_run),
    )
    .await?;

    let driver = browser.database.driver();
    let mut data = serde_json::to_value(&console_run).unwrap_or_default();

    if let Some(results) = data["results"].as_array_mut() {
        for (result, ran) in results.iter_mut().zip(&console_run.results) {
            // Read-only, or without UPDATE on its table, a result is never changed.
            let source = match &ran.columns {
                Some(columns) if !config.read_only => {
                    source::detect_sql(&browser.schema, &ran.statement, &input.bindings, driver, columns)
                        .filter(|source| browser.require(Privilege::Update, Some(&source.table)).is_ok())
                }
                _ => None,
            };

            result["source"] = json!(source);
        }
    }

    data["readOnly"] = json!(config.read_only);
    data["schemaChanged"] = json!(console_run.schema_changed);

    browser.close().await;

    Ok(Json(json!({ "data": data })))
}

/// What the run leaves in the history: the statements that ran, the refused one included, and what the last one gave.
fn history_record(file: Option<String>, sql: &str, console_run: &ConsoleRun) -> HistoryRecord {
    let last = console_run.results.last();
    let count = |value: usize| i64::try_from(value).unwrap_or(i64::MAX);

    HistoryRecord {
        file,
        sql: sql.trim().to_owned(),
        succeeded: console_run.error.is_none(),
        statements: count(console_run.results.len() + usize::from(console_run.error.is_some())),
        rows: last.and_then(|last| match last.columns {
            Some(_) => Some(count(last.rows.len())),
            None => last
                .affected
                .map(|affected| i64::try_from(affected).unwrap_or(i64::MAX)),
        }),
        duration: console_run
            .results
            .iter()
            .map(|result| i64::try_from(result.duration).unwrap_or(0))
            .sum(),
        error: console_run.error.as_ref().map(|error| error.message.clone()),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CancelInput {
    #[serde(default)]
    run_id: String,
}

/// Interrupt a run of the editor still in progress: it then ends with the error of the database.
pub async fn cancel(
    project: Project,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
    running: Inject<RunningQueries>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let input: CancelInput = body(&request)?;

    if input.run_id.is_empty() {
        invalid!(runId => "validation.required");
    }

    let config = config_of(&project).await?;
    let mut browser = match Browser::open(&config, &tunnels, &schemas, false).await {
        Ok(browser) => browser,
        Err(error) => return respond::<()>(Err(error)),
    };
    let cancelled = running.cancel(project.id, &input.run_id, &mut browser.database).await;

    browser.close().await;

    match cancelled {
        Ok(()) => Ok(Json(json!({ "data": [] }))),
        Err(error) => invalid!(query => error.to_string()),
    }
}

#[derive(Deserialize)]
struct RowsInput {
    #[serde(default)]
    sql: String,
    #[serde(default)]
    bindings: Bindings,
    offset: Option<usize>,
}

/// The rows of a SELECT after the ones already shown, to scroll beyond the first thousand.
pub async fn rows(
    project: Project,
    Authenticated(user): Authenticated<User>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let input: RowsInput = body(&request)?;

    check_sql(&input.sql)?;
    check_bindings(&input.bindings)?;

    let Some(offset) = input.offset else {
        invalid!(offset => "validation.required");
    };
    let config = config_of(&project).await?;
    let mut browser = match Browser::open_for(&config, &user, &tunnels, &schemas, false).await {
        Ok(browser) => browser,
        Err(error) => return respond::<()>(Err(error)),
    };
    let rows = match browser.assert_query_allowed(&input.sql) {
        Ok(()) => run::page(&mut browser.database, &input.sql, &input.bindings, offset).await,
        Err(denial) => Err(denial.message()),
    };

    browser.close().await;

    match rows {
        Ok(rows) => Ok(Json(json!({ "data": { "rows": rows } }))),
        Err(error) => invalid!(query => error),
    }
}

#[derive(Deserialize)]
struct ExplainInput {
    #[serde(default)]
    sql: String,
    #[serde(default)]
    bindings: Bindings,
}

/// The execution plan of the statement under the cursor, computed without running it, as the chat shows it.
pub async fn explain(
    project: Project,
    Authenticated(user): Authenticated<User>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let input: ExplainInput = body(&request)?;

    check_sql(&input.sql)?;
    check_bindings(&input.bindings)?;

    let config = config_of(&project).await?;
    let mut browser = match Browser::open_for(&config, &user, &tunnels, &schemas, false).await {
        Ok(browser) => browser,
        Err(error) => return respond::<()>(Err(error)),
    };
    if let Err(denial) = browser.assert_query_allowed(&input.sql) {
        browser.close().await;

        invalid!(query => denial.message());
    }

    let values = plan_bindings(&input.sql, &input.bindings);
    let hidden = browser.out_of_reach().to_vec();
    let plan = query_plan::explain(
        &mut browser.database,
        &browser.schema.clone(),
        PlanRequest {
            project_id: project.id,
            conversation_id: None,
            sql: &input.sql,
            bindings: Some(&values),
            hidden_tables: &hidden,
        },
    )
    .await;

    browser.close().await;

    match plan {
        Ok(plan) => Ok(Json(json!({ "data": plan.normalized() }))),
        Err(error) => invalid!(query => error.message),
    }
}

/// The values of the parameters the statement names: a missing one is left out, for the plan to report it.
fn plan_bindings(sql: &str, values: &Bindings) -> Value {
    let named: Map<String, Value> = bindings::parameter_names(sql)
        .into_iter()
        .filter_map(|name| {
            let value = values.get(&name)?.clone().map_or(Value::Null, Value::String);

            Some((name, value))
        })
        .collect();

    Value::Object(named)
}

#[derive(Deserialize)]
struct ExportInput {
    #[serde(default)]
    sql: String,
    #[serde(default)]
    format: String,
    name: Option<String>,
    #[serde(default)]
    bindings: Bindings,
}

/// Every row of a SELECT of the editor, streamed as CSV or JSON. The database reads the statement before the download
/// starts, so that a refused query is reported as an error instead of an empty file.
pub async fn export(
    project: Project,
    Authenticated(user): Authenticated<User>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
    request: Request,
) -> laravel::Result<Download> {
    let input: ExportInput = body(&request)?;

    check_sql(&input.sql)?;
    check_bindings(&input.bindings)?;

    let Some(format) = ResultFormat::named(&input.format) else {
        invalid!(format => "validation.in");
    };
    let config = config_of(&project).await?;
    let mut browser = match Browser::open_for(&config, &user, &tunnels, &schemas, false).await {
        Ok(browser) => browser,
        Err(error) => return Err(respond::<()>(Err(error)).err().unwrap_or_else(|| laravel::abort(500))),
    };
    let allowed = browser
        .assert_query_allowed(&input.sql)
        .map_err(TableError::from)
        .and_then(|()| browser.require_on_query(Privilege::Export, &input.sql));

    if let Err(error) = allowed {
        browser.close().await;

        return Err(respond::<()>(Err(error)).err().unwrap_or_else(|| laravel::abort(500)));
    }

    let driver = browser.database.driver();
    let prepared = match run::select(&input.sql, &input.bindings, driver) {
        Ok(query) => statement::columns(&mut browser.database, &query)
            .await
            .map(|columns| (query, columns)),
        Err(error) => Err(error),
    };
    let (query, columns): (BoundQuery, Vec<String>) = match prepared {
        Ok(prepared) => prepared,
        Err(error) => {
            browser.close().await;

            invalid!(query => error);
        }
    };
    let stem = input
        .name
        .as_deref()
        .map(|name| name.rsplit('/').next().unwrap_or(name))
        .map(|name| name.strip_suffix(".sql").unwrap_or(name).slug())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "resultat".to_owned());
    let rows = export::rows(browser.database, query, columns, format);

    Ok(Download::try_stream(format!("{stem}.{}", format.extension()), rows))
}

#[laravel::input]
#[validate(authenticated)]
#[serde(rename_all = "camelCase")]
pub struct ReadOnlyInput {
    #[validate(required.message("validation.required"))]
    pub read_only: bool,
}

/// Only reads run in the editor of a read-only project, and their results cannot be changed.
pub async fn read_only(
    project: Project,
    Authenticated(user): Authenticated<User>,
    Valid(input): Valid<ReadOnlyInput>,
) -> laravel::Result<Json<Value>> {
    user.authorize(ProjectPolicy::update, &project).await?;

    let mut config = config_of(&project).await?;
    let read_only = input.read_only;

    update!(config { read_only }).await?;

    Ok(Json(json!({ "data": { "readOnly": read_only } })))
}

#[laravel::input]
#[validate(authenticated)]
pub struct ReviewInput {
    #[validate(required.message("validation.required"))]
    pub provider: String,
    #[validate(required.message("validation.required"))]
    pub model: String,
    pub locale: Option<String>,
    #[validate(required.message("validation.required"))]
    pub mode: ReviewMode,
    #[validate(
        required.message("validation.required"),
        max_length(100_000).message(r#"{"key":"validation.max.string","params":{"max":":max"}}"#),
    )]
    pub sql: String,
    #[validate(max_length(5000).message(r#"{"key":"validation.max.string","params":{"max":":max"}}"#))]
    pub error: Option<String>,
}

/// A statement of the editor read by the agent: fixed after the error the database gave, explained, or made faster
/// with its execution plan. The agent reads only the tables it may read.
pub async fn review(
    project: Project,
    Authenticated(user): Authenticated<User>,
    tunnels: Inject<Tunnels>,
    schemas: Inject<Schemas>,
    Valid(input): Valid<ReviewInput>,
) -> laravel::Result<Json<Value>> {
    if input.mode == ReviewMode::Fix && input.error.as_deref().is_none_or(str::is_empty) {
        invalid!(error => r#"{"key":"validation.required_if","params":{"other":"mode","value":"fix"}}"#);
    }

    let provider = selected_provider(&input.provider, &input.model).await?;
    let config = config_of(&project).await?;
    let plan = match input.mode {
        ReviewMode::Optimize => optimize_plan(&project, &config, &user, &tunnels, &schemas, &input.sql).await,
        _ => None,
    };
    let toolbox = toolbox_for(&config, &user, &tunnels, &schemas).await?;
    let reviewed = review::review(
        ReviewRequest {
            driver: config.driver_id,
            mode: input.mode,
            sql: &input.sql,
            error: input.error.as_deref(),
            plan: plan.as_ref(),
            locale: input.locale.as_deref(),
        },
        &provider,
        &input.model,
        toolbox,
    )
    .await;

    match reviewed {
        Ok(reviewed) => Ok(Json(json!({ "data": reviewed }))),
        Err(error) => invalid!(ai => error.0.to_string()),
    }
}

/// The summary of the plan the agent optimizes from, or none when the statement has no plan, like an UPDATE.
async fn optimize_plan(
    project: &Project,
    config: &DriverConfig,
    user: &User,
    tunnels: &Tunnels,
    schemas: &Schemas,
    sql: &str,
) -> Option<Value> {
    let mut browser = Browser::open_for(config, user, tunnels, schemas, false).await.ok()?;

    if browser.assert_query_allowed(sql).is_err() {
        browser.close().await;

        return None;
    }

    let schema = browser.schema.clone();
    let hidden = browser.out_of_reach().to_vec();
    let plan = query_plan::explain(
        &mut browser.database,
        &schema,
        PlanRequest {
            project_id: project.id,
            conversation_id: None,
            sql,
            bindings: None,
            hidden_tables: &hidden,
        },
    )
    .await;

    browser.close().await;

    plan.ok().map(|plan| query_plan::summarize(&plan))
}

#[laravel::query]
pub struct HistorySearch {
    #[default]
    #[validate(max_length(200).message(r#"{"key":"validation.max.string","params":{"max":":max"}}"#))]
    pub search: String,
}

/// The scripts the user ran in the editor of the project, the most recent first. No other user sees them.
pub async fn history(
    project: Project,
    Authenticated(user): Authenticated<User>,
    Query(query): Query<HistorySearch>,
) -> laravel::Result<Json<Value>> {
    let entries = QueryHistoryEntry::search(project.id, user.id, Some(query.search.trim())).await?;
    let data: Vec<Value> = entries
        .into_iter()
        .map(|entry| {
            json!({
                "id": entry.id,
                "file": entry.file,
                "sql": entry.sql,
                "succeeded": entry.succeeded,
                "statements": entry.statements,
                "rows": entry.rows,
                "duration": entry.duration,
                "error": entry.error,
                "createdAt": entry.created_at,
            })
        })
        .collect();

    Ok(Json(json!({ "data": data })))
}

pub async fn clear_history(project: Project, Authenticated(user): Authenticated<User>) -> laravel::Result<Json<Value>> {
    QueryHistoryEntry::clear(project.id, user.id).await?;

    Ok(Json(json!({ "data": [] })))
}

pub async fn snippets(project: Project, Authenticated(user): Authenticated<User>) -> laravel::Result<Json<Value>> {
    let workspace = Workspace::new(&project.path, user.id);

    Ok(Json(json!({ "data": snippets::read(&workspace).await })))
}

#[derive(Deserialize)]
struct SnippetsInput {
    #[serde(default)]
    snippets: Vec<Snippet>,
    #[serde(default)]
    hidden: Vec<String>,
}

/// The whole configuration replaces the previous one: the panel always sends every snippet.
pub async fn update_snippets(
    project: Project,
    Authenticated(user): Authenticated<User>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let input: SnippetsInput = body(&request)?;
    let errors = snippets::errors(&input.snippets, &input.hidden);

    if !errors.is_empty() {
        let mut invalid = laravel::validation::InvalidInput::new();

        for (field, message) in errors {
            invalid.add(field, message);
        }

        return Err(invalid.into());
    }

    let workspace = Workspace::new(&project.path, user.id);

    if let Err(error) = snippets::write(&workspace, &input.snippets, &input.hidden).await {
        return file_error("snippets", &error);
    }

    Ok(Json(json!({ "data": snippets::read(&workspace).await })))
}

#[derive(Deserialize)]
pub struct FilePath {
    file: String,
}

#[derive(Deserialize)]
pub struct FolderPath {
    folder: String,
}

pub async fn files(project: Project, Authenticated(user): Authenticated<User>) -> laravel::Result<Json<Value>> {
    Ok(Json(json!({ "data": editor_files(&project, &user).tree().await })))
}

#[derive(Deserialize)]
struct NewFileInput {
    sql: Option<String>,
    folder: Option<String>,
    locale: Option<String>,
}

/// A new file in the given folder, empty or holding the query the editor opens it with, like a table clicked while no
/// tab is open.
pub async fn store_file(
    project: Project,
    Authenticated(user): Authenticated<User>,
    request: Request,
) -> laravel::Result<(StatusCode, Json<Value>)> {
    let input: NewFileInput = body(&request)?;
    let sql = input.sql.unwrap_or_default();

    check_length("sql", &sql, MAX_SQL)?;

    let created = editor_files(&project, &user)
        .create(&sql, input.folder.as_deref(), &untitled(input.locale.as_deref(), false))
        .await;

    created_or_error(created)
}

pub async fn show_file(
    project: Project,
    Authenticated(user): Authenticated<User>,
    Params(path): Params<FilePath>,
) -> laravel::Result<Json<Value>> {
    file_result(editor_files(&project, &user).read(&path.file).await)
}

#[derive(Deserialize)]
struct WriteFileInput {
    sql: Option<String>,
    version: Option<String>,
}

/// The content of the tab, saved as the user types. The version read by the tab protects a change made outside the
/// editor.
pub async fn update_file(
    project: Project,
    Authenticated(user): Authenticated<User>,
    Params(path): Params<FilePath>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let input: WriteFileInput = body(&request)?;
    let sql = input.sql.unwrap_or_default();

    check_length("sql", &sql, MAX_SQL)?;

    file_result(
        editor_files(&project, &user)
            .write(&path.file, &sql, input.version.as_deref())
            .await,
    )
}

#[laravel::input]
#[validate(authenticated)]
pub struct RenameInput {
    #[validate(
        required.message("validation.required"),
        max_length(1024).message(r#"{"key":"validation.max.string","params":{"max":":max"}}"#),
    )]
    pub name: String,
}

/// The new path of the file: a new name, or another folder when it is dropped on one.
pub async fn rename_file(
    project: Project,
    Authenticated(user): Authenticated<User>,
    Params(path): Params<FilePath>,
    Valid(input): Valid<RenameInput>,
) -> laravel::Result<Json<Value>> {
    file_result(editor_files(&project, &user).rename(&path.file, &input.name).await)
}

pub async fn destroy_file(
    project: Project,
    Authenticated(user): Authenticated<User>,
    Params(path): Params<FilePath>,
) -> laravel::Result<Json<Value>> {
    file_result(
        editor_files(&project, &user)
            .delete(&path.file)
            .await
            .map(|()| json!([])),
    )
}

#[derive(Deserialize)]
struct NewFolderInput {
    parent: Option<String>,
    locale: Option<String>,
}

/// A new folder, in the given folder or at the root of the files of the editor.
pub async fn store_folder(
    project: Project,
    Authenticated(user): Authenticated<User>,
    request: Request,
) -> laravel::Result<(StatusCode, Json<Value>)> {
    let input: NewFolderInput = body(&request)?;
    let created = editor_files(&project, &user)
        .create_folder(input.parent.as_deref(), &untitled(input.locale.as_deref(), true))
        .await;

    created_or_error(created)
}

pub async fn rename_folder(
    project: Project,
    Authenticated(user): Authenticated<User>,
    Params(path): Params<FolderPath>,
    Valid(input): Valid<RenameInput>,
) -> laravel::Result<Json<Value>> {
    file_result(
        editor_files(&project, &user)
            .rename_folder(&path.folder, &input.name)
            .await,
    )
}

/// The folder and everything it holds.
pub async fn destroy_folder(
    project: Project,
    Authenticated(user): Authenticated<User>,
    Params(path): Params<FolderPath>,
) -> laravel::Result<Json<Value>> {
    file_result(
        editor_files(&project, &user)
            .delete_folder(&path.folder)
            .await
            .map(|()| json!([])),
    )
}

fn editor_files(project: &Project, user: &User) -> SqlFiles {
    SqlFiles::new(Workspace::new(&project.path, user.id))
}

fn file_result<T: serde::Serialize>(result: Result<T, FileError>) -> laravel::Result<Json<Value>> {
    match result {
        Ok(data) => Ok(Json(json!({ "data": data }))),
        Err(error) => file_error("file", &error),
    }
}

fn created_or_error<T: serde::Serialize>(result: Result<T, FileError>) -> laravel::Result<(StatusCode, Json<Value>)> {
    match result {
        Ok(data) => Ok((StatusCode::CREATED, Json(json!({ "data": data })))),
        Err(error) => file_error("file", &error).map(|json| (StatusCode::OK, json)),
    }
}

/// The error of a file, with its status, shaped as a validation error so that the page shows it where it belongs.
pub(crate) fn file_error(field: &str, error: &FileError) -> laravel::Result<Json<Value>> {
    if error.status == 422 {
        let mut errors = laravel::validation::InvalidInput::new();

        errors.add(field.to_owned(), error.message());

        return Err(errors.into());
    }

    Err(laravel::abort_with(error.status, error.message()))
}

async fn config_of(project: &Project) -> laravel::Result<DriverConfig> {
    DriverConfig::query()
        .filter(DriverConfig::project_id.eq(project.id))
        .first_or_fail()
        .await
}

/// The JSON body as it was sent, before the middleware trims its texts and turns the empty ones into NULL.
pub(crate) fn body<T: DeserializeOwned>(request: &Request) -> laravel::Result<T> {
    let body = request.content().map_or(&b""[..], |body| body.as_ref());
    let body = if body.is_empty() { &b"{}"[..] } else { body };

    match serde_json::from_slice(body) {
        Ok(input) => Ok(input),
        Err(_) => invalid!(body => "validation.json"),
    }
}

pub(crate) fn check_sql(sql: &str) -> laravel::Result<()> {
    if sql.trim().is_empty() {
        invalid!(sql => "validation.required");
    }

    check_length("sql", sql, MAX_SQL)
}

fn check_bindings(bindings: &HashMap<String, Option<String>>) -> laravel::Result<()> {
    for (name, value) in bindings {
        if let Some(value) = value {
            check_length(&format!("bindings.{name}"), value, MAX_BINDING)?;
        }
    }

    Ok(())
}

fn check_length(field: &str, value: &str, max: usize) -> laravel::Result<()> {
    if value.chars().count() > max {
        let mut errors = laravel::validation::InvalidInput::new();

        errors.add(
            field.to_owned(),
            json!({ "key": "validation.max.string", "params": { "max": max } }).to_string(),
        );

        return Err(errors.into());
    }

    Ok(())
}
