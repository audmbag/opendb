//! The MCP server of opendb: it lets external agents read the database of the project of their token, with the tools of
//! the agent of opendb that only read it, on the database as the user may reach it.

use std::sync::Arc;
use std::time::Instant;

use laravel::context::Context;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation, ListToolsResult,
    PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool, ToolAnnotations,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler};
use serde_json::{Map, Value};
use tokio::sync::Mutex;

use crate::ai::instructions::AccessMode;
use crate::ai::settings::AgentSettings;
use crate::ai::tools::{AgentTool, Toolbox};
use crate::exports::settings::ExportSettings;
use crate::mcp::McpSession;
use crate::mcp::journal::{self, ToolCall};
use crate::privileges::TableAccess;
use crate::ssh::Tunnels;
use crate::tables::Schemas;

/// The tools external agents may call, by their name in MCP.
const TOOLS: [(&str, AgentTool); 6] = [
    ("list_tables", AgentTool::ListTables),
    ("focus_table", AgentTool::FocusTable),
    ("database_schema", AgentTool::DatabaseSchema),
    ("read_query", AgentTool::ReadQuery),
    ("explain_query", AgentTool::ExplainQuery),
    ("profile_table", AgentTool::ProfileTable),
];

pub struct OpenDbServer {
    session: McpSession,
    max_rows: usize,
    toolbox: Mutex<Toolbox>,
    /// The context of the command that started the server: the SDK answers each request in a task of its own, where
    /// the database of opendb is only reached within it.
    context: Option<Context>,
}

impl OpenDbServer {
    pub async fn new(session: McpSession) -> laravel::Result<Self> {
        let max_rows = AgentSettings::of(&session.user).max_rows;
        let access = TableAccess::of(&session.user, &session.project.key()).await?;
        let tools: Vec<AgentTool> = TOOLS.iter().map(|(_, tool)| *tool).collect();
        let toolbox = Toolbox::new(
            AccessMode::ReadOnly,
            Some(session.config.clone()),
            laravel::resolve::<Tunnels>().await?.into(),
            laravel::resolve::<Schemas>().await?.into(),
        )
        .in_project(session.project.id)
        .with_max_rows(max_rows)
        .with_access(access)
        .only(&tools);

        Ok(Self {
            session,
            max_rows,
            toolbox: Mutex::new(toolbox),
            context: Context::current(),
        })
    }

    /// Close the connection to the database of the project, once the client is gone.
    pub async fn close(self) {
        self.toolbox.into_inner().close().await;
    }

    fn instructions(&self) -> String {
        format!(
            "Read-only access to the {} database of the opendb project \"{}\". Start with list_tables, then focus_table \
            on the tables you need, before writing a read_query. The tables hidden from the agent are out of reach, and \
            the queries that change the database are refused.",
            self.session.config.driver_id.name(),
            self.session.project.name
        )
    }

    pub fn tools(&self) -> Vec<Tool> {
        TOOLS
            .iter()
            .map(|(name, tool)| {
                let definition = tool.definition(self.max_rows, ExportSettings::default());
                let schema = match definition.schema {
                    Some(Value::Object(schema)) => schema,
                    _ => Map::new(),
                };
                let description = description(*tool).unwrap_or_else(|| definition.description.unwrap_or_default());

                Tool::new(*name, description, Arc::new(schema))
                    .with_title(headline(name))
                    .with_annotations(ToolAnnotations::new().read_only(true))
            })
            .collect()
    }

    /// The answer of the tool, and whether it failed, so that the client knows the call did not succeed.
    async fn answer(&self, tool: AgentTool, arguments: &Value) -> (String, bool) {
        let mut toolbox = self.toolbox.lock().await;

        match tool {
            AgentTool::ProfileTable => match toolbox.profile(arguments).await {
                Ok(profile) => (profile, false),
                Err(error) => (error, true),
            },
            AgentTool::ExplainQuery => {
                let answer = toolbox
                    .answer("", tool.name(), arguments)
                    .await
                    .unwrap_or_else(|error| error);
                let failed = serde_json::from_str::<Value>(&answer)
                    .is_ok_and(|summary| summary["success"] == Value::Bool(false));

                (answer, failed)
            }
            _ => match toolbox.answer("", tool.name(), arguments).await {
                Ok(answer) => (answer, false),
                Err(error) => (error, true),
            },
        }
    }
}

/// The description of a tool when the one of the agent of opendb speaks of its interface, which the external agent
/// doesn't see.
fn description(tool: AgentTool) -> Option<String> {
    match tool {
        AgentTool::ExplainQuery => Some(
            "Computes the execution plan of a SELECT query, without running it, and returns a summary of its steps with \
            alerts on the costly ones (full table scan, temporary sort). Rely on it to explain why a query is slow and \
            to suggest concrete indexes (CREATE INDEX …). Pass the SELECT query as it is, without the EXPLAIN keyword."
                .to_owned(),
        ),
        AgentTool::ProfileTable => Some(format!(
            "Returns the data profile of a table: for each column, the number and the rate of NULL values, the number of \
            distinct values, the minimum and the maximum, the length of the texts and the most frequent values \
            (computed on a sample of {} rows). Use it to judge the quality or the distribution of the data of a table. \
            The `tableName` parameter is the exact name of the table.",
            crate::ai::artifacts::profile::SAMPLE_SIZE
        )),
        _ => None,
    }
}

/// `list_tables` as `List Tables`.
fn headline(name: &str) -> String {
    name.split('_')
        .map(|word| {
            let mut letters = word.chars();

            letters
                .next()
                .map(|first| first.to_uppercase().chain(letters).collect::<String>())
                .unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

impl ServerHandler for OpenDbServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("opendb", env!("CARGO_PKG_VERSION")))
            .with_instructions(self.instructions())
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(self.tools()))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let Some((name, tool)) = TOOLS.iter().find(|(name, _)| *name == request.name) else {
            return Err(ErrorData::invalid_params(
                format!("There is no `{}` tool.", request.name),
                None,
            ));
        };
        let arguments = Value::Object(request.arguments.unwrap_or_default());
        let call = async {
            let started_at = Instant::now();
            let (answer, failed) = self.answer(*tool, &arguments).await;

            journal::record(
                &self.session,
                ToolCall {
                    tool: name,
                    arguments: &arguments,
                    duration: started_at.elapsed(),
                    failed,
                },
            )
            .await;

            (answer, failed)
        };
        let (answer, failed) = match self.context.clone() {
            Some(context) => context.scope(call).await,
            None => call.await,
        };

        let content = vec![ContentBlock::text(answer)];

        Ok(if failed {
            CallToolResult::error(content)
        } else {
            CallToolResult::success(content)
        }
        .into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_title_of_a_tool_is_its_name_in_words() {
        assert_eq!(headline("list_tables"), "List Tables");
        assert_eq!(headline("read_query"), "Read Query");
    }
}
