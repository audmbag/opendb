use laravel::db;
use laravel::model::{create, model, update};
use laravel::prelude::*;
use laravel::str::Ulid;
use laravel::time::Timestamp;
use serde::Serialize;

/// A fact the agent remembers about a project, shared by all its conversations and given in its instructions.
#[model]
pub struct MemoryEntry {
    pub id: u64,
    pub project_id: Ulid,
    pub note: String,
    /// The day the entry was written, as `YYYY-MM-DD`.
    pub written_on: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// An entry as the settings of the project show it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct MemoryNote {
    pub date: String,
    pub note: String,
}

/// Why the memory refuses a change: a `{key, params}` of lang/, read by the model in English and by the page in the
/// language of the user.
#[derive(Debug, PartialEq)]
pub enum MemoryError {
    Full,
    TooMany,
    NoMatch(String),
    SeveralMatches(String),
}

impl MemoryError {
    pub fn key(&self) -> &'static str {
        match self {
            Self::Full => "memory.errors.full",
            Self::TooMany => "memory.errors.too_many",
            Self::NoMatch(_) => "memory.errors.no_match",
            Self::SeveralMatches(_) => "memory.errors.several_matches",
        }
    }

    pub fn params(&self) -> serde_json::Value {
        match self {
            Self::Full | Self::TooMany => serde_json::json!({ "max": MemoryEntry::MAX_ENTRIES }),
            Self::NoMatch(text) | Self::SeveralMatches(text) => serde_json::json!({ "match": text }),
        }
    }
}

/// A change of the memory that failed: refused, or not saved.
#[derive(Debug)]
pub enum MemoryFailure {
    Refused(MemoryError),
    Database(laravel::Error),
}

impl From<laravel::Error> for MemoryFailure {
    fn from(error: laravel::Error) -> Self {
        Self::Database(error)
    }
}

impl From<MemoryError> for MemoryFailure {
    fn from(error: MemoryError) -> Self {
        Self::Refused(error)
    }
}

impl MemoryEntry {
    /// The most entries a project keeps, so that the memory given in the instructions stays short.
    pub const MAX_ENTRIES: usize = 100;

    /// The entries of the project, in the order they were written.
    pub async fn of_project(project_id: Ulid) -> laravel::Result<Vec<Self>> {
        Self::query()
            .filter(Self::project_id.eq(project_id))
            .order_by(Self::id)
            .get()
            .await
    }

    /// The memory as the instructions of the agent give it, one entry per line.
    pub async fn content(project_id: Ulid) -> laravel::Result<String> {
        Ok(Self::of_project(project_id)
            .await?
            .iter()
            .map(|entry| format!("- [{}] {}", entry.written_on, entry.note))
            .collect::<Vec<_>>()
            .join("\n"))
    }

    pub async fn notes(project_id: Ulid) -> laravel::Result<Vec<MemoryNote>> {
        Ok(Self::of_project(project_id)
            .await?
            .into_iter()
            .map(|entry| MemoryNote {
                date: entry.written_on,
                note: entry.note,
            })
            .collect())
    }

    /// Write a new entry at the end of the memory.
    pub async fn add(project_id: Ulid, note: &str) -> Result<(), MemoryFailure> {
        if Self::query().filter(Self::project_id.eq(project_id)).count().await? as usize >= Self::MAX_ENTRIES {
            return Err(MemoryError::Full.into());
        }

        create!(MemoryEntry {
            project_id,
            note: note.squish(),
            written_on: today(),
        })
        .await?;

        Ok(())
    }

    /// Write the note in place of the only entry containing `text`, dated of today.
    pub async fn replace(project_id: Ulid, text: &str, note: &str) -> Result<(), MemoryFailure> {
        let mut entry = Self::matching(project_id, text).await?;

        update!(entry {
            note: note.squish(),
            written_on: today(),
        })
        .await?;

        Ok(())
    }

    /// Forget the only entry containing `text`.
    pub async fn remove(project_id: Ulid, text: &str) -> Result<(), MemoryFailure> {
        Self::matching(project_id, text).await?.delete().await?;

        Ok(())
    }

    /// Put these entries in place of the memory, in their order. An entry without a date is dated of today.
    pub async fn sync(project_id: Ulid, notes: &[(Option<String>, String)]) -> Result<(), MemoryFailure> {
        if notes.len() > Self::MAX_ENTRIES {
            return Err(MemoryError::TooMany.into());
        }

        db::transaction(async |_| {
            Self::query().filter(Self::project_id.eq(project_id)).delete().await?;

            for (date, note) in notes {
                create!(MemoryEntry {
                    project_id,
                    note: note.squish(),
                    written_on: date.clone().unwrap_or_else(today),
                })
                .await?;
            }

            Ok(())
        })
        .await?;

        Ok(())
    }

    /// The only entry of the project containing `text`, whatever its case.
    async fn matching(project_id: Ulid, text: &str) -> Result<Self, MemoryFailure> {
        let text = text.trim();
        let lowercase = text.to_lowercase();
        let mut found: Vec<Self> = Self::of_project(project_id)
            .await?
            .into_iter()
            .filter(|entry| entry.note.to_lowercase().contains(&lowercase))
            .collect();

        match found.len() {
            1 => Ok(found.remove(0)),
            0 => Err(MemoryError::NoMatch(text.to_owned()).into()),
            _ => Err(MemoryError::SeveralMatches(text.to_owned()).into()),
        }
    }
}

fn today() -> String {
    laravel::now().format("%Y-%m-%d").to_string()
}
