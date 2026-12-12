//! The SQL console, where the user runs their own statements on the project's database: in a tab of the Tables page, and
//! in the tabs of the SQL editor, which adds parameters, transactions, the interruption of a run, the next pages of rows,
//! the editing of a result and its download.

pub mod admin;
pub mod export;
pub mod run;
pub mod running;
pub mod source;
pub mod splitter;
pub mod writer;
