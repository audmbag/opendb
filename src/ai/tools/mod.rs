//! The tools of the agent: what it may read of the project's database, in the mode the user chose. A tool answers with
//! text the model reads, a failure included, so that the model corrects its call rather than guessing a result.

pub mod bindings;
pub mod english;
pub mod guards;
pub mod statement;

use std::sync::Arc;

use genai::chat::Tool;
use laravel::str::Uuid;
use serde_json::{Value, json};

use crate::ai::artifacts::{self, ArtifactError, SelectQuery};
use crate::ai::instructions::AccessMode;
use crate::ai::tools::bindings::BoundQuery;
use crate::ai::tools::english::message;
use crate::cloning::schema::{DatabaseSchema, TableSchema};
use crate::models::{Driver, DriverConfig};
use crate::query_plan;
use crate::ssh::Tunnels;
use crate::tables::structure::{self, TableOutline};
use crate::tables::{Browser, Schemas};

/// The steps the agent may take to answer, and the rows a query gives it, until the user chooses them in the Agent
/// section of their settings.
pub const MAX_STEPS: usize = 15;
pub const MAX_ROWS: usize = 200;

const NO_DATABASE: &str = "The project has no database to connect to.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentTool {
    ReadQuery,
    DatabaseSchema,
    FocusTable,
    ListTables,
    ShowQueryResults,
    ShowKpis,
    ShowChart,
    ProfileTable,
    ShowRecord,
    ExplainQuery,
}

impl AgentTool {
    const ALL: [Self; 10] = [
        Self::ReadQuery,
        Self::DatabaseSchema,
        Self::FocusTable,
        Self::ListTables,
        Self::ShowQueryResults,
        Self::ShowKpis,
        Self::ShowChart,
        Self::ProfileTable,
        Self::ShowRecord,
        Self::ExplainQuery,
    ];

    /// The tools of the mode. Both read for now: the tools that write come with the approval of the user.
    pub fn for_mode(_mode: AccessMode) -> Vec<Self> {
        Self::ALL.to_vec()
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::ReadQuery => "ReadQuery",
            Self::DatabaseSchema => "DatabaseSchema",
            Self::FocusTable => "FocusTable",
            Self::ListTables => "ListTables",
            Self::ShowQueryResults => "ShowQueryResults",
            Self::ShowKpis => "ShowKpis",
            Self::ShowChart => "ShowChart",
            Self::ProfileTable => "ProfileTable",
            Self::ShowRecord => "ShowRecord",
            Self::ExplainQuery => "ExplainQuery",
        }
    }

    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|tool| tool.name() == name)
    }

    fn description(self) -> String {
        match self {
            Self::ReadQuery => format!(
                "Runs a read-only SQL query (SELECT, WITH, EXPLAIN, SHOW or DESCRIBE) on the current database and returns \
                the rows obtained. For a SELECT query, always add a LIMIT of {MAX_ROWS} and tell the user clearly that \
                the result is truncated when it says so."
            ),
            Self::DatabaseSchema => "Describes the complete structure of the database: every table, its columns and its \
                relations, in a single call. This tool is costly in context and must NEVER be used as the starting point \
                of an exploration. Keep it for explicit requests of a complete overview or of a global documentation of \
                the database (e.g. \"show me the whole structure of the database\", \"document the complete schema\"). \
                For any request about one or several precise tables, use ListTables then FocusTable."
                .to_owned(),
            Self::FocusTable => "Describes a specific table in detail: its columns (name, type, nullable, default value), \
                its primary key, its indexes and its foreign keys. Use it after ListTables, once the exact name of the \
                table is identified. The `tableName` parameter is the name of the target table. The \
                `withRelatedTables` parameter (boolean) also loads the structure of the tables related by a foreign key \
                (in both directions). Set it to true if the request involves a join, a filter on a related table, or an \
                understanding of the relational context of the table; leave it false if only the structure of this \
                table alone is needed."
                .to_owned(),
            Self::ListTables => "Lists every table of the database with a light overview of each (number of columns, \
                presence of a primary key, number of foreign keys), without detailing their columns or relations. Use \
                it first, before any other schema tool, to spot the tables relevant to the request of the user. Once the \
                target table or tables are identified, use FocusTable to get their detail."
                .to_owned(),
            Self::ShowQueryResults => "Displays the result of a SELECT query in an interactive table of the interface \
                (sorting, pagination, CSV export), as an artifact. This tool returns NO row to you: only the columns and \
                the total number of rows. Use it when the user wants to SEE, browse or export data (e.g. \"show me the \
                orders of the week\", \"list the inactive customers\"), especially when the result can exceed a few \
                dozen rows. Do not add a LIMIT: the interface paginates. If you must analyze the values yourself to \
                answer, use ReadQuery instead. The `title` parameter is a short title displayed above the table."
                .to_owned(),
            Self::ShowKpis => "Displays metric cards (KPIs) in the interface, as an artifact. Each card runs its own \
                SELECT query, which must return ONE single value (one row, one column, e.g. `SELECT COUNT(*) FROM orders \
                WHERE created_at >= :since`). This tool does not return the values to you. With `format`, percent \
                expects a value already in percent (e.g. 12.5) and duration a value in seconds. With the currency \
                format, `currency` is required: the ISO 4217 code of the currency (EUR, USD, CHF, XOF…), as given by the \
                user or by the data (a `currency` column, an explicit column name). Never assume a currency: if it is \
                unknown, ask the user before calling this tool."
                .to_owned(),
            Self::ShowChart => format!(
                "Displays a chart (bars, lines, areas or pie) in the interface, as an artifact, from an aggregation \
                SELECT query. This tool does not return the data to you. The query must return an x-axis column \
                `xColumn` (label, date or category) and one or several numeric columns `yColumns`, sorted in display \
                order (ORDER BY), with at most {} rows. `chartType`: line/area for a trend over time, bar to compare \
                categories, pie for a breakdown (a single column in `yColumns`, 8 categories at most). `stacked` stacks \
                the series (bar and area).",
                artifacts::MAX_POINTS
            ),
            Self::ProfileTable => format!(
                "Displays in the interface, as an artifact, the data profile of a table: for each column, the rate of \
                NULL values, the number of distinct values, the minimum and the maximum, the average length of the texts \
                and the most frequent values (computed on a sample of {} rows). This tool does not return these \
                statistics to you: it is only for the rendering. Use it when the user wants to SEE the quality or the \
                distribution of the data of a table (e.g. \"profile the users table\", \"which columns of orders are \
                badly filled?\"). The `tableName` parameter is the exact name of the table.",
                artifacts::profile::SAMPLE_SIZE
            ),
            Self::ShowRecord => "Displays in the interface, as an artifact, the card of a record: all its columns, the \
                records it references (outgoing foreign keys, browsable) and the number of records referencing it \
                (incoming foreign keys). This tool does not return the values to you: it is only for the rendering. Use \
                it when the user wants to SEE a precise record (e.g. \"show the card of customer 42\", \"show me order \
                CMD-001\"). `tableName` is the exact name of the table; `key` is a `column => value` object identifying \
                the record, preferably its primary key (e.g. {\"id\": 42}), otherwise a unique column (e.g. \
                {\"reference\": \"CMD-001\"})."
                .to_owned(),
            Self::ExplainQuery => "Computes the execution plan of a SELECT query (without running it) and displays it in \
                the interface as a tree, flagging the costly steps (full table scan, temporary sort). This tool also \
                returns a summary of the steps and alerts to you: rely on it to explain the plan and suggest concrete \
                indexes (CREATE INDEX …) without creating them yourself. Use it when the user asks why a query is slow, \
                for its execution plan or how to optimize it. Do not write the EXPLAIN keyword yourself: pass the SELECT \
                query as it is."
                .to_owned(),
        }
    }

    /// The parameters of the tool, as a JSON schema.
    fn parameters(self) -> Value {
        let properties = match self {
            Self::ReadQuery => json!({
                "query": {
                    "type": "string",
                    "description": "SQL query prepared with named bindings, that only reads (SELECT, WITH, EXPLAIN, SHOW or DESCRIBE).",
                },
                "bindings": {
                    "type": "object",
                    "description": "Key-value object holding the parameters (e.g. {\"id\": 1, \"status\": \"active\"})",
                },
            }),
            Self::FocusTable => json!({
                "tableName": { "type": "string", "description": "The name of the target table." },
                "withRelatedTables": {
                    "type": "boolean",
                    "default": false,
                    "description": "Whether the tables related to the target table must be loaded too.",
                },
            }),
            Self::ShowQueryResults => json!({
                "query": select_query(),
                "bindings": select_bindings(),
                "title": {
                    "type": ["string", "null"],
                    "description": "Short title displayed above the table (e.g. \"Orders of the week\").",
                },
            }),
            Self::ShowKpis => json!({
                "kpis": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": artifacts::MAX_KPIS,
                    "description": "The cards to display, in order.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "label": { "type": "string", "description": "Short label of the metric (e.g. \"Revenue\")." },
                            "query": select_query(),
                            "bindings": select_bindings(),
                            "format": {
                                "type": "string",
                                "enum": artifacts::KPI_FORMATS,
                                "description": "Display format of the value.",
                            },
                            "currency": {
                                "type": ["string", "null"],
                                "description": "ISO 4217 code of the currency (e.g. \"EUR\", \"USD\", \"CHF\"), required with the currency format.",
                            },
                            "unit": {
                                "type": ["string", "null"],
                                "description": "Optional suffix displayed after the value (e.g. \"orders\").",
                            },
                        },
                        "required": ["label", "query", "bindings", "format"],
                    },
                },
            }),
            Self::ShowChart => json!({
                "query": select_query(),
                "bindings": select_bindings(),
                "chartType": { "type": "string", "enum": artifacts::CHART_TYPES, "description": "Chart type." },
                "xColumn": {
                    "type": "string",
                    "description": "Column of the result used as the x-axis (or as the category for a pie chart).",
                },
                "yColumns": {
                    "type": "array",
                    "items": { "type": "string" },
                    "minItems": 1,
                    "description": "Numeric columns of the result displayed as series.",
                },
                "title": { "type": ["string", "null"], "description": "Short title of the chart." },
                "stacked": {
                    "type": "boolean",
                    "default": false,
                    "description": "Stacks the series (bar and area only).",
                },
            }),
            Self::ProfileTable => json!({
                "tableName": { "type": "string", "description": "The exact name of the table to profile." },
            }),
            Self::ShowRecord => json!({
                "tableName": { "type": "string", "description": "The exact name of the table of the record." },
                "key": {
                    "type": "object",
                    "description": "A `column => value` object identifying the record, preferably its primary key (e.g. {\"id\": 42}).",
                },
            }),
            Self::ExplainQuery => json!({
                "query": select_query(),
                "bindings": select_bindings(),
            }),
            Self::DatabaseSchema | Self::ListTables => json!({}),
        };
        let required: &[&str] = match self {
            Self::ReadQuery => &["query", "bindings"],
            Self::FocusTable => &["tableName"],
            Self::ShowQueryResults => &["query", "bindings"],
            Self::ShowKpis => &["kpis"],
            Self::ShowChart => &["query", "bindings", "chartType", "xColumn", "yColumns"],
            Self::ProfileTable => &["tableName"],
            Self::ShowRecord => &["tableName", "key"],
            Self::ExplainQuery => &["query", "bindings"],
            Self::DatabaseSchema | Self::ListTables => &[],
        };

        json!({ "type": "object", "properties": properties, "required": required })
    }

    pub fn definition(self) -> Tool {
        Tool::new(self.name())
            .with_description(self.description())
            .with_schema(self.parameters())
    }
}

/// The query of a tool displaying its rows in the interface.
fn select_query() -> Value {
    json!({
        "type": "string",
        "description": "A single SELECT (or WITH … SELECT) SQL query, prepared with named bindings, without several semicolons.",
    })
}

fn select_bindings() -> Value {
    json!({
        "type": "object",
        "description": "Key-value object holding the parameters (e.g. {\"id\": 1, \"status\": \"active\"}). Empty object if there is no parameter.",
    })
}

/// The tools of one answer, with the connection to the project's database they share, opened at the first call that
/// needs it.
pub struct Toolbox {
    tools: Vec<AgentTool>,
    config: Option<DriverConfig>,
    tunnels: Arc<Tunnels>,
    schemas: Arc<Schemas>,
    browser: Option<Browser>,
    /// The conversation of the answer, whose previous plans of the same query a new plan is compared to.
    conversation_id: Option<Uuid>,
}

impl Toolbox {
    pub fn new(mode: AccessMode, config: Option<DriverConfig>, tunnels: Arc<Tunnels>, schemas: Arc<Schemas>) -> Self {
        Self {
            tools: AgentTool::for_mode(mode),
            config,
            tunnels,
            schemas,
            browser: None,
            conversation_id: None,
        }
    }

    /// The tools of an answer in a conversation.
    pub fn in_conversation(mut self, conversation_id: Uuid) -> Self {
        self.conversation_id = Some(conversation_id);

        self
    }

    pub fn definitions(&self) -> Vec<Tool> {
        self.tools.iter().map(|tool| tool.definition()).collect()
    }

    /// The tables the user disabled for the agent in the settings of the project.
    fn hidden_tables(&self) -> &[String] {
        self.config
            .as_ref()
            .and_then(|config| config.disabled_tables.as_deref())
            .map_or(&[], Vec::as_slice)
    }

    fn driver(&self) -> Result<Driver, String> {
        Ok(self.config.as_ref().ok_or(NO_DATABASE)?.driver_id)
    }

    /// Run the tool the model called, and give the text it answers, or the reason it failed.
    pub async fn call(&mut self, name: &str, arguments: &Value) -> String {
        let arguments = match arguments {
            Value::String(text) => serde_json::from_str(text).unwrap_or(Value::Null),
            arguments => arguments.clone(),
        };

        let answer = match AgentTool::named(name).filter(|tool| self.tools.contains(tool)) {
            Some(AgentTool::ReadQuery) => self.read_query(&arguments).await,
            Some(AgentTool::DatabaseSchema) => self.database_schema().await,
            Some(AgentTool::FocusTable) => self.focus_table(&arguments).await,
            Some(AgentTool::ListTables) => self.list_tables().await,
            Some(AgentTool::ShowQueryResults) => Ok(artifact_output(self.show_query_results(&arguments).await)),
            Some(AgentTool::ShowKpis) => Ok(artifact_output(self.show_kpis(&arguments).await)),
            Some(AgentTool::ShowChart) => Ok(artifact_output(self.show_chart(&arguments).await)),
            Some(AgentTool::ProfileTable) => Ok(artifact_output(self.profile_table(&arguments).await)),
            Some(AgentTool::ShowRecord) => Ok(artifact_output(self.show_record(&arguments).await)),
            Some(AgentTool::ExplainQuery) => Ok(self.explain_query(&arguments).await),
            None => Err(format!(
                "There is no `{name}` tool. Call one of the tools you were given."
            )),
        };

        answer.unwrap_or_else(|error| error)
    }

    /// The connection to the database, opened at the first call of the answer. The schema is read again then, so that
    /// a table made since the agent last looked shows up.
    async fn browser(&mut self) -> Result<&mut Browser, String> {
        if self.browser.is_none() {
            let config = self.config.as_ref().ok_or(NO_DATABASE)?;
            let browser = Browser::open(config, &self.tunnels, &self.schemas, true)
                .await
                .map_err(|error| error.to_string())?;

            self.browser = Some(browser);
        }

        Ok(self.browser.as_mut().expect("the browser was just opened"))
    }

    async fn schema(&mut self) -> Result<Arc<DatabaseSchema>, String> {
        Ok(self.browser().await?.schema.clone())
    }

    async fn read_query(&mut self, arguments: &Value) -> Result<String, String> {
        let sql = arguments["query"].as_str().unwrap_or_default().trim();

        let query = BoundQuery::new(sql, arguments.get("bindings"))?;

        guards::assert_read_only(&query, self.driver()?)?;
        guards::assert_query_allowed(sql, self.hidden_tables())?;

        let browser = self.browser().await?;
        let read = statement::read_only(&mut browser.database, &query, MAX_ROWS).await?;

        if read.rows.is_empty() {
            return Ok("[]".to_owned());
        }

        let rows = serde_json::to_string(&read.rows).unwrap_or_default();

        Ok(if read.truncated {
            format!("{rows}\n\n(Result truncated to {MAX_ROWS} rows.)")
        } else {
            rows
        })
    }

    async fn list_tables(&mut self) -> Result<String, String> {
        let schema = self.schema().await?;
        let lines: Vec<String> = self
            .visible_tables(&schema)
            .into_iter()
            .map(|table| {
                let foreign_keys = self.visible_foreign_keys(table);

                format!(
                    "{}: {} columns, {}, {foreign_keys} FK{}",
                    table.name,
                    table.columns.len(),
                    if table.primary_key.is_empty() {
                        "no PK"
                    } else {
                        "has PK"
                    },
                    if foreign_keys == 1 { "" } else { "s" },
                )
            })
            .collect();

        Ok(json!(lines).to_string())
    }

    async fn database_schema(&mut self) -> Result<String, String> {
        let schema = self.schema().await?;
        let tables: Vec<TableOutline> = self
            .visible_tables(&schema)
            .into_iter()
            .map(|table| self.outline(table))
            .collect();

        Ok(json!(tables).to_string())
    }

    async fn focus_table(&mut self, arguments: &Value) -> Result<String, String> {
        let name = arguments["tableName"].as_str().unwrap_or_default();
        let with_related_tables = arguments["withRelatedTables"].as_bool().unwrap_or(false);

        guards::assert_table_allowed(name, self.hidden_tables())?;

        let schema = self.schema().await?;
        let table = schema
            .table(name)
            .ok_or_else(|| message("database.errors.table_not_found", &[("table", name)]))?;

        let mut related: Vec<&TableSchema> = if with_related_tables {
            self.visible_tables(&schema)
                .into_iter()
                .filter(|other| {
                    other.name != table.name
                        && (table.foreign_keys.iter().any(|key| key.referenced_table == other.name)
                            || other.foreign_keys.iter().any(|key| key.referenced_table == table.name))
                })
                .collect()
        } else {
            Vec::new()
        };

        related.insert(0, table);

        let tables: Vec<TableOutline> = related.into_iter().map(|table| self.outline(table)).collect();

        Ok(json!(tables).to_string())
    }

    async fn show_query_results(&mut self, arguments: &Value) -> Result<Value, ArtifactError> {
        let hidden_tables = self.hidden_tables().to_vec();
        let query = SelectQuery::of(arguments, &hidden_tables, self.driver().map_err(ArtifactError::Text)?)?;
        let database = &mut self.browser().await.map_err(ArtifactError::Text)?.database;

        Ok(json!({
            "title": arguments["title"].as_str(),
            "columns": query.columns(database).await?,
            "totalRows": query.count(database).await?,
        }))
    }

    /// Check every card before the page computes their values: their number, their label, their currency, and that
    /// their query is a SELECT the agent may run.
    async fn show_kpis(&mut self, arguments: &Value) -> Result<Value, ArtifactError> {
        let hidden_tables = self.hidden_tables().to_vec();
        let kpis = artifacts::kpis_of(arguments);

        if kpis.is_empty() || kpis.len() > artifacts::MAX_KPIS {
            return Err(ArtifactError::Text(format!(
                "The `kpis` parameter must hold between 1 and {} cards.",
                artifacts::MAX_KPIS
            )));
        }

        let mut labels = Vec::new();

        for (index, kpi) in kpis.iter().enumerate() {
            let label = kpi["label"].as_str().map(str::trim).unwrap_or_default();

            if label.is_empty() {
                return Err(ArtifactError::Text(format!("Card #{index} has no `label`.")));
            }

            if kpi["format"] == "currency" && artifacts::currency_of(kpi).is_none() {
                return Err(ArtifactError::Text(format!(
                    "The card \"{label}\" uses the currency format: give its currency in `currency` (ISO 4217 code, \
                     e.g. EUR, USD). If you do not know it, ask the user."
                )));
            }

            SelectQuery::of(kpi, &hidden_tables, self.driver().map_err(ArtifactError::Text)?)?;
            labels.push(label.to_owned());
        }

        Ok(json!({ "labels": labels, "count": kpis.len() }))
    }

    async fn show_chart(&mut self, arguments: &Value) -> Result<Value, ArtifactError> {
        let hidden_tables = self.hidden_tables().to_vec();
        let query = SelectQuery::of(arguments, &hidden_tables, self.driver().map_err(ArtifactError::Text)?)?;
        let chart_type = arguments["chartType"].as_str().unwrap_or_default();
        let x_column = arguments["xColumn"].as_str().unwrap_or_default();
        let y_columns: Vec<&str> = match &arguments["yColumns"] {
            Value::Array(columns) => columns.iter().filter_map(Value::as_str).collect(),
            Value::String(column) => vec![column.as_str()],
            _ => Vec::new(),
        };

        if !artifacts::CHART_TYPES.contains(&chart_type) {
            return Err(ArtifactError::Text(format!(
                "`chartType` must be one of {}.",
                artifacts::CHART_TYPES.join(", ")
            )));
        }

        if y_columns.is_empty() {
            return Err(ArtifactError::Text(
                "`yColumns` must hold at least one numeric column.".to_owned(),
            ));
        }

        let database = &mut self.browser().await.map_err(ArtifactError::Text)?.database;
        let columns = query.columns(database).await?;
        let missing: Vec<&str> = std::iter::once(x_column)
            .chain(y_columns.iter().copied())
            .filter(|column| !columns.iter().any(|known| known == column))
            .collect();

        if !missing.is_empty() {
            return Err(ArtifactError::Text(format!(
                "Columns missing from the query result: {}. Available columns: {}.",
                missing.join(", "),
                columns.join(", ")
            )));
        }

        let total_rows = query.count(database).await?;

        Ok(json!({
            "title": arguments["title"].as_str(),
            "chartType": chart_type,
            "xColumn": x_column,
            "yColumns": y_columns,
            "stacked": arguments["stacked"].as_bool().unwrap_or(false),
            "totalRows": total_rows,
            "truncated": total_rows > artifacts::MAX_POINTS as u64,
        }))
    }

    async fn profile_table(&mut self, arguments: &Value) -> Result<Value, ArtifactError> {
        let hidden_tables = self.hidden_tables().to_vec();
        let browser = self.browser().await.map_err(ArtifactError::Text)?;
        let name = arguments["tableName"].as_str().unwrap_or_default();
        let table = artifacts::visible_table(browser, name, &hidden_tables)?;

        Ok(json!({ "table": table.name }))
    }

    /// Find the row, so that the agent knows at once whether it exists.
    async fn show_record(&mut self, arguments: &Value) -> Result<Value, ArtifactError> {
        let hidden_tables = self.hidden_tables().to_vec();
        let browser = self.browser().await.map_err(ArtifactError::Text)?;
        let record = artifacts::record(browser, arguments, &hidden_tables, None).await?;

        Ok(json!({ "table": record.table, "key": record.key }))
    }

    /// The plan of the query, stored for the page, and its summary for the agent.
    async fn explain_query(&mut self, arguments: &Value) -> String {
        let Some(project_id) = self.config.as_ref().map(|config| config.project_id) else {
            return query_plan::PlanError::no_database(NO_DATABASE).to_json().to_string();
        };
        let hidden_tables = self.hidden_tables().to_vec();
        let conversation_id = self.conversation_id;
        let browser = match self.browser().await {
            Ok(browser) => browser,
            Err(error) => return query_plan::PlanError::no_database(error).to_json().to_string(),
        };
        let request = query_plan::PlanRequest {
            project_id,
            conversation_id,
            sql: arguments["query"].as_str().unwrap_or_default(),
            bindings: arguments.get("bindings"),
            hidden_tables: &hidden_tables,
        };

        match query_plan::explain(&mut browser.database, &browser.schema, request).await {
            Ok(plan) => query_plan::summarize(&plan).to_string(),
            Err(error) => error.to_json().to_string(),
        }
    }

    /// The tables of the database but those hidden from the agent, by name.
    fn visible_tables<'a>(&self, schema: &'a DatabaseSchema) -> Vec<&'a TableSchema> {
        let hidden = self.hidden_tables();
        let mut tables: Vec<&TableSchema> = schema
            .tables
            .iter()
            .filter(|table| !hidden.contains(&table.name))
            .collect();

        tables.sort_by_cached_key(|table| table.name.to_lowercase());

        tables
    }

    fn visible_foreign_keys(&self, table: &TableSchema) -> usize {
        let hidden = self.hidden_tables();

        table
            .foreign_keys
            .iter()
            .filter(|key| !hidden.contains(&key.referenced_table))
            .count()
    }

    /// The structure of a table, without its foreign keys to a hidden table, which could not be followed.
    fn outline(&self, table: &TableSchema) -> TableOutline {
        let hidden = self.hidden_tables();
        let mut outline = structure::outline(table);

        outline
            .foreign_keys
            .retain(|key| !hidden.contains(&key.references_table));

        outline
    }

    /// Close the connection to the database, once the answer is written.
    pub async fn close(self) {
        if let Some(browser) = self.browser {
            browser.close().await;
        }
    }
}

/// What a tool displaying an artifact answers: what the page needs to show it, or the reason it can't, as JSON the
/// model reads too.
fn artifact_output(output: Result<Value, ArtifactError>) -> String {
    match output {
        Ok(Value::Object(mut fields)) => {
            fields.shift_insert(0, "success".to_owned(), Value::Bool(true));

            Value::Object(fields).to_string()
        }
        Ok(other) => json!({ "success": true, "data": other }).to_string(),
        Err(error) => json!({ "success": false, "error": error.english() }).to_string(),
    }
}
