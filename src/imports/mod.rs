//! The imports of the Tables page: a SQL script run in the database, or the lines of a CSV file added to a table. Each
//! refusal is a `{key, params}` the page translates.

pub mod csv;
pub mod file;
pub mod script;

use serde_json::{Value, json};

/// A message of opendb, as a `{key, params}` the page translates.
fn message(key: &str, params: Value) -> String {
    json!({ "key": key, "params": params }).to_string()
}
