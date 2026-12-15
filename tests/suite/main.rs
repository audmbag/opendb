//! The integration tests, gathered in one binary: each file of `tests/` was its own program, linked again on every
//! change of the crate, which wrote gigabytes to the disk on each run. Filter by module: `cargo test --test suite
//! conversations::`.

mod support;

mod agent_tables;
mod agent_tools;
mod anonymisation;
mod api;
mod archived_conversations;
mod artifacts;
mod cloning;
mod conversations;
mod erd;
mod erd_assistant;
mod exports;
mod file_tools;
mod file_tree;
mod home;
mod imports;
mod mail;
mod mcp;
mod privileges;
mod project_creation;
mod project_deletion;
mod project_files;
mod project_list;
mod project_memory;
mod project_page;
mod project_settings;
mod providers;
mod query_plans;
mod session;
mod settings;
mod sql_editor;
mod ssh_tunnel;
mod table_assistant;
mod table_design;
mod table_exports;
mod tables;
mod usage;
