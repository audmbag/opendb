use laravel::model::{create, model};
use laravel::str::Ulid;
use laravel::time::Timestamp;

/// A script run in the SQL editor: what ran, from which file, and how it ended. Like the .sql files, the history of a
/// user in a project is theirs alone.
#[model]
pub struct QueryHistoryEntry {
    pub id: Ulid,
    pub project_id: Ulid,
    #[serde(skip)]
    pub user_id: u64,
    pub file: Option<String>,
    pub sql: String,
    pub succeeded: bool,
    /// The statements that ran, the refused one included.
    pub statements: i64,
    /// What the last statement gave: its rows, or the rows it changed.
    pub rows: Option<i64>,
    /// How long the statements ran, in milliseconds.
    pub duration: i64,
    pub error: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// What a run of the editor leaves in the history.
#[derive(Clone, Debug)]
pub struct HistoryRecord {
    pub file: Option<String>,
    pub sql: String,
    pub succeeded: bool,
    pub statements: i64,
    pub rows: Option<i64>,
    pub duration: i64,
    pub error: Option<String>,
}

impl QueryHistoryEntry {
    /// The runs kept for each user in each project: the oldest ones are forgotten as new ones come.
    pub const KEPT_ENTRIES: usize = 500;

    /// The runs a search shows at most.
    pub const SHOWN_ENTRIES: u64 = 100;

    /// Keep the run, then forget the runs beyond the ones kept. The identifiers follow the order of the runs.
    pub async fn record(project_id: Ulid, user_id: u64, record: HistoryRecord) -> laravel::Result<()> {
        create!(QueryHistoryEntry {
            project_id,
            user_id,
            file: record.file,
            sql: record.sql,
            succeeded: record.succeeded,
            statements: record.statements,
            rows: record.rows,
            duration: record.duration,
            error: record.error,
        })
        .await?;

        let kept: Vec<Ulid> = Self::of(project_id, user_id)
            .order_by(Self::id.desc())
            .limit(Self::KEPT_ENTRIES as u64)
            .pluck(Self::id)
            .await?;

        if let Some(oldest_kept) = kept.last()
            && kept.len() == Self::KEPT_ENTRIES
        {
            Self::of(project_id, user_id)
                .filter(Self::id.lt(*oldest_kept))
                .delete()
                .await?;
        }

        Ok(())
    }

    /// The latest runs of the user in the project, the most recent first, whose script holds the search when one is
    /// given: its wildcards are searched as such.
    pub async fn search(project_id: Ulid, user_id: u64, search: Option<&str>) -> laravel::Result<Vec<Self>> {
        let mut query = Self::of(project_id, user_id);

        if let Some(search) = search.filter(|search| !search.is_empty()) {
            query = query.filter(Self::sql.contains(search));
        }

        query.order_by(Self::id.desc()).limit(Self::SHOWN_ENTRIES).get().await
    }

    pub async fn clear(project_id: Ulid, user_id: u64) -> laravel::Result<()> {
        Self::of(project_id, user_id).delete().await?;

        Ok(())
    }

    fn of(project_id: Ulid, user_id: u64) -> laravel::db::Builder<Self> {
        Self::query()
            .filter(Self::project_id.eq(project_id))
            .filter(Self::user_id.eq(user_id))
    }
}
