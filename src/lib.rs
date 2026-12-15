pub mod accounts;
pub mod ai;
mod app;
pub mod cloning;
pub mod config;
mod console;
pub mod designer;
pub mod erd;
pub mod events;
pub mod exports;
pub mod http;
pub mod imports;
pub mod lang;
pub mod listeners;
pub mod mail;
pub mod mcp;
pub mod models;
pub mod privileges;
pub mod query_console;
pub mod query_plan;
pub mod routes;
#[path = "../database/seeders/mod.rs"]
pub mod seeders;
pub mod sql_editor;
pub mod ssh;
pub mod tables;
pub mod testing;

pub use app::{configure, create};
