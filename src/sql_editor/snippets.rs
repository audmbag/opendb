//! The snippets of the editor of a project, kept in `snippets.json` of the working folder of the user, next to their
//! .sql files: the snippets they wrote, and the names of the snippets of opendb they hid. Nothing of them is stored in
//! the database.

use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::sql_editor::files::{FileError, Workspace};

const FILE: &str = "snippets.json";

/// The most snippets, and hidden names, a project keeps.
pub const MAX_SNIPPETS: usize = 200;

/// A name typed in the editor to find the snippet: letters, digits, dashes and underscores, a letter first.
static LABEL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^[a-z][a-z0-9_-]{0,39}$").expect("the pattern is valid"));

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snippet {
    pub label: String,
    #[serde(default)]
    pub detail: String,
    pub template: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct SnippetConfig {
    pub snippets: Vec<Snippet>,
    pub hidden: Vec<String>,
    /// Whether the file could not be read: it is reported rather than replaced, as it may have been written by hand.
    pub invalid: bool,
}

/// The configuration of the project, empty until the user changes it.
pub async fn read(workspace: &Workspace) -> SnippetConfig {
    let Ok(content) = tokio::fs::read_to_string(workspace.path(FILE)).await else {
        return SnippetConfig::default();
    };
    let invalid = SnippetConfig {
        invalid: true,
        ..SnippetConfig::default()
    };
    let Ok(data) = serde_json::from_str::<Value>(&content) else {
        return invalid;
    };
    let snippets = data.get("snippets").cloned().unwrap_or(Value::Array(Vec::new()));
    let hidden = data.get("hidden").cloned().unwrap_or(Value::Array(Vec::new()));
    let (Value::Array(snippets), Value::Array(hidden)) = (snippets, hidden) else {
        return invalid;
    };
    let text = |value: Option<&Value>| match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    };

    SnippetConfig {
        snippets: snippets
            .iter()
            .filter(|snippet| snippet.is_object())
            .map(|snippet| Snippet {
                label: text(snippet.get("label")),
                detail: text(snippet.get("detail")),
                template: text(snippet.get("template")),
            })
            .collect(),
        hidden: hidden.iter().map(|name| text(Some(name))).collect(),
        invalid: false,
    }
}

/// Replace the configuration of the project: the panel always sends every snippet.
pub async fn write(workspace: &Workspace, snippets: &[Snippet], hidden: &[String]) -> Result<(), FileError> {
    let path = workspace.path(FILE);
    let directory = workspace.path("");
    let project_exists = tokio::fs::metadata(workspace.project_path())
        .await
        .is_ok_and(|metadata| metadata.is_dir());

    if !project_exists || tokio::fs::create_dir_all(&directory).await.is_err() {
        return Err(FileError::unwritable_directory(&directory));
    }

    let mut unique: Vec<String> = Vec::new();

    for name in hidden {
        if !unique.contains(name) {
            unique.push(name.clone());
        }
    }

    let content = serde_json::to_string_pretty(&serde_json::json!({ "snippets": snippets, "hidden": unique }))
        .unwrap_or_default();

    tokio::fs::write(&path, format!("{content}\n"))
        .await
        .map_err(|_| FileError::unwritable_directory(&directory))
}

/// The errors of the snippets sent, by field, as validation keys.
pub fn errors(snippets: &[Snippet], hidden: &[String]) -> Vec<(String, String)> {
    let mut errors = Vec::new();
    let max = |max: usize| serde_json::json!({ "key": "validation.max.array", "params": { "max": max } }).to_string();

    if snippets.len() > MAX_SNIPPETS {
        errors.push(("snippets".to_owned(), max(MAX_SNIPPETS)));
    }

    if hidden.len() > MAX_SNIPPETS {
        errors.push(("hidden".to_owned(), max(MAX_SNIPPETS)));
    }

    for (index, snippet) in snippets.iter().enumerate() {
        if !LABEL.is_match(&snippet.label) {
            errors.push((format!("snippets.{index}.label"), "requests.snippets.label".to_owned()));
        } else if snippets[..index]
            .iter()
            .any(|other| other.label.eq_ignore_ascii_case(&snippet.label))
        {
            errors.push((
                format!("snippets.{index}.label"),
                "requests.snippets.distinct".to_owned(),
            ));
        }

        if snippet.detail.chars().count() > 120 {
            errors.push((
                format!("snippets.{index}.detail"),
                serde_json::json!({ "key": "validation.max.string", "params": { "max": 120 } }).to_string(),
            ));
        }

        if snippet.template.trim().is_empty() {
            errors.push((
                format!("snippets.{index}.template"),
                "requests.snippets.empty".to_owned(),
            ));
        } else if snippet.template.chars().count() > 10_000 {
            errors.push((
                format!("snippets.{index}.template"),
                serde_json::json!({ "key": "validation.max.string", "params": { "max": 10_000 } }).to_string(),
            ));
        }
    }

    for (index, name) in hidden.iter().enumerate() {
        if name.chars().count() > 40 {
            errors.push((
                format!("hidden.{index}"),
                serde_json::json!({ "key": "validation.max.string", "params": { "max": 40 } }).to_string(),
            ));
        }
    }

    errors
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snippet(label: &str, template: &str) -> Snippet {
        Snippet {
            label: label.to_owned(),
            detail: String::new(),
            template: template.to_owned(),
        }
    }

    #[test]
    fn the_labels_are_checked_and_distinct() {
        let errors = errors(
            &[
                snippet("sel", "SELECT 1"),
                snippet("SEL", "x"),
                snippet("1x", "y"),
                snippet("ok", " "),
            ],
            &[],
        );
        let fields: Vec<&str> = errors.iter().map(|(field, _)| field.as_str()).collect();

        assert_eq!(fields, ["snippets.1.label", "snippets.2.label", "snippets.3.template"]);
    }

    #[tokio::test]
    async fn the_configuration_is_written_then_read_and_a_broken_file_reported() {
        let root = std::env::temp_dir().join(format!("opendb-snippets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let workspace = Workspace::new(root.to_str().unwrap(), 1);

        assert_eq!(read(&workspace).await, SnippetConfig::default());

        write(
            &workspace,
            &[snippet("top", "SELECT * FROM ${1:t} LIMIT 10")],
            &["sel".into(), "sel".into()],
        )
        .await
        .unwrap();

        let config = read(&workspace).await;

        assert_eq!(config.snippets[0].template, "SELECT * FROM ${1:t} LIMIT 10");
        assert_eq!(config.hidden, ["sel"]);

        std::fs::write(workspace.path(FILE), "{ broken").unwrap();
        assert!(read(&workspace).await.invalid);

        std::fs::remove_dir_all(&root).unwrap();
    }
}
