//! The guards a query of the agent passes before it reaches the database. Whether a query only reads is decided on
//! the tree of the query, read as its engine reads it; whether it reaches a table the user hid from the agent is decided
//! on its words. When they cannot tell, they refuse, since refusing a query is better than letting it change the
//! database or reach a hidden table.

use std::ops::ControlFlow;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Value, json};
use sqlparser::ast::{
    Expr, ObjectName, ObjectType, OnConflict, OnConflictAction, OnInsert, Query, Select, Set, SetExpr,
    SqliteOnConflict, Statement, Visit, Visitor, visit_relations,
};
use sqlparser::dialect::{Dialect, MySqlDialect, PostgreSqlDialect, SQLiteDialect};
use sqlparser::parser::Parser;
use sqlparser::tokenizer::{Token, Tokenizer, Whitespace};

use crate::ai::tools::bindings::BoundQuery;
use crate::ai::tools::english::message;
use crate::models::Driver;

/// The pragmas of SQLite that only describe the database.
const ALLOWED_SQLITE_PRAGMAS: [&str; 14] = [
    "table_info",
    "table_xinfo",
    "foreign_key_list",
    "index_list",
    "index_info",
    "index_xinfo",
    "database_list",
    "collation_list",
    "pragma_list",
    "compile_options",
    "schema_version",
    "user_version",
    "application_id",
    "encoding",
];

/// The functions that change the database, the server or the session, though a SELECT may call them.
const WRITING_FUNCTIONS: &[&str] = &[
    "nextval",
    "setval",
    "set_config",
    "pg_notify",
    "pg_terminate_backend",
    "pg_cancel_backend",
    "pg_reload_conf",
    "pg_rotate_logfile",
    "pg_switch_wal",
    "pg_create_restore_point",
    "pg_promote",
    "pg_logical_emit_message",
    "pg_create_physical_replication_slot",
    "pg_create_logical_replication_slot",
    "pg_drop_replication_slot",
    "pg_file_write",
    "pg_file_rename",
    "pg_file_unlink",
    "lo_import",
    "lo_export",
    "lo_unlink",
    "lo_create",
    "lo_creat",
    "lo_put",
    "lo_truncate",
    "lo_from_bytea",
    "get_lock",
    "release_lock",
    "release_all_locks",
    "load_extension",
    "writefile",
];

/// The families of functions that change something, whatever their exact name.
const WRITING_FUNCTION_PREFIXES: &[&str] = &["pg_advisory_", "pg_try_advisory_", "dblink"];

static PRAGMA_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)PRAGMA\s+(\w+)").expect("the pattern is valid"));

/// What may stand around a name, an unquoted identifier going on otherwise.
const NOT_IDENTIFIER: &str = r"(?:^|[^\p{L}\p{N}_$])";
const NOT_IDENTIFIER_AFTER: &str = r"(?:$|[^\p{L}\p{N}_$])";

/// The catalogs describing every table, hidden ones included.
static SYSTEM_CATALOGS: LazyLock<Regex> = LazyLock::new(|| {
    let catalogs = concat!(
        r"information_schema|performance_schema|pg_catalog",
        r"|pg_(?:class|attribute|attrdef|constraint|index|indexes|tables|views|matviews|statistic|stats|stats_ext",
        r"|description|namespace|depend|rewrite|trigger|proc)",
        r"|pg_stat\w*|pg_statio\w*|sqlite_(?:master|schema|temp_master|temp_schema|stat\d)|pragma_\w+",
    );

    Regex::new(&format!(
        r"(?i){NOT_IDENTIFIER}(?:(?:{catalogs}){NOT_IDENTIFIER_AFTER}|(?:mysql|sys)\s*\.)"
    ))
    .expect("the pattern is valid")
});

/// The statements and functions running a query written as text, or naming a table without spelling it. EXECUTE
/// FUNCTION and EXECUTE PROCEDURE, which name a function, are told apart below.
static DYNAMIC_SQL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)^\s*DO\b|\b(?:PREPARE|(?:query|cursor|table|schema|database)_to_xml\w*|dblink\w*|(?:to_)?regclass|pg_read_file|pg_read_binary_file|load_file)\b|\bU&["']"#,
    )
    .expect("the pattern is valid")
});

/// The tag opening a dollar-quoted body of PostgreSQL, such as `$$` or `$body$`.
static DOLLAR_TAG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\$(?:[A-Za-z_][A-Za-z0-9_]*)?\$").expect("the pattern is valid"));

static EXECUTE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\bEXECUTE\b(\s+(?:FUNCTION|PROCEDURE)\b)?").expect("the pattern is valid"));

/// Refuse the SQL that could change the database: only a single query, EXPLAIN, SHOW, DESCRIBE or descriptive pragma
/// passes, and nothing in it may write, lock rows or call a function that changes something.
pub fn assert_read_only(query: &BoundQuery, driver: Driver) -> Result<(), String> {
    if query.text().to_uppercase().starts_with("PRAGMA") {
        return assert_safe_pragma(query.text());
    }

    assert_reads(query, driver, "database.guards.read_only_statements", reads)
}

/// A query, an EXPLAIN (whose statement is walked too), a DESCRIBE or a SHOW.
fn reads(statement: &Statement) -> bool {
    matches!(
        statement,
        Statement::Query(_) | Statement::Explain { .. } | Statement::ExplainTable { .. }
    ) || statement.to_string().starts_with("SHOW ")
}

/// Refuse anything but a single SELECT, or WITH … SELECT, that only reads: the query of an artifact is wrapped to be
/// counted, sorted and paginated, which only a SELECT allows.
pub fn assert_select(query: &BoundQuery, driver: Driver) -> Result<(), String> {
    assert_reads(query, driver, "database.guards.select_only", |statement| {
        matches!(
            statement,
            Statement::Query(query) if matches!(*query.body, SetExpr::Select(_) | SetExpr::Query(_) | SetExpr::SetOperation { .. })
        )
    })
}

/// The tree of the query as its engine reads it, when it is a single statement opendb can read.
pub fn statement(query: &BoundQuery, driver: Driver) -> Option<Statement> {
    readings(query, driver).ok()?.into_iter().next().flatten()
}

fn assert_reads(
    query: &BoundQuery,
    driver: Driver,
    refusal: &str,
    allowed: impl Fn(&Statement) -> bool,
) -> Result<(), String> {
    for reading in readings(query, driver)? {
        match reading {
            Some(statement) if allowed(&statement) => {
                if let ControlFlow::Break(reason) = statement.visit(&mut OnlyReads) {
                    return Err(reason);
                }
            }
            _ => return Err(message(refusal, &[])),
        }
    }

    Ok(())
}

/// The statement the engine runs, its placeholders written as it reads them. It is read twice when it holds a
/// backslash, as whether a backslash escapes a quote depends on the server: on the `sql_mode` of MySQL and MariaDB,
/// where doubling every backslash gives the reading where it does not, and on `standard_conforming_strings` for
/// PostgreSQL, where writing each text value as `E'…'` gives the reading where it does.
fn readings(query: &BoundQuery, driver: Driver) -> Result<Vec<Option<Statement>>, String> {
    match driver {
        Driver::Mysql | Driver::Mariadb => {
            let sql = query.sql_with(|_| "?".to_owned());

            assert_no_mariadb_code_comment(&sql)?;

            let mut readings = vec![single_statement(&MySqlDialect {}, &sql, driver)?];

            if sql.contains('\\') {
                readings.push(single_statement(&MySqlDialect {}, &sql.replace('\\', r"\\"), driver)?);
            }

            Ok(readings)
        }
        Driver::Pgsql => {
            let sql = query.sql_with(|position| format!("${position}"));
            let mut readings = vec![single_statement(&PostgreSqlDialect {}, &sql, driver)?];

            if sql.contains('\\') {
                readings.push(single_statement(
                    &PostgreSqlDialect {},
                    &with_escape_strings(&sql),
                    driver,
                )?);
            }

            Ok(readings)
        }
        Driver::Sqlite => Ok(vec![single_statement(
            &SQLiteDialect {},
            &query.sql_with(|_| "?".to_owned()),
            driver,
        )?]),
    }
}

/// The SQL of PostgreSQL as a server whose `standard_conforming_strings` is off reads it: a backslash escapes in
/// every text value. Each plain text value is written `E'…'`, whose backslashes escape for any server; comments,
/// quoted identifiers and dollar-quoted bodies are left as they are.
fn with_escape_strings(sql: &str) -> String {
    let bytes = sql.as_bytes();
    let is_word = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$' || byte >= 0x80;
    let mut read = String::with_capacity(sql.len() + 8);
    let mut copied = 0;
    let mut index = 0;

    while let Some(&byte) = bytes.get(index) {
        let next = bytes.get(index + 1).copied();

        index = match byte {
            b'-' if next == Some(b'-') => sql[index..].find('\n').map_or(bytes.len(), |end| index + end + 1),
            b'/' if next == Some(b'*') => end_of_block_comment(bytes, index),
            b'"' => end_of_quoted(bytes, index + 1, b'"', false),
            b'$' if index == 0 || !is_word(bytes[index - 1]) => match DOLLAR_TAG.find(&sql[index..]) {
                Some(tag) => sql[index + tag.end()..]
                    .find(tag.as_str())
                    .map_or(bytes.len(), |end| index + tag.end() + end + tag.len()),
                None => index + 1,
            },
            b'\'' => {
                let word_start = sql[..index]
                    .bytes()
                    .rposition(|byte| !is_word(byte))
                    .map_or(0, |position| position + 1);
                let word = &sql[word_start..index];
                let unicode = word.is_empty() && sql[..index].to_ascii_lowercase().ends_with("u&");
                let escapes = match word.to_ascii_lowercase().as_str() {
                    _ if unicode => false,
                    "b" | "x" => false,
                    "e" => true,
                    "n" => {
                        read.push_str(&sql[copied..word_start]);
                        read.push('E');
                        copied = index;
                        true
                    }
                    _ => {
                        read.push_str(&sql[copied..index]);
                        read.push_str(if word.is_empty() { "E" } else { " E" });
                        copied = index;
                        true
                    }
                };

                end_of_quoted(bytes, index + 1, b'\'', escapes)
            }
            _ => index + 1,
        };
    }

    read.push_str(&sql[copied..]);

    read
}

/// The index after the quote that ends a value or identifier begun before `start`, a doubled quote being part of it.
fn end_of_quoted(bytes: &[u8], start: usize, quote: u8, backslash_escapes: bool) -> usize {
    let mut index = start;

    while let Some(&byte) = bytes.get(index) {
        match byte {
            b'\\' if backslash_escapes => index += 2,
            _ if byte == quote && bytes.get(index + 1) == Some(&quote) => index += 2,
            _ if byte == quote => return index + 1,
            _ => index += 1,
        }
    }

    bytes.len()
}

/// The index after a `/* … */` comment of PostgreSQL, which may hold others.
fn end_of_block_comment(bytes: &[u8], start: usize) -> usize {
    let mut depth = 0;
    let mut index = start;

    while index < bytes.len() {
        match (bytes[index], bytes.get(index + 1)) {
            (b'/', Some(b'*')) => {
                depth += 1;
                index += 2;
            }
            (b'*', Some(b'/')) => {
                depth -= 1;
                index += 2;

                if depth == 0 {
                    return index;
                }
            }
            _ => index += 1,
        }
    }

    bytes.len()
}

fn single_statement(dialect: &dyn Dialect, sql: &str, driver: Driver) -> Result<Option<Statement>, String> {
    let mut statements = Parser::parse_sql(dialect, sql).map_err(|error| {
        message(
            "database.guards.unreadable",
            &[("engine", driver.name()), ("error", &error.to_string())],
        )
    })?;

    if statements.len() > 1 {
        return Err(message("database.guards.stacked", &[]));
    }

    Ok(statements.pop())
}

/// MariaDB runs the SQL of a `/*M! … */` comment, which every other reader takes for a comment. A server chosen as
/// MySQL may be a MariaDB one: such a comment is refused for both.
fn assert_no_mariadb_code_comment(sql: &str) -> Result<(), String> {
    let tokens = Tokenizer::new(&MySqlDialect {}, sql).tokenize().unwrap_or_default();

    let runs_code = tokens.iter().any(|token| {
        matches!(token, Token::Whitespace(Whitespace::MultiLineComment(comment)) if comment.to_uppercase().starts_with("M!"))
    });

    if runs_code {
        return Err(message("database.guards.mariadb_code_comment", &[]));
    }

    Ok(())
}

/// Walks the whole tree of a statement, subqueries and nested statements included, and stops at the first thing that
/// does not only read.
struct OnlyReads;

impl Visitor for OnlyReads {
    type Break = String;

    fn pre_visit_statement(&mut self, statement: &Statement) -> ControlFlow<String> {
        if reads(statement) {
            return ControlFlow::Continue(());
        }

        let text = statement.to_string();
        let keyword = text.split_whitespace().next().unwrap_or_default();

        ControlFlow::Break(message("database.guards.keyword", &[("keyword", keyword)]))
    }

    fn pre_visit_query(&mut self, query: &Query) -> ControlFlow<String> {
        if query.locks.is_empty() {
            return ControlFlow::Continue(());
        }

        ControlFlow::Break(message("database.guards.read_only_locking", &[]))
    }

    fn pre_visit_select(&mut self, select: &Select) -> ControlFlow<String> {
        if select.into.is_none() {
            return ControlFlow::Continue(());
        }

        ControlFlow::Break(message("database.guards.read_only_into", &[]))
    }

    fn pre_visit_expr(&mut self, expression: &Expr) -> ControlFlow<String> {
        match expression {
            Expr::Function(function) => assert_not_writing(&function.name),
            _ => ControlFlow::Continue(()),
        }
    }

    /// A function called in FROM is read as a table.
    fn pre_visit_relation(&mut self, relation: &ObjectName) -> ControlFlow<String> {
        assert_not_writing(relation)
    }
}

fn assert_not_writing(name: &ObjectName) -> ControlFlow<String> {
    let Some(function) = name.0.last().and_then(|part| part.as_ident()) else {
        return ControlFlow::Continue(());
    };
    let function = function.value.to_lowercase();

    let writes = WRITING_FUNCTIONS.contains(&function.as_str())
        || WRITING_FUNCTION_PREFIXES
            .iter()
            .any(|prefix| function.starts_with(prefix));

    if writes {
        return ControlFlow::Break(message("database.guards.writing_function", &[("function", &function)]));
    }

    ControlFlow::Continue(())
}

/// The pragmas are not read as a tree: SQLite takes `table_info(users)`, which the parser refuses.
fn assert_safe_pragma(sql: &str) -> Result<(), String> {
    if sql.trim_end_matches([';', ' ', '\t', '\r', '\n']).contains(';') {
        return Err(message("database.guards.stacked", &[]));
    }

    if sql.contains('=') {
        return Err(message("database.guards.pragma_assignment", &[]));
    }

    let name = PRAGMA_NAME
        .captures(sql)
        .and_then(|captures| captures.get(1))
        .map(|name| name.as_str().to_lowercase())
        .unwrap_or_default();

    if !ALLOWED_SQLITE_PRAGMAS.contains(&name.as_str()) {
        return Err(message("database.guards.pragma", &[("pragma", &name)]));
    }

    Ok(())
}

/// Refuse a table the user hid from the agent.
pub fn assert_table_allowed(table: &str, hidden_tables: &[String]) -> Result<(), String> {
    if hidden_tables.iter().any(|hidden| hidden == table) {
        return Err(format!(
            "{} {}",
            message("database.hidden.named", &[("table", table)]),
            message("database.hidden.ask_user", &[])
        ));
    }

    Ok(())
}

/// Refuse a query that could read or change a table the user hid from the agent: any word of the query spelling a
/// hidden table counts, whatever its case, even a column, an alias or a text value. While some tables are hidden, the
/// system catalogs and dynamic SQL, which reach them without naming them, are refused too. Nothing is refused while no
/// table is hidden.
pub fn assert_query_allowed(sql: &str, hidden_tables: &[String]) -> Result<(), String> {
    if hidden_tables.is_empty() {
        return Ok(());
    }

    if let Some(table) = hidden_tables.iter().find(|table| cites(sql, table)) {
        return Err(format!(
            "{} {}",
            message("database.hidden.cited", &[("table", table)]),
            message("database.hidden.ask_user", &[])
        ));
    }

    if reads_system_catalog(sql) {
        return Err(message("database.hidden.system_catalog", &[]));
    }

    if runs_dynamic_sql(sql) {
        return Err(message("database.hidden.dynamic_sql", &[]));
    }

    Ok(())
}

/// Whether the query reads a catalog describing every table, hidden ones included.
pub fn reads_system_catalog(sql: &str) -> bool {
    SYSTEM_CATALOGS.is_match(sql)
}

/// Whether the query runs a query written as text, or names a table without spelling it.
pub fn runs_dynamic_sql(sql: &str) -> bool {
    EXECUTE.captures_iter(sql).any(|captures| captures.get(1).is_none()) || DYNAMIC_SQL.is_match(sql)
}

/// Whether a word of the query spells the table, whatever its case.
pub fn cites(sql: &str, table: &str) -> bool {
    Regex::new(&format!(
        "(?i){NOT_IDENTIFIER}{}{NOT_IDENTIFIER_AFTER}",
        regex::escape(table)
    ))
    .is_ok_and(|pattern| pattern.is_match(sql))
}

/// The functions reserved to an administrator of the database, whatever the mode, with the operation they belong to.
const ADMIN_FUNCTIONS: &[(&str, &str)] = &[
    ("pg_terminate_backend", "server"),
    ("pg_cancel_backend", "server"),
    ("pg_reload_conf", "server"),
    ("pg_rotate_logfile", "server"),
    ("pg_switch_wal", "server"),
    ("pg_promote", "server"),
    ("pg_create_restore_point", "server"),
    ("pg_create_physical_replication_slot", "server"),
    ("pg_create_logical_replication_slot", "server"),
    ("pg_drop_replication_slot", "server"),
    ("load_extension", "server"),
    ("pg_read_file", "files"),
    ("pg_read_binary_file", "files"),
    ("pg_ls_dir", "files"),
    ("pg_stat_file", "files"),
    ("pg_file_write", "files"),
    ("pg_file_rename", "files"),
    ("pg_file_unlink", "files"),
    ("lo_import", "files"),
    ("lo_export", "files"),
    ("load_file", "files"),
    ("readfile", "files"),
    ("writefile", "files"),
];

/// The families of functions running a query given as text, which would run it without the guards seeing it.
const DYNAMIC_SQL_FUNCTION_PREFIXES: &[&str] = &["dblink", "query_to_xml", "cursor_to_xml"];

/// Refuse a query the agent may not run to change the database: anything but a single statement, the administration
/// of the database (accounts and privileges, databases and the server, the files of the server, dynamic SQL), and the
/// transactions, since each query is committed on its own. The SQL of a `/*! … */` comment, which MySQL runs, is read
/// by the parser too. The privileges of the account remain the real barrier.
pub fn assert_writable(query: &BoundQuery, driver: Driver) -> Result<(), String> {
    if query.text().to_uppercase().starts_with("PRAGMA") {
        return assert_writable_pragma(query.text());
    }

    for reading in readings(query, driver)? {
        let Some(statement) = reading else {
            return Err(message("database.guards.write_statement", &[("keyword", "")]));
        };

        if let ControlFlow::Break(reason) = statement.visit(&mut Writable) {
            return Err(reason);
        }
    }

    Ok(())
}

/// A pragma of SQLite changes the connection, or the database for `writable_schema`, which lets the schema itself be
/// written.
fn assert_writable_pragma(sql: &str) -> Result<(), String> {
    if sql.trim_end_matches([';', ' ', '\t', '\r', '\n']).contains(';') {
        return Err(message("database.guards.stacked", &[]));
    }

    if sql.to_lowercase().contains("writable_schema") {
        return Err(administrative("server"));
    }

    Ok(())
}

fn administrative(operation: &str) -> String {
    message(
        "database.guards.administrative",
        &[("operation", &message(&format!("database.operations.{operation}"), &[]))],
    )
}

/// Walks the whole tree of a statement, nested statements included, and stops at the first thing the agent may not run.
struct Writable;

impl Visitor for Writable {
    type Break = String;

    fn pre_visit_statement(&mut self, statement: &Statement) -> ControlFlow<String> {
        match write_refusal(statement) {
            Some(reason) => ControlFlow::Break(reason),
            None => ControlFlow::Continue(()),
        }
    }

    fn pre_visit_expr(&mut self, expression: &Expr) -> ControlFlow<String> {
        match expression {
            Expr::Function(function) => assert_not_administrative(&function.name),
            _ => ControlFlow::Continue(()),
        }
    }

    /// A function called in FROM is read as a table.
    fn pre_visit_relation(&mut self, relation: &ObjectName) -> ControlFlow<String> {
        assert_not_administrative(relation)
    }
}

fn assert_not_administrative(name: &ObjectName) -> ControlFlow<String> {
    let Some(function) = name.0.last().and_then(|part| part.as_ident()) else {
        return ControlFlow::Continue(());
    };
    let function = function.value.to_lowercase();

    if let Some((_, operation)) = ADMIN_FUNCTIONS.iter().find(|(name, _)| *name == function) {
        return ControlFlow::Break(administrative(operation));
    }

    if DYNAMIC_SQL_FUNCTION_PREFIXES
        .iter()
        .any(|prefix| function.starts_with(prefix))
    {
        return ControlFlow::Break(administrative("dynamic_sql"));
    }

    ControlFlow::Continue(())
}

/// Why the agent may not run the statement, if it may not: only the statements that read, change the data or the
/// structure of the tables, or the session, pass.
fn write_refusal(statement: &Statement) -> Option<String> {
    let operation = match statement {
        Statement::CreateRole { .. }
        | Statement::AlterRole { .. }
        | Statement::CreateUser { .. }
        | Statement::AlterUser { .. }
        | Statement::Grant { .. }
        | Statement::GrantRole { .. }
        | Statement::Deny { .. }
        | Statement::Revoke { .. }
        | Statement::RevokeRole { .. }
        | Statement::AlterDefaultPrivileges { .. }
        | Statement::CreateUserMapping { .. }
        | Statement::Set(Set::SetRole { .. } | Set::SetSessionAuthorization(_))
        | Statement::Drop {
            object_type: ObjectType::Role | ObjectType::User | ObjectType::Group,
            ..
        } => "accounts",
        Statement::CreateDatabase { .. }
        | Statement::CreateSchema { .. }
        | Statement::AlterSchema { .. }
        | Statement::CreateExtension { .. }
        | Statement::DropExtension { .. }
        | Statement::CreateServer { .. }
        | Statement::CreateForeignDataWrapper { .. }
        | Statement::AttachDatabase { .. }
        | Statement::AttachDuckDBDatabase { .. }
        | Statement::DetachDuckDBDatabase { .. }
        | Statement::Kill { .. }
        | Statement::Flush { .. }
        | Statement::Install { .. }
        | Statement::Load { .. }
        | Statement::Use(_)
        | Statement::AlterSession { .. }
        | Statement::Drop {
            object_type: ObjectType::Schema | ObjectType::Database,
            ..
        } => "server",
        Statement::Set(set) if sets_globally(set) => "server",
        Statement::Copy { .. }
        | Statement::CopyIntoSnowflake { .. }
        | Statement::LoadData { .. }
        | Statement::Unload { .. }
        | Statement::Directory { .. }
        | Statement::ExportData { .. } => "files",
        Statement::Prepare { .. } | Statement::Execute { .. } | Statement::Deallocate { .. } => "dynamic_sql",
        Statement::StartTransaction { .. }
        | Statement::Commit { .. }
        | Statement::Rollback { .. }
        | Statement::Savepoint { .. }
        | Statement::ReleaseSavepoint { .. }
        | Statement::Set(Set::SetTransaction { .. }) => return Some(message("database.guards.transaction", &[])),
        Statement::Query(_)
        | Statement::Insert(_)
        | Statement::Update(_)
        | Statement::Delete(_)
        | Statement::Merge(_)
        | Statement::Truncate(_)
        | Statement::CreateTable(_)
        | Statement::CreateView(_)
        | Statement::CreateVirtualTable { .. }
        | Statement::CreateIndex(_)
        | Statement::CreateSequence { .. }
        | Statement::CreateType { .. }
        | Statement::CreateDomain(_)
        | Statement::CreateTrigger(_)
        | Statement::CreateFunction(_)
        | Statement::CreateProcedure { .. }
        | Statement::CreatePolicy { .. }
        | Statement::AlterTable(_)
        | Statement::AlterIndex { .. }
        | Statement::AlterView { .. }
        | Statement::AlterType(_)
        | Statement::AlterFunction(_)
        | Statement::AlterTrigger(_)
        | Statement::AlterPolicy { .. }
        | Statement::Drop { .. }
        | Statement::DropFunction(_)
        | Statement::DropDomain(_)
        | Statement::DropProcedure { .. }
        | Statement::DropTrigger(_)
        | Statement::DropPolicy(_)
        | Statement::Comment { .. }
        | Statement::RenameTable(_)
        | Statement::RefreshMaterializedView { .. }
        | Statement::Analyze(_)
        | Statement::Call(_)
        | Statement::Explain { .. }
        | Statement::ExplainTable { .. }
        | Statement::Set(_)
        | Statement::Pragma { .. } => return None,
        _ if reads(statement) => return None,
        _ => {
            let text = statement.to_string();
            let keyword = text.split_whitespace().next().unwrap_or_default().to_owned();

            return Some(message("database.guards.write_statement", &[("keyword", &keyword)]));
        }
    };

    Some(administrative(operation))
}

/// Whether a SET changes the server for every session, rather than the session of the agent.
fn sets_globally(set: &Set) -> bool {
    let text = set.to_string().to_uppercase();

    ["SET GLOBAL", "SET PERSIST", "SET @@GLOBAL", "SET @@PERSIST"]
        .iter()
        .any(|start| text.starts_with(start))
        || text.contains(" @@GLOBAL.")
        || text.contains(" @@PERSIST")
}

/// The tables, views and functions the statement names in its FROM clauses and as its target, as it names them.
pub fn relations(statement: &Statement) -> Vec<ObjectName> {
    let mut names = Vec::new();

    let _ = visit_relations(statement, |name| {
        names.push(name.clone());

        ControlFlow::<()>::Continue(())
    });

    names
}

/// Why the user must approve a query before it runs: it writes rows, deletes rows or objects, changes the structure of a
/// table, or leaves code that runs later. A `{key, params}` the page translates; none for a query that only reads, or
/// creates an object beside the others. The query is one [`assert_writable`] lets through.
pub fn approval_reason(query: &BoundQuery, driver: Driver) -> Option<Value> {
    let statements: Vec<Statement> = readings(query, driver).ok()?.into_iter().flatten().collect();

    for statement in &statements {
        if let Some(keyword) = destructive_keyword(statement) {
            return Some(match keyword {
                "DELETE" | "UPDATE" | "DROP" | "TRUNCATE" | "ALTER" => json!({
                    "key": format!("ai.approvals.write_query.{}", keyword.to_lowercase()),
                    "params": {},
                }),
                keyword => other_reason(keyword),
            });
        }

        let mut nested = Destructive;

        if let ControlFlow::Break(keyword) = statement.visit(&mut nested) {
            return Some(other_reason(keyword));
        }
    }

    // Last: a query that adds rows may also delete some, which is what the user must read first.
    statements
        .iter()
        .any(|statement| statement.visit(&mut Insertion).is_break())
        .then(|| json!({ "key": "ai.approvals.write_query.insert", "params": {} }))
}

fn other_reason(keyword: &str) -> Value {
    json!({ "key": "ai.approvals.write_query.other", "params": { "keyword": keyword } })
}

/// Finds a statement that destroys or overwrites something nested in another one, such as `WITH … DELETE` or
/// `EXPLAIN ANALYZE UPDATE`.
struct Destructive;

impl Visitor for Destructive {
    type Break = &'static str;

    fn pre_visit_statement(&mut self, statement: &Statement) -> ControlFlow<&'static str> {
        match destructive_keyword(statement) {
            Some(keyword) => ControlFlow::Break(keyword),
            None => ControlFlow::Continue(()),
        }
    }
}

/// Finds an INSERT, alone or nested in another statement, such as `WITH … INSERT`.
struct Insertion;

impl Visitor for Insertion {
    type Break = ();

    fn pre_visit_statement(&mut self, statement: &Statement) -> ControlFlow<()> {
        match statement {
            Statement::Insert(_) => ControlFlow::Break(()),
            _ => ControlFlow::Continue(()),
        }
    }
}

/// The keyword naming what the statement destroys or overwrites, if it does.
fn destructive_keyword(statement: &Statement) -> Option<&'static str> {
    match statement {
        Statement::Delete(_) => Some("DELETE"),
        Statement::Update(_) => Some("UPDATE"),
        Statement::Truncate(_) => Some("TRUNCATE"),
        Statement::Drop { .. }
        | Statement::DropFunction(_)
        | Statement::DropDomain(_)
        | Statement::DropProcedure { .. }
        | Statement::DropTrigger(_)
        | Statement::DropPolicy(_) => Some("DROP"),
        Statement::AlterTable(_)
        | Statement::AlterIndex { .. }
        | Statement::AlterView { .. }
        | Statement::AlterType(_)
        | Statement::AlterFunction(_)
        | Statement::AlterTrigger(_)
        | Statement::AlterPolicy { .. } => Some("ALTER"),
        Statement::RenameTable(_) => Some("RENAME"),
        Statement::Merge(_) => Some("MERGE"),
        Statement::Call(_) => Some("CALL"),
        Statement::Insert(insert) if insert.replace_into || insert.or == Some(SqliteOnConflict::Replace) => {
            Some("REPLACE")
        }
        Statement::Insert(insert)
            if matches!(
                &insert.on,
                Some(OnInsert::DuplicateKeyUpdate(_))
                    | Some(OnInsert::OnConflict(OnConflict {
                        action: OnConflictAction::DoUpdate(_),
                        ..
                    }))
            ) =>
        {
            Some("UPDATE")
        }
        _ if statement.to_string().to_uppercase().starts_with("CREATE OR REPLACE") => Some("REPLACE"),
        // A function, a procedure or a trigger runs later what it holds, which the guards cannot read.
        Statement::CreateFunction(_) => Some("FUNCTION"),
        Statement::CreateProcedure { .. } => Some("PROCEDURE"),
        Statement::CreateTrigger(_) => Some("TRIGGER"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const DRIVERS: [Driver; 4] = [Driver::Mysql, Driver::Mariadb, Driver::Pgsql, Driver::Sqlite];

    fn read_only(sql: &str, driver: Driver) -> Result<(), String> {
        assert_read_only(
            &BoundQuery::new(sql, None).expect("the query has no placeholder"),
            driver,
        )
    }

    fn select(sql: &str, driver: Driver) -> Result<(), String> {
        assert_select(
            &BoundQuery::new(sql, None).expect("the query has no placeholder"),
            driver,
        )
    }

    #[test]
    fn only_a_single_reading_statement_passes() {
        for driver in DRIVERS {
            assert!(read_only("select * from users where name = 'a;b'", driver).is_ok());
            assert!(read_only("  WITH t AS (SELECT 1) SELECT * FROM t;", driver).is_ok());
            assert!(read_only("SELECT updated_at FROM users", driver).is_ok());
            assert!(read_only("EXPLAIN SELECT * FROM users", driver).is_ok());
            assert!(read_only("PRAGMA table_info(users)", driver).is_ok());

            assert!(
                read_only("delete from users", driver)
                    .is_err_and(|error| error.contains("only SELECT, WITH, EXPLAIN, SHOW and DESCRIBE"))
            );
            assert!(read_only("SELECT 1; SELECT 2", driver).is_err_and(|error| error.contains("stacked")));
            assert!(read_only("PRAGMA journal_mode = WAL", driver).is_err());
            assert!(
                read_only("PRAGMA writable_schema", driver).is_err_and(|error| error.contains("'writable_schema'"))
            );
        }

        assert!(read_only("SHOW TABLES", Driver::Mysql).is_ok());
        assert!(read_only("DESCRIBE users", Driver::Mariadb).is_ok());
    }

    #[test]
    fn a_word_of_a_value_or_a_function_is_not_taken_for_a_statement() {
        for driver in DRIVERS {
            assert!(read_only("SELECT REPLACE(name, 'a', 'b') FROM users", driver).is_ok());
            assert!(read_only("SELECT * FROM logs WHERE action = 'DELETE'", driver).is_ok());
            assert!(read_only("-- the last orders\nSELECT * FROM orders", driver).is_ok());
        }
    }

    #[test]
    fn a_write_nested_in_a_reading_statement_is_refused() {
        for driver in [Driver::Mysql, Driver::Pgsql, Driver::Sqlite] {
            assert!(
                read_only("WITH d AS (DELETE FROM users RETURNING *) SELECT * FROM d", driver)
                    .is_err_and(|error| error.contains("DELETE"))
            );
            assert!(
                read_only("EXPLAIN ANALYZE DELETE FROM users", driver).is_err_and(|error| error.contains("DELETE"))
            );
            assert!(read_only("SELECT * INTO copy FROM users", driver).is_err_and(|error| error.contains("INTO")));
            assert!(
                read_only(
                    "SELECT * FROM users WHERE id IN (SELECT user_id FROM orders FOR UPDATE)",
                    driver
                )
                .is_err_and(|error| error.contains("locking"))
            );
        }

        assert!(read_only("EXPLAIN ANALYZE SELECT * FROM users", Driver::Pgsql).is_ok());
    }

    #[test]
    fn a_function_that_changes_something_is_refused_wherever_it_is_called() {
        assert!(
            read_only("SELECT nextval('orders_id_seq')", Driver::Pgsql).is_err_and(|error| error.contains("nextval"))
        );
        assert!(read_only("SELECT pg_catalog.NEXTVAL('orders_id_seq')", Driver::Pgsql).is_err());
        assert!(read_only("SELECT * FROM set_config('role', 'admin', false)", Driver::Pgsql).is_err());
        assert!(read_only("SELECT pg_advisory_lock(1)", Driver::Pgsql).is_err());
        assert!(read_only("SELECT GET_LOCK('import', 10)", Driver::Mysql).is_err());
        assert!(read_only("SELECT load_extension('evil')", Driver::Sqlite).is_err());

        assert!(read_only("SELECT currval('orders_id_seq')", Driver::Pgsql).is_ok());
    }

    #[test]
    fn the_query_is_read_as_its_engine_reads_it() {
        assert!(
            read_only("SELECT 1 /*! ; DROP TABLE users */", Driver::Mysql)
                .is_err_and(|error| error.contains("stacked"))
        );
        assert!(read_only("SELECT 1 /*! ; DROP TABLE users */", Driver::Pgsql).is_ok());
        assert!(
            read_only("SELECT 1 --1; DROP TABLE users", Driver::Mysql).is_err_and(|error| error.contains("stacked"))
        );
        assert!(read_only("SELECT 1 /*M! , nextval(s) */", Driver::Mariadb).is_err_and(|error| error.contains("/*M!")));
        assert!(read_only("SELECT 1 /*M! , nextval(s) */", Driver::Mysql).is_err());

        let backslash = r"SELECT 'a\'; DROP TABLE users; -- '";

        assert!(read_only(backslash, Driver::Pgsql).is_err_and(|error| error.contains("stacked")));
        assert!(read_only(backslash, Driver::Mysql).is_err_and(|error| error.contains("stacked")));
        assert!(read_only(r"SELECT * FROM users WHERE name LIKE 'a\_%'", Driver::Mysql).is_ok());
    }

    #[test]
    fn a_backslash_of_postgresql_is_read_with_and_without_standard_conforming_strings() {
        // Harmless when backslashes do not escape; with them, the comment becomes a call that writes.
        let hidden_call = r"SELECT '\' --', nextval('s')";

        assert!(read_only(hidden_call, Driver::Pgsql).is_err_and(|error| error.contains("nextval")));
        assert!(read_only(r"SELECT * FROM users WHERE name ~ '^\d+$'", Driver::Pgsql).is_ok());
        assert!(read_only(r"SELECT E'a\'b', 'c\\', $$d\'$$, U&'\0041'", Driver::Pgsql).is_ok());
        assert_eq!(
            with_escape_strings(r#"SELECT 'a\'', n'b', x'1F', "c\" /* 'd' /* 'e' */ */ $t$'f\$t$ -- 'g'"#),
            r#"SELECT E'a\'', E'b', x'1F', "c\" /* 'd' /* 'e' */ */ $t$'f\$t$ -- 'g'"#
        );
        assert_eq!(with_escape_strings("SELECT'a\\'"), "SELECT E'a\\'");
    }

    #[test]
    fn the_placeholders_are_read_as_the_engine_receives_them() {
        let bindings = json!({"id": 1});
        let query =
            BoundQuery::new("SELECT * FROM users WHERE id = :id", Some(&bindings)).expect("the binding is given");

        for driver in DRIVERS {
            assert!(assert_read_only(&query, driver).is_ok());
        }
    }

    #[test]
    fn a_query_the_engine_cannot_read_is_refused_with_the_reason() {
        assert!(
            read_only("SELECT * FROM users LOCK IN SHARE MODE", Driver::Mysql)
                .is_err_and(|error| error.contains("MySQL") && error.contains("IN"))
        );
        assert!(read_only("SELECT * FROM `users`", Driver::Pgsql).is_err_and(|error| error.contains("PostgreSQL")));
    }

    #[test]
    fn only_a_select_passes_for_an_artifact() {
        for driver in DRIVERS {
            assert!(select("SELECT * FROM users", driver).is_ok());
            assert!(select("WITH t AS (SELECT 1 AS n) SELECT n FROM t", driver).is_ok());
            assert!(select("(SELECT 1) UNION (SELECT 2)", driver).is_ok());

            assert!(
                select("EXPLAIN SELECT * FROM users", driver)
                    .is_err_and(|error| error.contains("only SELECT and WITH"))
            );
            assert!(select("SELECT 1; SELECT 2", driver).is_err_and(|error| error.contains("stacked")));
        }

        assert!(select("WITH t AS (SELECT 1) INSERT INTO users SELECT * FROM t", Driver::Pgsql).is_err());
        assert!(select("SELECT nextval('orders_id_seq')", Driver::Pgsql).is_err());
    }

    #[test]
    fn a_hidden_table_is_out_of_reach_whatever_the_way_the_query_names_it() {
        let hidden = vec!["secrets".to_owned()];

        assert!(assert_query_allowed("SELECT * FROM users", &hidden).is_ok());
        assert!(assert_query_allowed("SELECT * FROM my_secrets", &hidden).is_ok());
        assert!(assert_query_allowed("SELECT * FROM users", &[]).is_ok());
        assert!(assert_query_allowed("SELECT * FROM information_schema.tables", &[]).is_ok());

        assert!(assert_query_allowed("select * from SECRETS", &hidden).is_err_and(|error| error.contains("[secrets]")));
        assert!(assert_query_allowed("SELECT * FROM \"secrets\"", &hidden).is_err());
        assert!(
            assert_query_allowed("SELECT * FROM information_schema.columns", &hidden)
                .is_err_and(|error| error.contains("system catalogs"))
        );
        assert!(assert_query_allowed("SELECT * FROM mysql . user", &hidden).is_err());
        assert!(assert_query_allowed("EXECUTE stmt", &hidden).is_err_and(|error| error.contains("dynamic SQL")));
        assert!(assert_query_allowed("SELECT query_to_xml('select 1', true, true, '')", &hidden).is_err());
        assert!(assert_query_allowed("CREATE TRIGGER t AFTER INSERT ON users EXECUTE FUNCTION f()", &hidden).is_ok());
    }

    #[test]
    fn a_table_disabled_for_the_agent_is_named_as_such() {
        let hidden = vec!["secrets".to_owned()];

        assert!(assert_table_allowed("users", &hidden).is_ok());
        assert!(assert_table_allowed("secrets", &hidden).is_err_and(|error| error.contains("disabled for the agent")));
    }

    fn writable(sql: &str, driver: Driver) -> Result<(), String> {
        assert_writable(
            &BoundQuery::new(sql, None).expect("the query has no placeholder"),
            driver,
        )
    }

    fn reason(sql: &str, driver: Driver) -> Option<Value> {
        approval_reason(
            &BoundQuery::new(sql, None).expect("the query has no placeholder"),
            driver,
        )
    }

    #[test]
    fn the_agent_changes_the_data_and_the_tables_but_never_administers_the_server() {
        for driver in DRIVERS {
            assert!(writable("INSERT INTO users (name) VALUES ('grant')", driver).is_ok());
            assert!(writable("UPDATE notes SET body = 'drop database x' WHERE id = 1", driver).is_ok());
            assert!(writable("CREATE TABLE tags (id integer primary key, name text)", driver).is_ok());
            assert!(writable("DROP TABLE tags", driver).is_ok());

            assert!(writable("CREATE USER bob", driver).is_err_and(|error| error.contains("accounts")));
            assert!(writable("GRANT ALL ON users TO bob", driver).is_err_and(|error| error.contains("accounts")));
            assert!(writable("DROP DATABASE shop", driver).is_err_and(|error| error.contains("server")));
            assert!(writable("BEGIN", driver).is_err_and(|error| error.contains("transactions")));
            assert!(writable("COMMIT", driver).is_err_and(|error| error.contains("transactions")));
            assert!(writable("DELETE FROM a; DELETE FROM b", driver).is_err_and(|error| error.contains("stacked")));
        }

        assert!(
            writable("SELECT pg_terminate_backend(42)", Driver::Pgsql).is_err_and(|error| error.contains("server"))
        );
        assert!(
            writable(
                "SELECT query_to_xml('DELETE FROM users RETURNING *', true, true, '')",
                Driver::Pgsql
            )
            .is_err_and(|error| error.contains("dynamic SQL"))
        );
        assert!(
            writable("SET GLOBAL max_connections = 10", Driver::Mysql).is_err_and(|error| error.contains("server"))
        );
        assert!(writable("SET foreign_key_checks = 0", Driver::Mysql).is_ok());
        assert!(
            writable(
                "INSERT INTO users (name) VALUES ('a') /*! ; DROP TABLE users */",
                Driver::Mariadb
            )
            .is_err_and(|error| error.contains("stacked"))
        );
        assert!(writable("PRAGMA foreign_keys = ON", Driver::Sqlite).is_ok());
        assert!(writable("PRAGMA writable_schema = ON", Driver::Sqlite).is_err());
    }

    #[test]
    fn a_query_that_writes_waits_for_the_user() {
        let key = |sql: &str, driver: Driver| reason(sql, driver).map(|reason| reason["key"].clone());
        let keyword = |sql: &str, driver: Driver| reason(sql, driver).map(|reason| reason["params"]["keyword"].clone());

        for driver in DRIVERS {
            assert_eq!(
                key("INSERT INTO users (name) VALUES ('a')", driver),
                Some(json!("ai.approvals.write_query.insert"))
            );
            assert_eq!(reason("CREATE TABLE tags (id integer primary key)", driver), None);
            assert_eq!(
                reason("UPDATE notes SET body = 'DELETE' WHERE id = 1", driver).map(|reason| reason["key"].clone()),
                Some(json!("ai.approvals.write_query.update"))
            );
            assert_eq!(
                key("DELETE FROM users WHERE id = 1", driver),
                Some(json!("ai.approvals.write_query.delete"))
            );
            assert_eq!(
                key("DROP TABLE users", driver),
                Some(json!("ai.approvals.write_query.drop"))
            );
            assert_eq!(
                key("ALTER TABLE users ADD COLUMN age integer", driver),
                Some(json!("ai.approvals.write_query.alter"))
            );
        }

        assert_eq!(
            key("TRUNCATE users", Driver::Pgsql),
            Some(json!("ai.approvals.write_query.truncate"))
        );
        assert_eq!(
            reason(
                "CREATE TABLE orders (id integer primary key, user_id integer references users (id) on delete cascade)",
                Driver::Sqlite,
            ),
            None
        );
        assert_eq!(
            key(
                "INSERT INTO users (id, name) VALUES (1, 'a') ON CONFLICT (id) DO UPDATE SET name = 'a'",
                Driver::Pgsql
            ),
            Some(json!("ai.approvals.write_query.update"))
        );
        assert_eq!(
            key("UPDATE users SET name = 'a' /*!, is_admin = 1 */", Driver::Mysql),
            Some(json!("ai.approvals.write_query.update"))
        );
        assert_eq!(
            keyword("REPLACE INTO users (id, name) VALUES (1, 'a')", Driver::Mysql),
            Some(json!("REPLACE"))
        );
        assert_eq!(
            keyword(
                "WITH gone AS (DELETE FROM users RETURNING id) SELECT count(*) FROM gone",
                Driver::Pgsql
            ),
            Some(json!("DELETE"))
        );
        assert_eq!(
            key(
                "WITH adults AS (SELECT * FROM users) INSERT INTO people SELECT * FROM adults",
                Driver::Pgsql
            ),
            Some(json!("ai.approvals.write_query.insert"))
        );
        // The rows it deletes come before those it adds.
        for sql in [
            "INSERT INTO archive WITH gone AS (DELETE FROM users RETURNING *) SELECT * FROM gone",
            "WITH gone AS (DELETE FROM users RETURNING *) INSERT INTO archive SELECT * FROM gone",
        ] {
            assert_eq!(keyword(sql, Driver::Pgsql), Some(json!("DELETE")), "{sql}");
        }
        assert_eq!(
            keyword("CREATE OR REPLACE VIEW adults AS SELECT * FROM users", Driver::Pgsql),
            Some(json!("REPLACE"))
        );
    }
}
