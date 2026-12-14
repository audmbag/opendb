use std::path::PathBuf;

use laravel::config::Section;

/// Where the MCP server writes the trace of the calls of external agents.
#[derive(Debug, Clone, Section)]
pub struct Mcp {
    /// The journal of the calls: `logs/mcp.log` in the application's storage unless set, as tests do.
    #[env("OPENDB_MCP_LOG")]
    pub log: Option<String>,
}

impl Mcp {
    pub fn log(&self) -> PathBuf {
        self.log
            .as_ref()
            .map_or_else(|| laravel::config().app.storage_path("logs/mcp.log"), PathBuf::from)
    }
}
