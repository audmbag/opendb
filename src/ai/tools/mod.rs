//! The tools of the agent: what it may read of the project's database, in the mode the user chose. A tool answers with
//! text the model reads, a failure included, so that the model corrects its call rather than guessing a result.

pub mod bindings;
pub mod create_record;
pub mod english;
pub mod files;
pub mod guards;
pub mod statement;

use std::sync::Arc;

use genai::chat::Tool;
use laravel::cache;
use laravel::db::{AnyConnection, DatabaseManager};
use laravel::str::{Ulid, Uuid};
use serde_json::{Value, json};
use sqlparser::ast::Statement;

use crate::ai::artifacts::{self, ArtifactError, SelectQuery};
use crate::ai::instructions::AccessMode;
use crate::ai::settings::{AgentSettings, SchemaApplyMode};
use crate::ai::tools::bindings::BoundQuery;
use crate::ai::tools::create_record::{Submission, submission_key};
use crate::ai::tools::english::message;
use crate::ai::tools::files::{ProjectFiles, WORKSPACE_DIRECTORY};
use crate::cloning::connection::Database;
use crate::cloning::schema::{DatabaseSchema, TableSchema};
use crate::erd;
use crate::erd::assistant::planner::Planner;
use crate::exports::settings::ExportSettings;
use crate::exports::{self, Compression, Destination, EXPORTS_DIRECTORY, ExportFormat, Parts};
use crate::mail::{self, MAX_RECIPIENTS, OutgoingMail};
use crate::models::{
    Driver, DriverConfig, MailRecipient, MailSetting, MemoryEntry, MemoryFailure, RecipientFailure, is_valid_address,
    normalized,
};
use crate::privileges::{Privilege, TableAccess};
use crate::query_plan;
use crate::ssh::Tunnels;
use crate::tables::record_form::RecordForm;
use crate::tables::structure::{self, TableOutline};
use crate::tables::{Browser, Schemas};

const NO_DATABASE: &str = "The project has no database to connect to.";
const NO_WORKING_FOLDER: &str = "The project has no working folder.";
/// Told with every display the agent does not read: a model tends to comment the figures it believes shown.
const UNSEEN_VALUES: &str = "The values are displayed to the user, not to you: write none in your answer that this \
                             output does not give (no total, amount or percentage). If your answer needs one, read it \
                             with ReadQuery first.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentTool {
    ReadQuery,
    DatabaseSchema,
    FocusTable,
    ListTables,
    ShowSchemaDiagram,
    ShowQueryResults,
    ShowKpis,
    ShowChart,
    ProfileTable,
    ShowRecord,
    ExplainQuery,
    ExportDatabase,
    SendMail,
    ManageMailRecipients,
    UpdateProjectMemory,
    ListFiles,
    ReadFile,
    FileExists,
    GetFileMetadata,
    WriteQuery,
    CreateRecord,
    WriteFile,
    CopyFile,
    DeleteFile,
    /// The changes of structure of the assistant of the diagram, which only it calls.
    ProposeSchemaChanges,
}

impl AgentTool {
    const ALL: [Self; 24] = [
        Self::ReadQuery,
        Self::DatabaseSchema,
        Self::FocusTable,
        Self::ListTables,
        Self::ShowSchemaDiagram,
        Self::ShowQueryResults,
        Self::ShowKpis,
        Self::ShowChart,
        Self::ProfileTable,
        Self::ShowRecord,
        Self::ExplainQuery,
        Self::ExportDatabase,
        Self::SendMail,
        Self::ManageMailRecipients,
        Self::UpdateProjectMemory,
        Self::ListFiles,
        Self::ReadFile,
        Self::FileExists,
        Self::GetFileMetadata,
        Self::WriteQuery,
        Self::CreateRecord,
        Self::WriteFile,
        Self::CopyFile,
        Self::DeleteFile,
    ];

    /// The tools of the mode: those that change the database only in the read-write mode.
    pub fn for_mode(mode: AccessMode) -> Vec<Self> {
        Self::ALL
            .into_iter()
            .filter(|tool| mode == AccessMode::ReadWrite || !tool.writes())
            .collect()
    }

    fn writes(self) -> bool {
        matches!(
            self,
            Self::WriteQuery
                | Self::CreateRecord
                | Self::ExportDatabase
                | Self::SendMail
                | Self::ManageMailRecipients
                | Self::WriteFile
                | Self::CopyFile
                | Self::DeleteFile
        )
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::ReadQuery => "ReadQuery",
            Self::DatabaseSchema => "DatabaseSchema",
            Self::FocusTable => "FocusTable",
            Self::ListTables => "ListTables",
            Self::ShowSchemaDiagram => "ShowSchemaDiagram",
            Self::ShowQueryResults => "ShowQueryResults",
            Self::ShowKpis => "ShowKpis",
            Self::ShowChart => "ShowChart",
            Self::ProfileTable => "ProfileTable",
            Self::ShowRecord => "ShowRecord",
            Self::ExplainQuery => "ExplainQuery",
            Self::ExportDatabase => "ExportDatabase",
            Self::SendMail => "SendMail",
            Self::ManageMailRecipients => "ManageMailRecipients",
            Self::UpdateProjectMemory => "UpdateProjectMemory",
            Self::ListFiles => "ListFiles",
            Self::ReadFile => "ReadFile",
            Self::FileExists => "FileExists",
            Self::GetFileMetadata => "GetFileMetadata",
            Self::WriteFile => "WriteFile",
            Self::CopyFile => "CopyFile",
            Self::DeleteFile => "DeleteFile",
            Self::WriteQuery => "WriteQuery",
            Self::CreateRecord => "CreateRecord",
            Self::ProposeSchemaChanges => erd::assistant::TOOL,
        }
    }

    pub fn named(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .chain([Self::ProposeSchemaChanges])
            .find(|tool| tool.name() == name)
    }

    /// What the tool does, as the model reads it. `max_rows` is the number of rows a query may give the model.
    fn description(self, max_rows: usize) -> String {
        match self {
            Self::ReadQuery => format!(
                "Runs a read-only SQL query (SELECT, WITH, EXPLAIN, SHOW or DESCRIBE) on the current database and returns \
                the rows obtained. For a SELECT query, always add a LIMIT of {max_rows} and tell the user clearly that \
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
            Self::ShowSchemaDiagram => "Displays a visual diagram of the database schema in the interface, as an \
                artifact. This tool returns NO data to analyze: only use it when the user explicitly asks to SEE a \
                diagram or a visual schema."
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
            Self::WriteQuery => "Runs an SQL query that changes data (INSERT, UPDATE, DELETE, CREATE, ALTER, TRUNCATE) on \
                the current database. Before dropping a table, first check whether it is empty, and if it is, tell the \
                user clearly. Multiple queries (stacked statements) are not allowed, nor transactions: each query is \
                committed on its own. The operations reserved to an administrator (accounts, roles, privileges, \
                databases, server) are always refused. Important note: when inserting values that are usually hashed, \
                like a password, first check whether the user gave a clear-text password and, if so, hash it before \
                inserting it in the database. For deletions (DELETE), always use a WHERE clause on the primary key if \
                there is one, otherwise on a unique identifier, and never on a field that can hold duplicate values."
                .to_owned(),
            Self::UpdateProjectMemory => "Changes the persistent memory of the project, shared between all the \
                conversations of this project. The `action` parameter is `add` (add an entry with `note`), `replace` \
                (replace the entry containing `match` with `note`) or `remove` (remove the entry containing `match`). \
                `match` is an extract of the text of an existing entry, which must point to a single one."
                .to_owned(),
            Self::ListFiles => "List the files and directories directly within a path of the working folder of the \
                project. Returns a JSON object with separate \"directories\" and \"files\" arrays of paths."
                .to_owned(),
            Self::ReadFile => "Read and return the UTF-8 text contents of a file of the working folder of the project. \
                Files larger than 256 KB or that are not valid UTF-8 text (such as images or other binary files) are \
                rejected."
                .to_owned(),
            Self::FileExists => "Determine whether a file exists in the working folder of the project.".to_owned(),
            Self::GetFileMetadata => "Get metadata for a file of the working folder of the project (size in bytes, last \
                modified time as a Unix timestamp, MIME type) without reading its contents. Use ReadFile to read the \
                contents."
                .to_owned(),
            Self::WriteFile => "Write UTF-8 text contents to a file of the working folder of the project, creating it \
                (and any parent directories) or overwriting it if it already exists."
                .to_owned(),
            Self::CopyFile => "Copy a file to a new path of the working folder of the project. The source file is left \
                unchanged."
                .to_owned(),
            Self::DeleteFile => "Permanently delete a file from the working folder of the project. This cannot be \
                undone: the user approves it first."
                .to_owned(),
            Self::ExportDatabase => format!(
                "Exports the database of the project to a compressed file (zip, tar or gzip). You can export only some \
                tables, with or without their schemas and/or their data. The export format can be SQL (dump) or CSV (one \
                file per table). This tool only returns the path of the exported file to you, relative to the project \
                folder (folder `{WORKSPACE_DIRECTORY}/users/{{id}}/{EXPORTS_DIRECTORY}`), not its content. Use it when the \
                user asks for an export of the database or of some tables. To export only a selection of rows (e.g. \"the \
                last 40 orders\"), pass `query` and `bindings`: the result of the query is exported to a single CSV file \
                and the tool returns the number of exported rows to you."
            ),
            Self::SendMail => format!(
                "Prepares a mail sent with the SMTP configuration of the user. The attachments must be files of the \
                `{WORKSPACE_DIRECTORY}/users/{{id}}/{EXPORTS_DIRECTORY}` folder of the project, for example an archive \
                created by `ExportDatabase`. Only use this tool when the user asks for a mail in the current \
                conversation. After the call, report what was really sent (as returned by this tool), or that the user \
                cancelled."
            ),
            Self::ManageMailRecipients => "Manages the list of the recipients allowed to receive a mail through \
                `SendMail`. The `action` parameter is `list` (list the recipients), `add` (add `email`, with an optional \
                `name`) or `remove` (remove `email`). Adding and removing ask for the permission of the user, unless the \
                address is already allowed (add) or missing from the list (remove): the tool then answers you directly, \
                simply pass its answer on to the user."
                .to_owned(),
            Self::CreateRecord => "Prepares the creation of a record in a table. NEVER write an INSERT query yourself to \
                create a record: always use this tool with the name of the target table. An interactive form, generated \
                from the structure of the table, will be shown to the user; do not make up values for the fields the \
                user has not given yet. Once the record is created, always give the user its details: the table, the \
                generated identifier if there is one, and each filled column with its value, as returned by this tool \
                (as a list or a table). If the user cancelled the form or if the creation failed, say it clearly with \
                the reason."
                .to_owned(),
            Self::ProposeSchemaChanges => erd::assistant::tool().description.unwrap_or_default(),
        }
    }

    /// The parameters of the tool, as a JSON schema, the defaults of the exports being those of the user.
    fn parameters(self, export: ExportSettings) -> Value {
        if self == Self::ProposeSchemaChanges {
            return erd::assistant::tool().schema.unwrap_or_default();
        }

        if self.is_file_tool() {
            let (properties, required) = files::parameters(self.name());

            return json!({ "type": "object", "properties": properties, "required": required });
        }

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
            Self::ShowSchemaDiagram => json!({
                "focusedTable": {
                    "type": ["object", "null"],
                    "description": "A nullable object which, when set, centers the diagram on a single table. Leave it null to display the complete diagram of the database.",
                    "properties": {
                        "tableName": { "type": "string", "description": "The name of the target table." },
                        "withRelatedTables": {
                            "type": "boolean",
                            "description": "Whether the tables related by a foreign key, in both directions, must also appear in the diagram.",
                        },
                    },
                    "required": ["tableName", "withRelatedTables"],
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
            Self::WriteQuery => json!({
                "query": {
                    "type": "string",
                    "description": "SQL query prepared with named bindings, that changes data (INSERT, UPDATE, DELETE, CREATE, ALTER, TRUNCATE).",
                },
                "bindings": {
                    "type": "object",
                    "description": "Key-value object holding the parameters (e.g. {\"id\": 1, \"status\": \"active\"})",
                },
            }),
            Self::CreateRecord => json!({
                "table": {
                    "type": "string",
                    "description": "Exact name of the target table, as found through ListTables.",
                },
                "known_values": {
                    "type": "object",
                    "description": "Values the user already gave in the conversation, to prefill in the form, keyed by column name.",
                },
            }),
            Self::ExportDatabase => export_parameters(export),
            Self::SendMail => json!({
                "to": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": format!("Addresses of the recipients, all allowed (at most {MAX_RECIPIENTS})."),
                },
                "subject": {
                    "type": "string",
                    "description": "Subject of the mail.",
                },
                "body": {
                    "type": "string",
                    "description": "Body of the mail in plain text: a short message, the data goes in an attachment. Separate the paragraphs with real line breaks, never with the literal sequences `\\n` or `\\n\\n`.",
                },
                "attachments": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": format!("Paths of the attachments, relative to the folder of the project (e.g. `{WORKSPACE_DIRECTORY}/users/{{id}}/{EXPORTS_DIRECTORY}/export.zip`)."),
                },
            }),
            Self::ManageMailRecipients => json!({
                "action": {
                    "type": "string",
                    "enum": ["list", "add", "remove"],
                    "description": "The operation to run: list, add or remove.",
                },
                "email": {
                    "type": "string",
                    "description": "Address of the recipient (required for add and remove).",
                },
                "name": {
                    "type": "string",
                    "description": "Name of the recipient (optional, for add).",
                },
            }),
            Self::UpdateProjectMemory => json!({
                "action": {
                    "type": "string",
                    "enum": ["add", "replace", "remove"],
                    "description": "The operation to run on the memory: add, replace or remove.",
                },
                "note": {
                    "type": "string",
                    "description": "The text of the entry, a single concise sentence (required for add and replace). An instruction of the user is written as an imperative rule that keeps all its conditions.",
                },
                "match": {
                    "type": "string",
                    "description": "An extract of the text of the existing entry to target (required for replace and remove).",
                },
            }),
            Self::DatabaseSchema | Self::ListTables => json!({}),
            _ => json!({}),
        };
        let required: &[&str] = match self {
            Self::ReadQuery => &["query", "bindings"],
            Self::FocusTable => &["tableName"],
            Self::ShowQueryResults => &["query", "bindings"],
            Self::ShowKpis => &["kpis"],
            Self::ShowChart => &["query", "bindings", "chartType", "xColumn", "yColumns"],
            Self::ProfileTable => &["tableName"],
            Self::ShowRecord => &["tableName", "key"],
            Self::ExplainQuery | Self::WriteQuery => &["query", "bindings"],
            Self::CreateRecord => &["table"],
            Self::UpdateProjectMemory | Self::ManageMailRecipients => &["action"],
            Self::SendMail => &["to", "subject", "body"],
            _ => &[],
        };

        json!({ "type": "object", "properties": properties, "required": required })
    }

    fn is_file_tool(self) -> bool {
        matches!(
            self,
            Self::ListFiles
                | Self::ReadFile
                | Self::FileExists
                | Self::GetFileMetadata
                | Self::WriteFile
                | Self::CopyFile
                | Self::DeleteFile
        )
    }

    pub fn definition(self, max_rows: usize, export: ExportSettings) -> Tool {
        Tool::new(self.name())
            .with_description(self.description(max_rows))
            .with_schema(self.parameters(export))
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

/// The parameters of ExportDatabase: whole tables, or the rows of a query, in the format and the compression the user
/// asked for, else those of their settings.
fn export_parameters(export: ExportSettings) -> Value {
    let formats: Vec<&str> = ExportFormat::ALL.into_iter().map(ExportFormat::name).collect();
    let compressions: Vec<&str> = Compression::ALL.into_iter().map(Compression::name).collect();

    json!({
        "query": {
            "type": "string",
            "description": "A single SQL SELECT (or WITH … SELECT) query, prepared with named bindings, whose result is exported as CSV. Do not combine it with `onlyTables`. Leave it empty to export whole tables.",
        },
        "bindings": {
            "type": "object",
            "description": "Key-value object holding the parameters of `query` (e.g. {\"id\": 1, \"status\": \"active\"}).",
        },
        "onlyTables": {
            "type": "array",
            "description": "List of the tables to export. When empty or missing, and without `query`, every table is exported with its schema and its data.",
            "items": {
                "type": "object",
                "properties": {
                    "table": { "type": "string", "description": "Exact name of the table, as returned by `ListTables`." },
                    "schema": { "type": "boolean", "description": "Include the schema of the table in the export." },
                    "data": { "type": "boolean", "description": "Include the data of the table in the export." },
                },
                "required": ["table", "schema", "data"],
            },
        },
        "format": {
            "type": "string",
            "enum": formats,
            "description": format!(
                "Export format: sql or csv. First follow the format asked by the user or given in the project memory; \
                otherwise: {}. In CSV, the schema of the tables is exported to a schema.sql file. With `query`, only csv \
                is possible.",
                export.format.name()
            ),
        },
        "output": {
            "type": "string",
            "enum": compressions,
            "default": export.compression.name(),
            "description": format!(
                "Compression format of the exported file: zip, tar, gzip or none (none: the file as it is, or a zip when \
                there are several). First follow the compression asked by the user; otherwise: {}.",
                export.compression.name()
            ),
        },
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
    /// The project whose memory the agent changes.
    project_id: Option<Ulid>,
    /// The files of the working folder of the project, with the folder as the approval of a deletion names it.
    files: Option<(ProjectFiles, String)>,
    /// The exports folder of the user in the working folder of the project.
    exports: Option<Destination>,
    /// The format and the compression of an export the user asks for neither.
    export_settings: ExportSettings,
    /// The user the agent answers, whose SMTP server and allowed recipients the mail tools use.
    user_id: Option<u64>,
    /// The rows a query may give the model, as the user chose in their settings.
    max_rows: usize,
    /// The privileges of the user on the tables of the project, which the agent never exceeds.
    access: TableAccess,
    /// The tables out of the agent's sight: those the user disabled for it, and those they hold no privilege on.
    hidden: Vec<String>,
    /// The changes of structure of the assistant of the diagram.
    designer: Option<SchemaDesigner>,
}

/// What the assistant of the diagram needs to change the structure: when its changes run, and the connection the
/// designer of tables writes them with, opened at the first call that needs it.
struct SchemaDesigner {
    mode: SchemaApplyMode,
    database: Arc<DatabaseManager>,
    connection: Option<AnyConnection>,
}

impl Toolbox {
    pub fn new(mode: AccessMode, config: Option<DriverConfig>, tunnels: Arc<Tunnels>, schemas: Arc<Schemas>) -> Self {
        Self {
            tools: AgentTool::for_mode(mode),
            tunnels,
            schemas,
            browser: None,
            conversation_id: None,
            project_id: None,
            files: None,
            exports: None,
            export_settings: ExportSettings::default(),
            user_id: None,
            max_rows: AgentSettings::default().max_rows,
            access: TableAccess::unrestricted(),
            hidden: config
                .as_ref()
                .and_then(|config| config.disabled_tables.as_deref().cloned())
                .unwrap_or_default(),
            config,
            designer: None,
        }
    }

    /// The tools of the assistant of the diagram: it reads the structure, and changes it with the designer of tables,
    /// at once or once the user applies its draft, as the mode says.
    pub fn for_schema_designer(mut self, mode: SchemaApplyMode, database: Arc<DatabaseManager>) -> Self {
        self.tools = vec![
            AgentTool::ListTables,
            AgentTool::FocusTable,
            AgentTool::DatabaseSchema,
            AgentTool::ProposeSchemaChanges,
        ];
        self.designer = Some(SchemaDesigner {
            mode,
            database,
            connection: None,
        });

        self
    }

    /// The tools of the agent of a user, who never does more than the user may: a table they hold no privilege on is
    /// out of its sight, each query is checked against their privileges, and the exports and the mails need theirs.
    pub fn with_access(mut self, access: TableAccess) -> Self {
        let privileges = &access.privileges;

        if !privileges.allows_somewhere(Privilege::Export) {
            self.tools.retain(|tool| *tool != AgentTool::ExportDatabase);
        }

        if !privileges.allows_on_project(Privilege::SendMail) {
            self.tools
                .retain(|tool| !matches!(tool, AgentTool::SendMail | AgentTool::ManageMailRecipients));
        }

        self.access = access;

        self
    }

    /// Open the connection before a call of a user whose privileges hide some tables: only the schema names them.
    async fn reach(&mut self) {
        if !self.access.privileges.unrestricted && self.config.is_some() {
            let _ = self.browser().await;
        }
    }

    fn find_hidden(&mut self) {
        let mut hidden = self
            .config
            .as_ref()
            .and_then(|config| config.disabled_tables.as_deref().cloned())
            .unwrap_or_default();

        if let Some(browser) = &self.browser {
            hidden.extend(browser.out_of_reach().iter().cloned());
        }

        self.hidden = hidden;
    }

    /// Refuse a query the privileges of the user do not allow, in English for the model.
    async fn assert_privileges(&mut self, sql: &str) -> Result<(), String> {
        if self.access.privileges.unrestricted {
            return Ok(());
        }

        self.browser()
            .await?
            .assert_query_allowed(sql)
            .map_err(|denial| denial.english())
    }

    /// Only these tools of the mode, for a short task of the agent outside the chat.
    pub fn only(mut self, tools: &[AgentTool]) -> Self {
        self.tools.retain(|tool| tools.contains(tool));

        self
    }

    /// The tools giving the model at most this many rows of a query.
    pub fn with_max_rows(mut self, max_rows: usize) -> Self {
        self.max_rows = max_rows;

        self
    }

    /// The tools of an answer in a conversation.
    pub fn in_conversation(mut self, conversation_id: Uuid) -> Self {
        self.conversation_id = Some(conversation_id);

        self
    }

    /// The tools of an answer in the project, whose memory the agent changes.
    pub fn in_project(mut self, project_id: Ulid) -> Self {
        self.project_id = Some(project_id);

        self
    }

    /// The tools reading and changing the files of the working folder, as the given user reaches them.
    pub fn with_files(mut self, root: &str, user_id: u64) -> Self {
        self.files = ProjectFiles::new(root, user_id)
            .ok()
            .map(|files| (files, root.to_owned()));
        self.exports = (!root.is_empty()).then(|| Destination::of(root, user_id));
        self.user_id = Some(user_id);

        self
    }

    /// The tools exporting in this format and with this compression when the user asks for neither.
    pub fn with_export_settings(mut self, settings: ExportSettings) -> Self {
        self.export_settings = settings;

        self
    }

    pub fn definitions(&self) -> Vec<Tool> {
        self.tools
            .iter()
            .map(|tool| tool.definition(self.max_rows, self.export_settings))
            .collect()
    }

    /// Why the user must approve the call before it runs, as a `{key, params}` the page translates, or none for a call
    /// that runs at once. A call the guards refuse runs at once too: it changes nothing and tells the model why. So does
    /// a CreateRecord call on a table the agent may not see or that doesn't exist: the user never gets a form that
    /// can't load.
    pub async fn approval(&mut self, name: &str, arguments: &Value) -> Option<String> {
        let arguments = parsed(arguments);

        self.reach().await;

        match AgentTool::named(name).filter(|tool| self.tools.contains(tool))? {
            AgentTool::WriteQuery => {
                let sql = arguments["query"].as_str().unwrap_or_default().trim();
                let query = BoundQuery::new(sql, arguments.get("bindings")).ok()?;
                let driver = self.driver().ok()?;

                guards::assert_writable(&query, driver).ok()?;
                guards::assert_query_allowed(sql, self.hidden_tables()).ok()?;
                self.assert_privileges(sql).await.ok()?;

                guards::approval_reason(&query, driver).map(|reason| reason.to_string())
            }
            AgentTool::CreateRecord => {
                let table = arguments["table"].as_str().unwrap_or_default();

                guards::assert_table_allowed(table, self.hidden_tables()).ok()?;
                self.access.require(Privilege::Insert, Some(table)).ok()?;
                self.schema().await.ok()?.table(table)?;

                Some(json!({ "key": "ai.approvals.form_input", "params": {} }).to_string())
            }
            AgentTool::DeleteFile => {
                let path = arguments["path"].as_str().unwrap_or_default();
                let directory = self.files.as_ref().map_or("", |(_, root)| root.as_str());

                Some(
                    json!({ "key": "ai.approvals.delete_file", "params": { "path": path, "directory": directory } })
                        .to_string(),
                )
            }
            AgentTool::SendMail => Some(json!({ "key": "ai.approvals.form_input", "params": {} }).to_string()),
            AgentTool::ManageMailRecipients => self.recipient_approval(&arguments).await,
            AgentTool::ProposeSchemaChanges => {
                let mode = self.designer.as_ref()?.mode;
                let planner = self.planner().await.ok()?;

                erd::assistant::approval(&planner, &erd::assistant::changes_of(&arguments), mode).await
            }
            _ => None,
        }
    }

    /// The tables the user disabled for the agent in the settings of the project, and those they hold no privilege on.
    fn hidden_tables(&self) -> &[String] {
        &self.hidden
    }

    fn driver(&self) -> Result<Driver, String> {
        Ok(self.config.as_ref().ok_or(NO_DATABASE)?.driver_id)
    }

    /// Run the tool the model called, and give the text it answers, or the reason it failed.
    pub async fn call(&mut self, name: &str, arguments: &Value) -> String {
        self.call_with_id("", name, arguments).await
    }

    /// [`Self::call`], for the call of the given id: a CreateRecord call reads the values the user submitted for it.
    pub async fn call_with_id(&mut self, call_id: &str, name: &str, arguments: &Value) -> String {
        self.answer(call_id, name, arguments)
            .await
            .unwrap_or_else(|error| error)
    }

    /// The answer of the call, or the reason it failed.
    pub async fn answer(&mut self, call_id: &str, name: &str, arguments: &Value) -> Result<String, String> {
        let arguments = parsed(arguments);

        self.reach().await;

        match AgentTool::named(name).filter(|tool| self.tools.contains(tool)) {
            Some(AgentTool::ReadQuery) => self.read_query(&arguments).await,
            Some(AgentTool::DatabaseSchema) => self.database_schema().await,
            Some(AgentTool::FocusTable) => self.focus_table(&arguments).await,
            Some(AgentTool::ListTables) => self.list_tables().await,
            Some(AgentTool::ShowSchemaDiagram) => self.show_schema_diagram(&arguments).await,
            Some(AgentTool::ShowQueryResults) => Ok(displayed(self.show_query_results(&arguments).await)),
            Some(AgentTool::ShowKpis) => Ok(displayed(self.show_kpis(&arguments).await)),
            Some(AgentTool::ShowChart) => Ok(displayed(self.show_chart(&arguments).await)),
            Some(AgentTool::ProfileTable) => Ok(displayed(self.profile_table(&arguments).await)),
            Some(AgentTool::ShowRecord) => Ok(displayed(self.show_record(&arguments).await)),
            Some(AgentTool::ExplainQuery) => Ok(self.explain_query(&arguments).await),
            Some(AgentTool::ExportDatabase) => Ok(artifact_output(self.export_database(&arguments).await)),
            Some(AgentTool::SendMail) => self.send_mail(call_id, &arguments).await,
            Some(AgentTool::ManageMailRecipients) => self.manage_mail_recipients(&arguments).await,
            Some(AgentTool::WriteQuery) => self.write_query(&arguments).await,
            Some(AgentTool::CreateRecord) => self.create_record(call_id, &arguments).await,
            Some(AgentTool::UpdateProjectMemory) => self.update_project_memory(&arguments).await,
            Some(AgentTool::ProposeSchemaChanges) => self.propose_schema_changes(&arguments).await,
            Some(
                tool @ (AgentTool::ListFiles
                | AgentTool::ReadFile
                | AgentTool::FileExists
                | AgentTool::GetFileMetadata
                | AgentTool::WriteFile
                | AgentTool::CopyFile
                | AgentTool::DeleteFile),
            ) => self.file_tool(tool, &arguments).await,
            None => Err(format!(
                "There is no `{name}` tool. Call one of the tools you were given."
            )),
        }
    }

    /// The data profile of a table as JSON, for an agent that reads it rather than the user: ProfileTable only draws it
    /// in the interface.
    pub async fn profile(&mut self, arguments: &Value) -> Result<String, String> {
        if !self.tools.contains(&AgentTool::ProfileTable) {
            return Err("There is no `ProfileTable` tool. Call one of the tools you were given.".to_owned());
        }

        self.reach().await;

        let hidden_tables = self.hidden_tables().to_vec();
        let browser = self.browser().await?;
        let profile = artifacts::profile(browser, &parsed(arguments), &hidden_tables)
            .await
            .map_err(|error| error.english())?;

        serde_json::to_string(&profile).map_err(|error| error.to_string())
    }

    /// The connection to the database, opened at the first call of the answer. The schema is read again then, so that
    /// a table made since the agent last looked shows up.
    async fn browser(&mut self) -> Result<&mut Browser, String> {
        if self.browser.is_none() {
            let config = self.config.as_ref().ok_or(NO_DATABASE)?;
            let browser = Browser::open_as(config, self.access.clone(), &self.tunnels, &self.schemas, true)
                .await
                .map_err(|error| error.to_string())?;

            self.browser = Some(browser);
            self.find_hidden();
        }

        Ok(self.browser.as_mut().expect("the browser was just opened"))
    }

    /// The planner of the changes of structure, on the database as the user reaches it.
    async fn planner(&mut self) -> Result<Planner<'_>, String> {
        let driver = self.driver()?;

        self.browser().await?;

        let config = self.config.as_ref().ok_or(NO_DATABASE)?;
        let designer = self.designer.as_mut().ok_or("The structure cannot be changed here.")?;

        if designer.connection.is_none() {
            let connection = config
                .settings()
                .connect(&designer.database, &self.tunnels)
                .await
                .map_err(|error| error.to_string())?;

            designer.connection = Some(connection);
        }

        Ok(Planner {
            browser: self.browser.as_ref().ok_or(NO_DATABASE)?,
            connection: designer.connection.as_ref().ok_or(NO_DATABASE)?,
            driver,
            hidden: &self.hidden,
        })
    }

    /// Run the changes of structure the user applied, or that run at once, and read the schema again: the agent and the
    /// diagram see them.
    async fn propose_schema_changes(&mut self, arguments: &Value) -> Result<String, String> {
        if self.config.as_ref().is_some_and(|config| config.read_only) {
            return Err("The project is read-only: its structure cannot be changed. Nothing was applied.".to_owned());
        }

        let changes = erd::assistant::changes_of(arguments);
        let output = {
            let planner = self.planner().await?;

            erd::assistant::apply(&planner, &changes).await
        };
        let config = self.config.as_ref().ok_or(NO_DATABASE)?;
        let schemas = Arc::clone(&self.schemas);

        if let Some(browser) = self.browser.as_mut() {
            let _ = browser.refresh(config, &schemas).await;
        }

        self.find_hidden();

        Ok(output)
    }

    async fn schema(&mut self) -> Result<Arc<DatabaseSchema>, String> {
        Ok(self.browser().await?.schema.clone())
    }

    async fn file_tool(&self, tool: AgentTool, arguments: &Value) -> Result<String, String> {
        let (files, _) = self.files.as_ref().ok_or("The project has no working folder.")?;
        let text = |name: &str| arguments[name].as_str().unwrap_or_default().to_owned();

        match tool {
            AgentTool::ListFiles => {
                files
                    .list(&text("path"), arguments["recursive"].as_bool().unwrap_or(false))
                    .await
            }
            AgentTool::ReadFile => files.read(&text("path")).await,
            AgentTool::FileExists => Ok(files.exists(&text("path")).await),
            AgentTool::GetFileMetadata => files.metadata(&text("path")).await,
            AgentTool::WriteFile => files.write(&text("path"), &text("contents")).await,
            AgentTool::CopyFile => files.copy(&text("from"), &text("to")).await,
            _ => files.delete(&text("path")).await,
        }
    }

    async fn update_project_memory(&self, arguments: &Value) -> Result<String, String> {
        let project_id = self
            .project_id
            .ok_or("The memory of the project cannot be changed here.")?;
        let action = arguments["action"].as_str().unwrap_or_default();
        let note = arguments["note"].as_str().unwrap_or_default().trim();
        let text = arguments["match"].as_str().unwrap_or_default().trim();

        if !matches!(action, "add" | "replace" | "remove") {
            return Err("Unknown action: use `add`, `replace` or `remove`.".to_owned());
        }
        if action != "remove" && note.is_empty() {
            return Err(format!("The `note` parameter is required for the `{action}` action."));
        }
        if action != "add" && text.is_empty() {
            return Err(format!("The `match` parameter is required for the `{action}` action."));
        }

        let changed = match action {
            "add" => MemoryEntry::add(project_id, note).await,
            "replace" => MemoryEntry::replace(project_id, text, note).await,
            _ => MemoryEntry::remove(project_id, text).await,
        };

        match changed {
            Ok(()) => Ok(format!("Project memory updated (`{action}`).")),
            Err(MemoryFailure::Refused(error)) => {
                let max = MemoryEntry::MAX_ENTRIES.to_string();
                Err(message(error.key(), &[("max", &max), ("match", text)]))
            }
            Err(MemoryFailure::Database(error)) => Err(error.to_string()),
        }
    }

    async fn read_query(&mut self, arguments: &Value) -> Result<String, String> {
        let sql = arguments["query"].as_str().unwrap_or_default().trim();

        let query = BoundQuery::new(sql, arguments.get("bindings"))?;

        guards::assert_read_only(&query, self.driver()?)?;
        guards::assert_query_allowed(sql, self.hidden_tables())?;
        self.assert_privileges(sql).await?;

        let max_rows = self.max_rows;
        let browser = self.browser().await?;
        let read = statement::read_only(&mut browser.database, &query, max_rows).await?;

        if read.rows.is_empty() {
            return Ok("[]".to_owned());
        }

        let rows = serde_json::to_string(&read.rows).unwrap_or_default();

        Ok(if read.truncated {
            format!("{rows}\n\n(Result truncated to {max_rows} rows.)")
        } else {
            rows
        })
    }

    /// Run a query that changes the database, once the user approved it when it needed. The schema is read again after
    /// a change of structure, so that the agent sees the table it just made.
    async fn write_query(&mut self, arguments: &Value) -> Result<String, String> {
        let sql = arguments["query"].as_str().unwrap_or_default().trim();
        let query = BoundQuery::new(sql, arguments.get("bindings"))?;
        let driver = self.driver()?;

        guards::assert_writable(&query, driver)?;
        guards::assert_query_allowed(sql, self.hidden_tables())?;
        self.assert_privileges(sql).await?;

        let changes_structure = guards::statement(&query, driver).is_none_or(|statement| {
            !matches!(
                statement,
                Statement::Insert(_)
                    | Statement::Update(_)
                    | Statement::Delete(_)
                    | Statement::Merge(_)
                    | Statement::Query(_)
            )
        });
        let browser = self.browser().await?;
        let changed = statement::write(&mut browser.database, &query)
            .await
            .map_err(|error| statement::error_message(&error))?;

        if !changes_structure {
            return Ok(format!("Query run successfully: {changed} row(s) affected."));
        }

        let config = self.config.as_ref().ok_or(NO_DATABASE)?;
        let schemas = Arc::clone(&self.schemas);

        if let Some(browser) = self.browser.as_mut() {
            let _ = browser.refresh(config, &schemas).await;
        }

        self.find_hidden();

        Ok("Query run successfully.".to_owned())
    }

    /// Write the row with the values the user submitted in the form of the call, and give it as the database wrote it.
    async fn create_record(&mut self, call_id: &str, arguments: &Value) -> Result<String, String> {
        let name = arguments["table"].as_str().unwrap_or_default();

        guards::assert_table_allowed(name, self.hidden_tables())?;
        self.access
            .require(Privilege::Insert, Some(name))
            .map_err(|denial| denial.english())?;

        let schema = self.schema().await?;
        let table = schema
            .table(name)
            .ok_or_else(|| message("database.errors.table_not_found", &[("table", name)]))?;
        let submission = match self.conversation_id {
            Some(conversation_id) => cache::pull::<Submission>(&submission_key(conversation_id, call_id))
                .await
                .ok()
                .flatten(),
            None => None,
        };

        let Some(submission) = submission.filter(|submission| submission.table == name) else {
            return Err("No form data was submitted for this call: the record was not created.".to_owned());
        };

        let browser = self.browser().await?;
        let record = RecordForm::of(table)
            .insert(&mut browser.database, &submission.values)
            .await
            .map_err(|error| error.to_string())?;

        Ok(format!(
            "Record created in `{name}`: {}",
            serde_json::to_string(&record).unwrap_or_default()
        ))
    }

    /// Send the mail the user submitted in the form of the call, and tell the model what was really sent.
    async fn send_mail(&mut self, call_id: &str, arguments: &Value) -> Result<String, String> {
        let (Some(user_id), Some(exports)) = (self.user_id, self.exports.as_ref()) else {
            return Err(NO_WORKING_FOLDER.to_owned());
        };
        let submission = match self.conversation_id {
            Some(conversation_id) => cache::pull::<OutgoingMail>(&mail::submission_key(conversation_id, call_id))
                .await
                .ok()
                .flatten(),
            None => None,
        };
        let Some(submission) = submission else {
            return Ok("The user did not submit the form: the mail was not sent.".to_owned());
        };

        let sent = mail::send(user_id, &submission, exports)
            .await
            .map_err(|error| error.english())?;
        let changes = mail::changes(&OutgoingMail::from_value(arguments), &submission);
        let attachments = if sent.attachments.is_empty() {
            "none".to_owned()
        } else {
            sent.attachments.join(", ")
        };
        let review = if changes.is_empty() {
            "The user sent your proposal without changing it.".to_owned()
        } else {
            format!(
                "The user changed your proposal in the form before sending it:\n{}\nOnly report the mail really sent \
                above: do not mention the values of your proposal anymore.",
                changes.join("\n")
            )
        };

        Ok([
            "Mail sent. Here is what was really sent:".to_owned(),
            format!("- Recipients: {}", sent.to.join(", ")),
            format!("- Subject: \"{}\"", submission.subject),
            format!("- Attachments: {attachments}"),
            review,
        ]
        .join("\n"))
    }

    /// List, add or remove the recipients allowed to receive a mail.
    async fn manage_mail_recipients(&mut self, arguments: &Value) -> Result<String, String> {
        let user_id = self.user_id.ok_or(NO_WORKING_FOLDER)?;
        let action = arguments["action"].as_str().unwrap_or_default();
        let email = arguments["email"].as_str().unwrap_or_default().trim();

        if !matches!(action, "list" | "add" | "remove") {
            return Err("Unknown action: use `list`, `add` or `remove`.".to_owned());
        }

        if action != "list" && email.is_empty() {
            return Err(format!("The `email` parameter is required for the `{action}` action."));
        }

        let refused = |failure: RecipientFailure| match failure {
            RecipientFailure::Refused(error) => message(error.key(), &[("email", error.email())]),
            RecipientFailure::Database(error) => error.to_string(),
        };

        match action {
            "add" => {
                let recipient = MailRecipient::add(user_id, email, arguments["name"].as_str())
                    .await
                    .map_err(refused)?;

                Ok(format!("\"{}\" is now one of the allowed recipients.", recipient.email))
            }
            "remove" => {
                MailRecipient::remove(user_id, email).await.map_err(refused)?;

                Ok(format!(
                    "\"{}\" is no longer one of the allowed recipients.",
                    normalized(email)
                ))
            }
            _ => {
                let recipients = MailRecipient::of_user(user_id)
                    .await
                    .map_err(|error| error.to_string())?;
                let sender = MailSetting::of(user_id)
                    .await
                    .map_err(|error| error.to_string())?
                    .map(|settings| settings.from_address);
                let lines: Vec<String> = sender
                    .map(|sender| format!("- {sender} (sender address of the user, always allowed)"))
                    .into_iter()
                    .chain(recipients.iter().map(|recipient| match &recipient.name {
                        Some(name) => format!("- {} ({name})", recipient.email),
                        None => format!("- {}", recipient.email),
                    }))
                    .collect();

                Ok(if lines.is_empty() {
                    "No allowed recipient.".to_owned()
                } else {
                    format!("Allowed recipients:\n{}", lines.join("\n"))
                })
            }
        }
    }

    /// Only an addition or a removal that changes the list asks for the permission of the user: otherwise the tool
    /// answers at once.
    async fn recipient_approval(&self, arguments: &Value) -> Option<String> {
        let user_id = self.user_id?;
        let email = normalized(arguments["email"].as_str().unwrap_or_default());

        if !is_valid_address(&email) {
            return None;
        }

        let key = match arguments["action"].as_str()? {
            "add" if !MailRecipient::is_allowed(user_id, &email).await.ok()? => "ai.approvals.add_recipient",
            "remove" if MailRecipient::is_listed(user_id, &email).await.ok()? => "ai.approvals.remove_recipient",
            _ => return None,
        };

        Some(json!({ "key": key, "params": { "email": email } }).to_string())
    }

    /// Export whole tables on a connection of their own, or the rows of a query on that of the answer, into an archive
    /// of the exports folder of the user.
    async fn export_database(&mut self, arguments: &Value) -> Result<Value, ArtifactError> {
        let destination = self
            .exports
            .clone()
            .ok_or_else(|| ArtifactError::Text("The project has no working folder.".to_owned()))?;
        let config = self
            .config
            .as_ref()
            .ok_or_else(|| ArtifactError::Text(NO_DATABASE.to_owned()))?;
        let settings = config.settings();
        let database_name = exports::database_name(&settings);
        let compression = match arguments["output"].as_str().filter(|output| !output.is_empty()) {
            Some(output) => Compression::named(output).ok_or_else(|| {
                let names: Vec<&str> = Compression::ALL.into_iter().map(Compression::name).collect();

                ArtifactError::Text(message(
                    "exports.errors.unknown_compression",
                    &[("compression", output), ("formats", &names.join(", "))],
                ))
            })?,
            None => self.export_settings.compression,
        };
        let format = match arguments["format"].as_str().filter(|format| !format.is_empty()) {
            Some(format) => Some(ExportFormat::named(format).ok_or_else(|| {
                ArtifactError::Text(format!("Unknown export format: {format}. Possible formats: sql, csv."))
            })?),
            None => None,
        };
        let only_tables: Vec<(String, Parts)> = arguments["onlyTables"]
            .as_array()
            .map(|tables| {
                tables
                    .iter()
                    .filter_map(|table| {
                        let name = table["table"].as_str().filter(|name| !name.is_empty())?;

                        Some((
                            name.to_owned(),
                            Parts {
                                schema: table["schema"].as_bool().unwrap_or(true),
                                data: table["data"].as_bool().unwrap_or(true),
                            },
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default();

        if arguments["query"]
            .as_str()
            .is_some_and(|query| !query.trim().is_empty())
        {
            if !only_tables.is_empty() {
                return Err(ArtifactError::Text(
                    "`query` and `onlyTables` cannot be combined: pass one or the other.".to_owned(),
                ));
            }

            if format.is_some_and(|format| format != ExportFormat::Csv) {
                return Err(ArtifactError::Text(
                    "The result of a query can only be exported as CSV: call this tool again with the csv format, or \
                     without `query` to export tables as SQL."
                        .to_owned(),
                ));
            }

            let query = self.select_query(arguments).await?;
            let browser = self.browser().await.map_err(ArtifactError::Text)?;

            browser.require_on_query(Privilege::Export, arguments["query"].as_str().unwrap_or_default())?;

            let database = &mut browser.database;
            let (exported, rows) =
                exports::export_query(database, &query, compression, &destination, &database_name).await?;

            return Ok(json!({
                "path": exported.path,
                "bytes": exported.bytes,
                "modified_at": exported.modified_at,
                "format": ExportFormat::Csv.name(),
                "output": compression.name(),
                "tables": "query",
                "rows": rows,
            }));
        }

        let format = format.unwrap_or(self.export_settings.format);
        let schema = self.schema().await.map_err(ArtifactError::Text)?;
        let selected = exports::select(&schema, &only_tables, self.hidden_tables())?;

        for selected in &selected {
            self.access.require(Privilege::Export, Some(&selected.table.name))?;
        }

        let mut database = Database::open(&settings, &self.tunnels, false)
            .await
            .map_err(|error| ArtifactError::Text(error.to_string()))?;
        let exported = exports::export_tables(
            &mut database,
            &schema,
            &selected,
            format,
            compression,
            &destination,
            &database_name,
        )
        .await;

        database.close().await;

        let exported = exported?;
        let tables = match only_tables.is_empty() {
            true => json!("all"),
            false => json!(only_tables.iter().map(|(name, _)| name).collect::<Vec<_>>()),
        };

        Ok(json!({
            "path": exported.path,
            "bytes": exported.bytes,
            "modified_at": exported.modified_at,
            "format": format.name(),
            "output": compression.name(),
            "tables": tables,
        }))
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

    /// The tables the diagram of the interface shows: all of them, or one table with, when asked, those linked to it
    /// by a foreign key. The diagram itself is drawn by the page: the model only learns which tables it shows.
    async fn show_schema_diagram(&mut self, arguments: &Value) -> Result<String, String> {
        let failure = |error: String| json!({ "success": false, "error": error }).to_string();
        let focused = &arguments["focusedTable"];

        if focused.is_null() || focused.as_object().is_some_and(serde_json::Map::is_empty) {
            let schema = self.schema().await?;
            let names: Vec<&str> = self
                .visible_tables(&schema)
                .into_iter()
                .map(|table| table.name.as_str())
                .collect();
            let count = names.len();

            return Ok(json!({
                "success": true,
                "focusedTable": null,
                "withRelatedTables": false,
                "displayedTables": names,
                "displayedTablesCount": count,
            })
            .to_string());
        }

        let Some(name) = focused["tableName"].as_str() else {
            return Ok(failure(
                "When `focusedTable` is set, it must hold the `tableName` key with the exact name of the target table."
                    .to_owned(),
            ));
        };
        let Some(with_related_tables) = focused["withRelatedTables"].as_bool() else {
            return Ok(failure(
                "When `focusedTable` is set with a `tableName`, it must also hold the `withRelatedTables` key with a \
                 boolean value."
                    .to_owned(),
            ));
        };

        if let Err(error) = guards::assert_table_allowed(name, self.hidden_tables()) {
            return Ok(failure(error));
        }

        let schema = self.schema().await?;

        if schema.table(name).is_none() {
            return Ok(failure(message("database.errors.focused_table_missing", &[])));
        }

        let displayed: Vec<String> = if with_related_tables {
            let tables = crate::erd::tables(&schema, self.hidden_tables());

            crate::erd::focus(&tables, name, 1)
                .unwrap_or_default()
                .into_iter()
                .map(|table| table.name)
                .collect()
        } else {
            Vec::new()
        };
        let count = displayed.len();

        Ok(json!({
            "success": true,
            "focusedTable": name,
            "withRelatedTables": with_related_tables,
            "displayedTables": displayed,
            "displayedTablesCount": count,
        })
        .to_string())
    }

    /// The SELECT of the arguments of a call, refused when it reaches a hidden table or the privileges of the user do
    /// not allow it.
    async fn select_query(&mut self, arguments: &Value) -> Result<SelectQuery, ArtifactError> {
        let hidden_tables = self.hidden_tables().to_vec();
        let query = SelectQuery::of(arguments, &hidden_tables, self.driver().map_err(ArtifactError::Text)?)?;

        query.allowed_by(self.browser().await.map_err(ArtifactError::Text)?)
    }

    async fn show_query_results(&mut self, arguments: &Value) -> Result<Value, ArtifactError> {
        let query = self.select_query(arguments).await?;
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

            self.select_query(kpi).await?;
            labels.push(label.to_owned());
        }

        Ok(json!({ "labels": labels, "count": kpis.len() }))
    }

    async fn show_chart(&mut self, arguments: &Value) -> Result<Value, ArtifactError> {
        let query = self.select_query(arguments).await?;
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

        if let Some(connection) = self.designer.and_then(|designer| designer.connection) {
            connection.close().await;
        }
    }
}

/// The arguments of a call, which some providers give as JSON text.
fn parsed(arguments: &Value) -> Value {
    match arguments {
        Value::String(text) => serde_json::from_str(text).unwrap_or(Value::Null),
        arguments => arguments.clone(),
    }
}

/// What a tool displaying an artifact answers: what the page needs to show it, or the reason it can't, as JSON the
/// model reads too.
/// The output of a display whose values the agent does not receive, reminding it so.
fn displayed(output: Result<Value, ArtifactError>) -> String {
    artifact_output(output.map(|output| match output {
        Value::Object(mut fields) => {
            fields.insert("note".to_owned(), Value::String(UNSEEN_VALUES.to_owned()));

            Value::Object(fields)
        }
        other => other,
    }))
}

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
