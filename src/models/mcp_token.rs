use laravel::model::{create, model, update};
use laravel::str::Ulid;
use laravel::time::Timestamp;
use sha2::{Digest, Sha256};

use crate::models::{Project, User};

/// The access an external agent has, through the MCP server of opendb, to the database of one project, with the
/// privileges of the user who issued it. Only the hash of the token is kept.
#[model]
pub struct McpToken {
    pub id: String,
    #[serde(skip)]
    pub user_id: u64,
    pub project_id: Ulid,
    pub name: String,
    #[serde(skip)]
    pub token_hash: String,
    pub last_used_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl McpToken {
    pub const ID_PREFIX: &str = "mcp_";
    pub const TOKEN_PREFIX: &str = "odb_";

    /// The tokens of the user, the latest first.
    pub async fn of_user(user_id: u64) -> laravel::Result<Vec<Self>> {
        Self::query()
            .filter(Self::user_id.eq(user_id))
            .order_by(Self::created_at.desc())
            .order_by(Self::id.desc())
            .get()
            .await
    }

    pub async fn find_of_user(user_id: u64, id: &str) -> laravel::Result<Option<Self>> {
        Self::query()
            .filter(Self::user_id.eq(user_id))
            .filter(Self::id.eq(id))
            .first()
            .await
    }

    pub async fn find_by_plain_token(plain_token: &str) -> laravel::Result<Option<Self>> {
        Self::query()
            .filter(Self::token_hash.eq(Self::hash(plain_token)))
            .first()
            .await
    }

    /// A new token of the user on the project, with its value in clear: the only time it exists.
    pub async fn issue(user: &User, project: &Project, name: &str) -> laravel::Result<(Self, String)> {
        let plain_token = format!("{}{}", Self::TOKEN_PREFIX, laravel::str::random(48));
        let token = create!(McpToken {
            id: format!("{}{}", Self::ID_PREFIX, laravel::str::ulid().to_string().to_lowercase()),
            user_id: user.id,
            project_id: project.id,
            name: name.trim(),
            token_hash: Self::hash(&plain_token),
            last_used_at: None::<Timestamp>,
        })
        .await?;

        Ok((token, plain_token))
    }

    pub async fn touch(mut self) -> laravel::Result<Self> {
        update!(self {
            last_used_at: Some(laravel::now())
        })
        .await?;

        Ok(self)
    }

    fn hash(plain_token: &str) -> String {
        Sha256::digest(plain_token.trim().as_bytes())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }
}
