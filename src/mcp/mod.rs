//! The access of external agents to the database of a project, through the MCP server of opendb: an MCP client starts it
//! with `mcp:serve` and the token of a user in its environment, and reads the database with the privileges of that user.

mod journal;
pub mod server;

use laravel::prelude::*;
use laravel::time::Timestamp;
use serde::Serialize;
use serde_json::{Value, json};

use crate::installation::Installation;
use crate::lang::Locale;
use crate::models::{DriverConfig, McpToken, Project, ProjectPolicy, ProjectStatus, User};
use crate::privileges::PrivilegeSet;

/// The variable of the environment of the MCP client that holds the token: it stays out of the arguments of the process.
pub const TOKEN_VARIABLE: &str = "OPENDB_MCP_TOKEN";

/// Why the access is refused, as a key of lang/.
#[derive(Debug, PartialEq)]
pub enum AccessError {
    MissingToken,
    UnknownToken,
    ProjectOutOfReach(String),
}

impl AccessError {
    pub fn key(&self) -> &'static str {
        match self {
            Self::MissingToken => "mcp.errors.missing_token",
            Self::UnknownToken => "mcp.errors.unknown_token",
            Self::ProjectOutOfReach(_) => "mcp.errors.project_out_of_reach",
        }
    }

    fn project(&self) -> &str {
        match self {
            Self::ProjectOutOfReach(project) => project,
            Self::MissingToken | Self::UnknownToken => "",
        }
    }

    pub fn message(&self, locale: Locale) -> String {
        locale.message(self.key(), &[("project", self.project())])
    }

    /// The refusal as the page translates it.
    pub fn translatable(&self) -> String {
        json!({ "key": self.key(), "params": { "project": self.project() } }).to_string()
    }
}

/// An access that failed: refused, or the database of opendb could not be read.
#[derive(Debug)]
pub enum AccessFailure {
    Refused(AccessError),
    Database(laravel::Error),
}

impl From<laravel::Error> for AccessFailure {
    fn from(error: laravel::Error) -> Self {
        Self::Database(error)
    }
}

impl From<AccessError> for AccessFailure {
    fn from(error: AccessError) -> Self {
        Self::Refused(error)
    }
}

/// Who the external agent acts for, once its token is checked: the user, their project and its connection.
pub struct McpSession {
    pub token: McpToken,
    pub user: User,
    pub project: Project,
    pub config: DriverConfig,
}

/// A token as the settings list it, with the name of its project.
#[derive(Serialize)]
pub struct TokenEntry {
    pub id: String,
    pub name: String,
    pub project_id: String,
    pub project: Option<ProjectName>,
    pub last_used_at: Option<Timestamp>,
    pub created_at: Timestamp,
}

#[derive(Serialize)]
pub struct ProjectName {
    pub id: String,
    pub name: String,
}

/// A new token of the user on a project they may open, with its value in clear: the only time it can be shown.
pub async fn issue(user: &User, project: &Project, name: &str) -> Result<(McpToken, String), AccessFailure> {
    if project.status == ProjectStatus::Draft || !user.can(ProjectPolicy::view, project).await? {
        return Err(AccessError::ProjectOutOfReach(project.name.clone()).into());
    }

    Ok(McpToken::issue(user, project, name).await?)
}

/// Find who the external agent acts for from its token. The access to the project is checked again at each start, since
/// the privileges of the user may have been revoked since the token was issued.
pub async fn authenticate(plain_token: Option<&str>) -> Result<McpSession, AccessFailure> {
    let plain_token = plain_token
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .ok_or(AccessError::MissingToken)?;
    let token = McpToken::find_by_plain_token(plain_token)
        .await?
        .ok_or(AccessError::UnknownToken)?;
    let user = User::find_or_fail(token.user_id).await?;
    let project = Project::find_or_fail(token.project_id).await?;
    let config = DriverConfig::query()
        .filter(DriverConfig::project_id.eq(project.id))
        .first()
        .await?;

    let config = match config {
        Some(config)
            if project.status != ProjectStatus::Draft && PrivilegeSet::of(&user).await?.has_any_on(&project.key()) =>
        {
            config
        }
        _ => return Err(AccessError::ProjectOutOfReach(project.name).into()),
    };

    Ok(McpSession {
        token: token.touch().await?,
        user,
        project,
        config,
    })
}

/// The tokens of the user, the latest first, with the name of their project.
pub async fn tokens_of(user: &User) -> laravel::Result<Vec<TokenEntry>> {
    let tokens = McpToken::of_user(user.id).await?;
    let ids: Vec<_> = tokens.iter().map(|token| token.project_id).collect();
    let projects = Project::query().filter(Project::id.is_in(&ids)).get().await?;

    Ok(tokens
        .into_iter()
        .map(|token| TokenEntry {
            project: projects
                .iter()
                .find(|project| project.id == token.project_id)
                .map(|project| ProjectName {
                    id: project.key(),
                    name: project.name.clone(),
                }),
            id: token.id,
            name: token.name,
            project_id: token.project_id.to_string(),
            last_used_at: token.last_used_at,
            created_at: token.created_at,
        })
        .collect())
}

/// The entry an MCP client (Claude Code, Cursor, Zed…) needs to start the server of opendb on the project of a token.
/// An installed opendb is started by the command that follows its updates. From the sources, the server is this very
/// executable, started in the folder of the application, whose `.env` and database it reads.
pub fn client_config(project: &Project, plain_token: &str) -> Value {
    let mut env = json!({ TOKEN_VARIABLE: plain_token });
    let command = match Installation::current() {
        Some(installation) => installation.command().display().to_string(),
        None => {
            env["APP_BASE_PATH"] = json!(
                std::env::current_dir()
                    .map(|path| path.display().to_string())
                    .unwrap_or_default()
            );

            std::env::current_exe().map_or_else(|_| "opendb".to_owned(), |path| path.display().to_string())
        }
    };

    json!({
        "mcpServers": {
            format!("opendb-{}", project.name.ascii().slug()): {
                "command": command,
                "args": ["mcp:serve"],
                "env": env,
            },
        },
    })
}
