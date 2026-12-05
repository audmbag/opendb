//! The guards a query of the agent passes before it reaches the database. They are syntax guards, not SQL parsers: when
//! they cannot tell, they refuse, since refusing a query is better than letting it change the database or reach a table
//! the user hid from the agent.

use std::sync::LazyLock;

use regex::Regex;

use crate::ai::tools::english::message;

/// The statements a read-only tool runs.
const ALLOWED_PREFIXES: [&str; 5] = ["SELECT", "WITH", "EXPLAIN", "SHOW", "DESCRIBE"];

const FORBIDDEN_KEYWORDS: [&str; 12] = [
    "INSERT", "UPDATE", "DELETE", "DROP", "ALTER", "TRUNCATE", "CREATE", "GRANT", "REVOKE", "REPLACE", "MERGE", "CALL",
];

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

static FORBIDDEN_KEYWORD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"(?i-u)\b(?:{})\b", FORBIDDEN_KEYWORDS.join("|"))).expect("the keywords make a valid pattern")
});

static PRAGMA_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)PRAGMA\s+(\w+)").expect("the pattern is valid"));

/// The syntax engines do not read alike (backslashes, comments, dollar quoting, brackets), where a quote may not open
/// a text value.
static AMBIGUOUS_SYNTAX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\\|/\*|--|#|`|\[|\$\w*\$").expect("the pattern is valid"));

static TEXT_VALUE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"'[^']*'|"[^"]*""#).expect("the pattern is valid"));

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

/// Refuse the SQL that could change the database: only a single SELECT, WITH, EXPLAIN, SHOW, DESCRIBE or descriptive
/// pragma passes.
pub fn assert_read_only(sql: &str) -> Result<(), String> {
    let normalized = sql.trim().to_uppercase();

    if normalized.starts_with("PRAGMA") {
        return assert_safe_pragma(sql);
    }

    if !ALLOWED_PREFIXES.iter().any(|prefix| normalized.starts_with(prefix)) {
        return Err(message("database.guards.read_only_statements", &[]));
    }

    assert_single_safe_statement(sql)
}

/// Refuse anything but a single SELECT, or WITH … SELECT: the query of an artifact is wrapped to be counted, sorted and
/// paginated, which only a SELECT allows.
pub fn assert_select(sql: &str) -> Result<(), String> {
    let normalized = sql.trim().to_uppercase();

    if !normalized.starts_with("SELECT") && !normalized.starts_with("WITH") {
        return Err(message("database.guards.select_only", &[]));
    }

    assert_single_safe_statement(sql)
}

fn assert_single_safe_statement(sql: &str) -> Result<(), String> {
    let found: Vec<String> = FORBIDDEN_KEYWORD
        .find_iter(sql)
        .map(|keyword| keyword.as_str().to_uppercase())
        .collect();

    if let Some(keyword) = FORBIDDEN_KEYWORDS
        .iter()
        .find(|keyword| found.iter().any(|found| found == *keyword))
    {
        return Err(message("database.guards.keyword", &[("keyword", keyword)]));
    }

    assert_single_statement(sql)
}

fn assert_safe_pragma(sql: &str) -> Result<(), String> {
    assert_single_statement(sql)?;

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

/// Refuse a query made of several statements, whatever the engine that reads it.
pub fn assert_single_statement(sql: &str) -> Result<(), String> {
    let code = without_text_values(sql);

    if code.trim_end_matches([';', ' ', '\t', '\r', '\n']).contains(';') {
        return Err(message("database.guards.stacked", &[]));
    }

    Ok(())
}

/// The query with its text values emptied, only when every engine agrees on where they start and end: otherwise it is
/// kept whole, so that real SQL is never hidden.
fn without_text_values(sql: &str) -> String {
    if AMBIGUOUS_SYNTAX.is_match(sql) {
        return sql.to_owned();
    }

    TEXT_VALUE.replace_all(sql, "''").into_owned()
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
    use super::*;

    #[test]
    fn only_a_single_reading_statement_passes() {
        assert!(assert_read_only("select * from users where name = 'a;b'").is_ok());
        assert!(assert_read_only("  WITH t AS (SELECT 1) SELECT * FROM t;").is_ok());
        assert!(assert_read_only("SELECT updated_at FROM users").is_ok());
        assert!(assert_read_only("PRAGMA table_info(users)").is_ok());

        assert!(
            assert_read_only("delete from users")
                .is_err_and(|error| error.contains("only SELECT, WITH, EXPLAIN, SHOW and DESCRIBE"))
        );
        assert!(
            assert_read_only("WITH d AS (DELETE FROM users RETURNING *) SELECT * FROM d")
                .is_err_and(|error| error.contains("DELETE"))
        );
        assert!(assert_read_only("SELECT 1; SELECT 2").is_err_and(|error| error.contains("stacked")));
        assert!(assert_read_only("PRAGMA journal_mode = WAL").is_err());
        assert!(assert_read_only("PRAGMA writable_schema").is_err_and(|error| error.contains("'writable_schema'")));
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
