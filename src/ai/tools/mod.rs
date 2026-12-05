//! The tools of the agent: what it may read of the project's database, in the mode the user chose. A tool answers with
//! text the model reads, a failure included, so that the model corrects its call rather than guessing a result.

pub mod bindings;
pub mod english;
pub mod guards;
pub mod statement;

use std::sync::Arc;

use genai::chat::Tool;
use serde_json::{Value, json};

use crate::ai::instructions::AccessMode;
use crate::ai::tools::bindings::BoundQuery;
use crate::ai::tools::english::message;
use crate::cloning::schema::{DatabaseSchema, TableSchema};
use crate::models::DriverConfig;
use crate::ssh::Tunnels;
use crate::tables::structure::{self, TableOutline};
use crate::tables::{Browser, Schemas};

/// The steps the agent may take to answer, and the rows a query gives it, until the user chooses them in the Agent
/// section of their settings.
pub const MAX_STEPS: usize = 15;
pub const MAX_ROWS: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentTool {
    ReadQuery,
    DatabaseSchema,
    FocusTable,
    ListTables,
}

impl AgentTool {
    const ALL: [Self; 4] = [Self::ReadQuery, Self::DatabaseSchema, Self::FocusTable, Self::ListTables];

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
            Self::DatabaseSchema | Self::ListTables => json!({}),
        };
        let required: &[&str] = match self {
            Self::ReadQuery => &["query", "bindings"],
            Self::FocusTable => &["tableName"],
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

/// The tools of one answer, with the connection to the project's database they share, opened at the first call that
/// needs it.
pub struct Toolbox {
    tools: Vec<AgentTool>,
    config: Option<DriverConfig>,
    tunnels: Arc<Tunnels>,
    schemas: Arc<Schemas>,
    browser: Option<Browser>,
}

impl Toolbox {
    pub fn new(mode: AccessMode, config: Option<DriverConfig>, tunnels: Arc<Tunnels>, schemas: Arc<Schemas>) -> Self {
        Self {
            tools: AgentTool::for_mode(mode),
            config,
            tunnels,
            schemas,
            browser: None,
        }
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
            None => Err(format!("There is no `{name}` tool. Call one of the tools you were given.")),
        };

        answer.unwrap_or_else(|error| error)
    }

    /// The connection to the database, opened at the first call of the answer. The schema is read again then, so that
    /// a table made since the agent last looked shows up.
    async fn browser(&mut self) -> Result<&mut Browser, String> {
        if self.browser.is_none() {
            let config = self.config.as_ref().ok_or("The project has no database to connect to.")?;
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

        guards::assert_read_only(sql)?;
        guards::assert_query_allowed(sql, self.hidden_tables())?;

        let query = BoundQuery::new(sql, arguments.get("bindings"))?;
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
                    if table.primary_key.is_empty() { "no PK" } else { "has PK" },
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
