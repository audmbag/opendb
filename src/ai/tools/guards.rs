//! The guards a query of the agent passes before it reaches the database. Whether a query only reads is decided on
//! the tree of the query, read as its engine reads it; whether it reaches a table the user hid from the agent is decided
//! on its words. When they cannot tell, they refuse, since refusing a query is better than letting it change the
//! database or reach a hidden table.

use std::ops::ControlFlow;
use std::sync::LazyLock;

use regex::Regex;
use sqlparser::ast::{Expr, ObjectName, Query, Select, SetExpr, Statement, Visit, Visitor};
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

/// The statement the engine runs, its placeholders written as it reads them. MySQL and MariaDB read it twice when it
/// holds a backslash: whether a backslash escapes a quote depends on the `sql_mode` of the server, and doubling every
/// backslash gives the reading where it does not.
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

            Ok(vec![single_statement(&PostgreSqlDialect {}, &sql, driver)?])
        }
        Driver::Sqlite => Ok(vec![single_statement(
            &SQLiteDialect {},
            &query.sql_with(|_| "?".to_owned()),
            driver,
        )?]),
    }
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

    if SYSTEM_CATALOGS.is_match(sql) {
        return Err(message("database.hidden.system_catalog", &[]));
    }

    let executes_text = EXECUTE.captures_iter(sql).any(|captures| captures.get(1).is_none());

    if executes_text || DYNAMIC_SQL.is_match(sql) {
        return Err(message("database.hidden.dynamic_sql", &[]));
    }

    Ok(())
}

/// Whether a word of the query spells the table, whatever its case.
fn cites(sql: &str, table: &str) -> bool {
    Regex::new(&format!(
        "(?i){NOT_IDENTIFIER}{}{NOT_IDENTIFIER_AFTER}",
        regex::escape(table)
    ))
    .is_ok_and(|pattern| pattern.is_match(sql))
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
}
