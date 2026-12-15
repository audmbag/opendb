//! What the agent remembers about the project, read and changed by the user in the settings of the project.

use laravel::http::Json;
use laravel::prelude::*;
use laravel::validation::invalid;
use serde_json::{Value, json};

use crate::models::{MemoryEntry, MemoryFailure, Project};

/// The entries of the memory, with the most it may hold.
pub async fn index(project: Project) -> laravel::Result<Json<Value>> {
    Ok(Json(json!({
        "data": MemoryEntry::notes(project.id).await?,
        "max": MemoryEntry::MAX_ENTRIES,
    })))
}

/// An entry of the memory as the user left it: a new one has no date yet.
#[laravel::input]
pub struct MemoryEntryInput {
    #[validate(
        required.message("validation.required"),
        max_length(1000).message(r#"{"key":"validation.max.string","params":{"max":":max"}}"#),
    )]
    pub note: String,
    #[validate(date_format("%Y-%m-%d").message(r#"{"key":"validation.date_format","params":{"format":"Y-m-d"}}"#))]
    pub date: Option<String>,
}

/// Every entry of the memory, in the order the user left them.
#[laravel::input]
#[validate(authenticated)]
pub struct MemoryInput {
    #[validate(max_items(100).message(r#"{"key":"validation.max.array","params":{"max":":max"}}"#))]
    #[serde(default)]
    pub entries: Vec<MemoryEntryInput>,
}

/// Put the entries the user left in place of the memory.
pub async fn update(project: Project, Valid(input): Valid<MemoryInput>) -> laravel::Result<Json<Value>> {
    save(&project, input).await?;

    Ok(Json(json!({
        "data": MemoryEntry::notes(project.id).await?,
        "message": "projects.messages.memory_saved",
    })))
}

/// Keep the entries of the input in place of the memory of the project.
pub async fn save(project: &Project, input: MemoryInput) -> laravel::Result<()> {
    let notes: Vec<(Option<String>, String)> = input
        .entries
        .into_iter()
        .map(|entry| (entry.date, entry.note))
        .collect();

    match MemoryEntry::sync(project.id, &notes).await {
        Ok(()) => {}
        Err(MemoryFailure::Refused(error)) => {
            invalid!(entries => json!({ "key": error.key(), "params": error.params() }).to_string())
        }
        Err(MemoryFailure::Database(error)) => return Err(error),
    }

    Ok(())
}
