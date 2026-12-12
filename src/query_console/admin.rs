//! The SQL reserved to an administrator of the database, refused in the console whatever the mode. It is a keyword
//! guard, not a parser: the console runs what the user writes, which a parser may not read, and the privileges of the
//! database account remain the real barrier.

use std::sync::LazyLock;

use regex::{Captures, Regex};

const STATEMENT_START: &str = r"(?:^|;)\s*";

/// The kind of operation, named in `database.operations.*`, with the pattern recognizing it.
static FORBIDDEN: LazyLock<Vec<(&str, Regex)>> = LazyLock::new(|| {
    let pattern = |source: String| Regex::new(&format!("(?i){source}")).expect("the pattern is valid");

    vec![
        (
            "accounts",
            pattern(format!(
                r"\b(?:CREATE|ALTER|DROP|RENAME)\s+(?:OR\s+REPLACE\s+)?(?:USER|ROLE|GROUP)\b|\b(?:GRANT|REVOKE)\b|\bSET\s+PASSWORD\s+FOR\b|{STATEMENT_START}SET\s+(?:PASSWORD|ROLE|DEFAULT\s+ROLE|SESSION\s+AUTHORIZATION)\b|{STATEMENT_START}(?:REASSIGN|DROP)\s+OWNED\b"
            )),
        ),
        (
            "server",
            pattern(format!(
                r"\b(?:CREATE|ALTER|DROP)\s+(?:OR\s+REPLACE\s+)?(?:DATABASE|SCHEMA|TABLESPACE|EXTENSION|SERVER|SYSTEM|INSTANCE|(?:TRUSTED\s+|PROCEDURAL\s+)*LANGUAGE|PUBLICATION|SUBSCRIPTION|FOREIGN\s+DATA\s+WRAPPER|LOGFILE\s+GROUP|RESOURCE\s+GROUP)\b|\bSHUTDOWN\b|\bPG_(?:TERMINATE_BACKEND|CANCEL_BACKEND|RELOAD_CONF)\s*\(|{STATEMENT_START}(?:KILL|FLUSH|RESTART|PURGE|RESET|INSTALL|UNINSTALL|CHECKPOINT|ATTACH|DETACH)\b|{STATEMENT_START}CHANGE\s+(?:MASTER|REPLICATION)\b|{STATEMENT_START}(?:START|STOP)\s+(?:REPLICA|SLAVE|GROUP_REPLICATION)\b|{STATEMENT_START}SET\s+(?:GLOBAL|PERSIST|PERSIST_ONLY|@@GLOBAL|@@PERSIST)\b|{STATEMENT_START}PRAGMA\s+WRITABLE_SCHEMA\b"
            )),
        ),
        (
            "files",
            pattern(format!(
                r"\bINTO\s+(?:OUTFILE|DUMPFILE)\b|\bLOAD_FILE\s*\(|{STATEMENT_START}(?:LOAD|COPY)\b|{STATEMENT_START}VACUUM\s+INTO\b"
            )),
        ),
        (
            "dynamic_sql",
            pattern(format!(
                r"\bEXECUTE\s+IMMEDIATE\b|{STATEMENT_START}(?:PREPARE|EXECUTE|DEALLOCATE)\b|{STATEMENT_START}DO\s+(?:LANGUAGE\s+\w+\s+)?\$"
            )),
        ),
    ]
});

/// The quoted values as MySQL reads them, a backslash escaping a quote, then as the other engines read them.
static QUOTED_WITH_BACKSLASHES: LazyLock<Regex> =
    LazyLock::new(|| quoted(r#"'(?:[^'\\]|\\.|'')*'|"(?:[^"\\]|\\.|"")*""#));
static QUOTED: LazyLock<Regex> = LazyLock::new(|| quoted(r#"'(?:[^']|'')*'|"(?:[^"]|"")*""#));
static EXECUTABLE_COMMENT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^/\*M?!\d*|\*/$").expect("the pattern is valid"));

fn quoted(values: &str) -> Regex {
    Regex::new(&format!(r"(?s){values}|`[^`]*`|/\*.*?\*/|--[^\n]*|#[^\n]*")).expect("the pattern is valid")
}

/// The operation the statement belongs to, when it is reserved to an administrator, as a `{key, params}` the page
/// translates.
pub fn refusal(sql: &str) -> Option<String> {
    let operation = forbidden_operation(sql)?;

    Some(
        serde_json::json!({
            "key": "database.guards.administrative",
            "params": { "operation": { "key": format!("database.operations.{operation}") } },
        })
        .to_string(),
    )
}

/// Each way an engine may read the statement is checked: a backslash escapes a quote in MySQL only, so a keyword hidden
/// in a value by one reading shows in the other.
fn forbidden_operation(sql: &str) -> Option<&'static str> {
    let readings = [
        without_comments(sql, &QUOTED_WITH_BACKSLASHES),
        without_comments(sql, &QUOTED),
    ];

    readings.iter().find_map(|reading| {
        FORBIDDEN
            .iter()
            .find(|(_, pattern)| pattern.is_match(reading))
            .map(|(operation, _)| *operation)
    })
}

/// The statement without the comments that could split a keyword, keeping the content of the executable comments of
/// MySQL and MariaDB, and without the content of its values and quoted names, which are never keywords.
fn without_comments(sql: &str, quoted: &Regex) -> String {
    let replaced = quoted.replace_all(sql, |found: &Captures| {
        let text = &found[0];

        if text.starts_with("/*!") || text.starts_with("/*M!") {
            format!(" {} ", EXECUTABLE_COMMENT.replace_all(text, ""))
        } else if text.starts_with("/*") || text.starts_with("--") || text.starts_with('#') {
            " ".to_owned()
        } else {
            let quote = &text[..1];

            format!("{quote}{quote}")
        }
    });

    replaced.replace("*/", " ").trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_administration_of_the_server_is_refused() {
        assert_eq!(forbidden_operation("GRANT SELECT ON t TO bob"), Some("accounts"));
        assert_eq!(forbidden_operation("drop database shop"), Some("server"));
        assert_eq!(forbidden_operation("select pg_terminate_backend(42)"), Some("server"));
        assert_eq!(
            forbidden_operation("SELECT * INTO OUTFILE '/tmp/x' FROM t"),
            Some("files")
        );
        assert_eq!(forbidden_operation("copy t from '/etc/passwd'"), Some("files"));
        assert_eq!(forbidden_operation("DO $$ BEGIN END $$"), Some("dynamic_sql"));
        assert_eq!(
            forbidden_operation("/*!50000 GRANT ALL ON *.* TO x */"),
            Some("accounts")
        );
        assert_eq!(forbidden_operation("DROP/* split */ DATABASE x"), Some("server"));
        // MySQL reads one value where the others read a value and a GRANT.
        assert_eq!(
            forbidden_operation(r"select 'a\' GRANT ALL ON t TO bob; --'"),
            Some("accounts")
        );
    }

    #[test]
    fn ordinary_statements_pass() {
        assert_eq!(forbidden_operation("select 'grant' as word from users"), None);
        assert_eq!(forbidden_operation("create table grants (id int)"), None);
        assert_eq!(forbidden_operation("update t set note = 'DROP DATABASE x'"), None);
        assert!(refusal("select 1").is_none());
        assert!(refusal("flush privileges").is_some_and(|message| message.contains("database.operations.server")));
    }
}
