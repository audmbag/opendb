//! The place of each table the user moved in their diagram of a project, kept in `erd.json` of their workspace. The
//! tables never moved are absent: the diagram lays them out itself.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::sql_editor::files::{FileError, Workspace};

pub const FILE: &str = "erd.json";

/// The place of a table in the diagram.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Position {
    pub table: String,
    pub x: f64,
    pub y: f64,
}

#[derive(Serialize)]
struct Point {
    x: f64,
    y: f64,
}

/// The saved places but those of the hidden tables, empty when the file is missing or cannot be read: the diagram is
/// then laid out again.
pub async fn read(workspace: &Workspace, hidden: &[String]) -> Vec<Position> {
    let Ok(text) = tokio::fs::read_to_string(workspace.path(FILE)).await else {
        return Vec::new();
    };
    let Ok(data) = serde_json::from_str::<Value>(&text) else {
        return Vec::new();
    };
    let Some(positions) = data.get("positions").and_then(Value::as_object) else {
        return Vec::new();
    };

    positions
        .iter()
        .filter(|(table, _)| !hidden.iter().any(|name| name.eq_ignore_ascii_case(table)))
        .filter_map(|(table, position)| {
            Some(Position {
                table: table.clone(),
                x: number(position.get("x")?)?,
                y: number(position.get("y")?)?,
            })
        })
        .collect()
}

/// A number, or a text holding one, like PHP's `is_numeric` accepts it.
pub fn number(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }
}

/// Replace the saved places. Without any, the file is removed so that the diagram is laid out again.
///
/// # Errors
///
/// When the folder of the project is missing or its workspace cannot be written.
pub async fn write(workspace: &Workspace, positions: &[Position]) -> Result<(), FileError> {
    let path = workspace.path(FILE);
    let directory = path.parent().map(std::path::Path::to_path_buf).unwrap_or_default();

    if !tokio::fs::metadata(workspace.project_path())
        .await
        .is_ok_and(|metadata| metadata.is_dir())
        || tokio::fs::create_dir_all(&directory).await.is_err()
    {
        return Err(FileError::unwritable_directory(&directory));
    }

    if positions.is_empty() {
        let _ = tokio::fs::remove_file(&path).await;

        return Ok(());
    }

    let by_table: BTreeMap<&str, Point> = positions
        .iter()
        .map(|position| {
            (
                position.table.as_str(),
                Point {
                    x: round(position.x),
                    y: round(position.y),
                },
            )
        })
        .collect();
    let mut text = pretty(&serde_json::json!({ "positions": by_table }));

    text.push('\n');

    tokio::fs::write(&path, text)
        .await
        .map_err(|_| FileError::unwritable_directory(&directory))
}

fn round(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

/// JSON indented by four spaces, as PHP writes it.
pub fn pretty(value: &impl Serialize) -> String {
    let mut bytes = Vec::new();
    let mut serializer =
        serde_json::Serializer::with_formatter(&mut bytes, serde_json::ser::PrettyFormatter::with_indent(b"    "));

    let _ = value.serialize(&mut serializer);

    String::from_utf8(bytes).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_places_are_written_then_read_but_those_of_the_hidden_tables() {
        let project = std::env::temp_dir().join(format!("opendb-erd-{}", laravel::str::ulid()));

        tokio::fs::create_dir_all(&project).await.unwrap();

        let workspace = Workspace::new(&project.to_string_lossy(), 7);
        let positions = vec![
            Position {
                table: "orders".to_owned(),
                x: 10.126,
                y: -4.0,
            },
            Position {
                table: "customers".to_owned(),
                x: 1.0,
                y: 2.5,
            },
        ];

        write(&workspace, &positions).await.unwrap();

        let text = tokio::fs::read_to_string(workspace.path(FILE)).await.unwrap();

        assert!(text.starts_with("{\n    \"positions\": {\n        \"customers\""));
        assert_eq!(
            read(&workspace, &["ORDERS".to_owned()]).await,
            vec![Position {
                table: "customers".to_owned(),
                x: 1.0,
                y: 2.5
            }]
        );
        assert_eq!(read(&workspace, &[]).await[1].x, 10.13);

        write(&workspace, &[]).await.unwrap();

        assert!(read(&workspace, &[]).await.is_empty());

        let _ = tokio::fs::remove_dir_all(&project).await;
    }
}
