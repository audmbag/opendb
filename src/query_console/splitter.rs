//! A SQL script cut into its statements, as the client of each engine reads it: a delimiter inside a text value, an
//! identifier, a comment, a dollar-quoted body (PostgreSQL) or a BEGIN … END block (triggers, procedures) does not end
//! a statement, and the `DELIMITER` lines of MySQL change the delimiter.

use std::sync::LazyLock;

use regex::Regex;

use crate::cloning::schema::Family;

static DELIMITER_LINE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^DELIMITER[ \t]+(\S+)[^\n]*\n?").expect("the pattern is valid"));
static DOLLAR_TAG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\$(?:[A-Za-z_][A-Za-z0-9_]*)?\$").expect("the pattern is valid"));
static LEADING_COMMENTS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?s)^(?:\s+|--[^\n]*(?:\n|$)|#[^\n]*(?:\n|$)|/\*.*?\*/)*").expect("the pattern is valid")
});
static ROUTINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^CREATE\s+(?:OR\s+REPLACE\s+)?(?:DEFINER\s*=\s*\S+\s+)?(?:TEMP(?:ORARY)?\s+)?(?:TRIGGER|PROCEDURE|FUNCTION|EVENT)\b",
    )
    .expect("the pattern is valid")
});
static BEGIN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bBEGIN\b").expect("the pattern is valid"));
static FINAL_END: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bEND\s*$").expect("the pattern is valid"));

/// The statements of the script without their delimiter, those holding only comments left out.
pub fn split(sql: &str, family: Family) -> Vec<String> {
    let mysql = family == Family::Mysql;
    let postgres = family == Family::Postgres;
    let bytes = sql.as_bytes();
    let length = bytes.len();
    let mut statements = Vec::new();
    let mut delimiter = String::from(";");
    let mut start = 0;
    let mut has_code = false;
    let mut index = 0;

    while index < length {
        if !has_code
            && mysql
            && let Some(line) = DELIMITER_LINE.captures(&sql[index..])
        {
            delimiter = line[1].to_owned();
            index += line[0].len();
            start = index;
            continue;
        }

        if sql[index..].starts_with(delimiter.as_str()) {
            let statement = &sql[start..index];

            index += delimiter.len();

            if has_code && !postgres && delimiter == ";" && inside_block(statement) {
                continue;
            }

            if has_code {
                statements.push(statement.trim().to_owned());
            }

            start = index;
            has_code = false;
            continue;
        }

        let character = bytes[index];
        let next = bytes.get(index + 1).copied();

        if character.is_ascii_whitespace() {
            index += 1;

            if !has_code {
                start = index;
            }
        } else if (character == b'-' && next == Some(b'-')) || (character == b'#' && mysql) {
            index = sql[index..].find('\n').map_or(length, |end| index + end + 1);

            if !has_code {
                start = index;
            }
        } else if character == b'/' && next == Some(b'*') {
            // The executable comments of MySQL (/*! … */) are code.
            has_code = has_code || (mysql && bytes.get(index + 2) == Some(&b'!'));
            index = sql[index + 2..].find("*/").map_or(length, |end| index + 2 + end + 2);

            if !has_code {
                start = index;
            }
        } else if matches!(character, b'\'' | b'"' | b'`') {
            has_code = true;
            index = end_of_quoted(bytes, index, character, mysql && character != b'`');
        } else if character == b'$'
            && postgres
            && let Some(tag) = DOLLAR_TAG.find(&sql[index..])
        {
            let tag = tag.as_str();

            has_code = true;
            index = sql[index + tag.len()..]
                .find(tag)
                .map_or(length, |end| index + tag.len() + end + tag.len());
        } else {
            has_code = true;
            index += 1;

            let first = delimiter.as_bytes()[0];

            while index < length && !b"'\"`-/#$".contains(&bytes[index]) && bytes[index] != first {
                index += 1;
            }
        }
    }

    if has_code {
        statements.push(sql[start..].trim().to_owned());
    }

    statements
}

/// The position just after the quote closing the value opened at `offset`. A doubled quote is part of the value, and so
/// is a quote after a backslash in MySQL.
fn end_of_quoted(bytes: &[u8], offset: usize, quote: u8, backslash_escapes: bool) -> usize {
    let mut index = offset + 1;

    while index < bytes.len() {
        if backslash_escapes && bytes[index] == b'\\' {
            index += 2;
        } else if bytes[index] == quote {
            if bytes.get(index + 1) == Some(&quote) {
                index += 2;
            } else {
                return index + 1;
            }
        } else {
            index += 1;
        }
    }

    bytes.len()
}

/// Whether a semicolon ends a statement of a trigger or a routine body before its final END.
fn inside_block(statement: &str) -> bool {
    let code = LEADING_COMMENTS.replace(statement, "");

    ROUTINE.is_match(&code) && BEGIN.is_match(&code) && !FINAL_END.is_match(&code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delimiters_in_values_comments_and_identifiers_end_nothing() {
        assert_eq!(
            split(
                "select 'a;b', \"c;d\" -- e;f\n from t; /* g; */ select `h;i` from u;\n-- only a comment",
                Family::Mysql
            ),
            ["select 'a;b', \"c;d\" -- e;f\n from t", "select `h;i` from u"]
        );
        assert_eq!(
            split("select 'it''s; fine'; select 'a\\';b'", Family::Mysql),
            ["select 'it''s; fine'", "select 'a\\';b'"]
        );
        assert_eq!(
            split("select 'a\\'; select 2", Family::Postgres),
            ["select 'a\\'", "select 2"]
        );
    }

    #[test]
    fn a_routine_body_stays_one_statement() {
        assert_eq!(
            split(
                "create function f() returns int as $body$ begin; return 1; end $body$ language plpgsql; select f()",
                Family::Postgres
            ),
            [
                "create function f() returns int as $body$ begin; return 1; end $body$ language plpgsql",
                "select f()"
            ]
        );
        assert_eq!(
            split(
                "CREATE TRIGGER t AFTER INSERT ON a FOR EACH ROW BEGIN UPDATE b SET n = n + 1; END; SELECT 1",
                Family::Sqlite
            ),
            [
                "CREATE TRIGGER t AFTER INSERT ON a FOR EACH ROW BEGIN UPDATE b SET n = n + 1; END",
                "SELECT 1"
            ]
        );
        assert_eq!(
            split(
                "DELIMITER //\nCREATE PROCEDURE p() BEGIN SELECT 1; END//\nDELIMITER ;\nCALL p();",
                Family::Mysql
            ),
            ["CREATE PROCEDURE p() BEGIN SELECT 1; END", "CALL p()"]
        );
    }

    #[test]
    fn an_executable_comment_of_mysql_is_code() {
        assert_eq!(
            split("/*!40101 SET NAMES utf8 */;", Family::Mysql),
            ["/*!40101 SET NAMES utf8 */"]
        );
        assert!(split("/* nothing */ ; -- here", Family::Postgres).is_empty());
        assert_eq!(
            split("select 'été'; select 2", Family::Sqlite),
            ["select 'été'", "select 2"]
        );
    }
}
