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
    let mut splitter = Splitter::new(family);

    splitter.text.push_str(sql);

    splitter.finish()
}

/// The bytes a token may need to be recognized: `/*!` opens an executable comment of MySQL.
const LOOKAHEAD: usize = 3;

/// A script cut into its statements as its text comes, one piece after the other: only the text of the statement being
/// read is kept, so that a script of any size is read with the memory of its longest statement.
pub struct Splitter {
    mysql: bool,
    postgres: bool,
    /// The text from the beginning of the statement being read.
    text: String,
    delimiter: String,
    start: usize,
    index: usize,
    has_code: bool,
    /// The length the text must reach before it is read again: a value or a comment not ended yet is read again once
    /// its text has doubled, not after each piece.
    awaited: usize,
}

impl Splitter {
    pub fn new(family: Family) -> Self {
        Splitter {
            mysql: family == Family::Mysql,
            postgres: family == Family::Postgres,
            text: String::new(),
            delimiter: String::from(";"),
            start: 0,
            index: 0,
            has_code: false,
            awaited: 0,
        }
    }

    /// The statements the piece of text ends.
    pub fn push(&mut self, piece: &str) -> Vec<String> {
        self.text.push_str(piece);

        if self.text.len() < self.awaited {
            return Vec::new();
        }

        let statements = self.scan(false);

        if self.start > 0 {
            self.text.drain(..self.start);
            self.index -= self.start;
            self.start = 0;
        }

        statements
    }

    /// The statements left at the end of the script, the last one without its delimiter.
    pub fn finish(mut self) -> Vec<String> {
        let mut statements = self.scan(true);

        if self.has_code {
            statements.push(self.text[self.start..].trim().to_owned());
        }

        statements
    }

    /// Read the text from where the last reading stopped. Before the end of the script, the reading stops at a token
    /// that the next pieces may change: a value, a comment or a body not ended yet, or the last bytes of the text.
    fn scan(&mut self, last: bool) -> Vec<String> {
        let Splitter {
            mysql,
            postgres,
            text,
            delimiter,
            start,
            index,
            has_code,
            awaited,
        } = self;
        let (mysql, postgres) = (*mysql, *postgres);
        let sql = text.as_str();
        let bytes = sql.as_bytes();
        let length = bytes.len();
        let mut statements = Vec::new();

        *awaited = 0;

        // The token at the index ends past the text read: it is read again once more text came.
        macro_rules! wait {
            () => {{
                *awaited = length + (length - *index);

                break;
            }};
        }

        while *index < length {
            let rest = &sql[*index..];

            if !last && rest.len() < LOOKAHEAD.max(delimiter.len()) {
                wait!();
            }

            if !*has_code && mysql {
                if let Some(line) = DELIMITER_LINE.captures(rest) {
                    *delimiter = line[1].to_owned();
                    *index += line[0].len();
                    *start = *index;
                    continue;
                }

                if !last && may_open_delimiter_line(rest) && !rest.contains('\n') {
                    wait!();
                }
            }

            if rest.starts_with(delimiter.as_str()) {
                let statement = &sql[*start..*index];

                *index += delimiter.len();

                if *has_code && !postgres && delimiter == ";" && inside_block(statement) {
                    continue;
                }

                if *has_code {
                    statements.push(statement.trim().to_owned());
                }

                *start = *index;
                *has_code = false;
                continue;
            }

            let character = bytes[*index];
            let next = bytes.get(*index + 1).copied();

            if character.is_ascii_whitespace() {
                *index += 1;

                if !*has_code {
                    *start = *index;
                }
            } else if (character == b'-' && next == Some(b'-')) || (character == b'#' && mysql) {
                *index = match rest.find('\n') {
                    Some(end) => *index + end + 1,
                    None if last => length,
                    None => wait!(),
                };

                if !*has_code {
                    *start = *index;
                }
            } else if character == b'/' && next == Some(b'*') {
                // The executable comments of MySQL (/*! … */) are code.
                let executable = mysql && bytes.get(*index + 2) == Some(&b'!');

                *index = match sql[*index + 2..].find("*/") {
                    Some(end) => *index + 2 + end + 2,
                    None if last => length,
                    None => wait!(),
                };
                *has_code = *has_code || executable;

                if !*has_code {
                    *start = *index;
                }
            } else if matches!(character, b'\'' | b'"' | b'`') {
                // A quote ending the text may be the first of a doubled one.
                *index = match end_of_quoted(bytes, *index, character, mysql && character != b'`') {
                    Some(end) if last || end < length => end,
                    None if last => length,
                    _ => wait!(),
                };
                *has_code = true;
            } else if character == b'$'
                && postgres
                && let Some(tag) = DOLLAR_TAG.find(rest)
            {
                let tag = tag.as_str();

                *index = match sql[*index + tag.len()..].find(tag) {
                    Some(end) => *index + tag.len() + end + tag.len(),
                    None if last => length,
                    None => wait!(),
                };
                *has_code = true;
            } else if character == b'$' && postgres && !last && may_open_dollar_tag(rest) {
                wait!();
            } else {
                *has_code = true;
                *index += 1;

                let first = delimiter.as_bytes()[0];

                while *index < length && !b"'\"`-/#$".contains(&bytes[*index]) && bytes[*index] != first {
                    *index += 1;
                }
            }
        }

        statements
    }
}

/// Whether the text may begin with a `DELIMITER` line whose end is not read yet.
fn may_open_delimiter_line(rest: &str) -> bool {
    let compared = rest.len().min(9);

    rest.as_bytes()[..compared].eq_ignore_ascii_case(&b"delimiter"[..compared])
}

/// Whether the text may begin with the tag of a dollar-quoted body whose closing `$` is not read yet.
fn may_open_dollar_tag(rest: &str) -> bool {
    rest.bytes()
        .skip(1)
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

/// The position just after the quote closing the value opened at `offset`, none when the value is not closed. A doubled
/// quote is part of the value, and so is a quote after a backslash in MySQL.
fn end_of_quoted(bytes: &[u8], offset: usize, quote: u8, backslash_escapes: bool) -> Option<usize> {
    let mut index = offset + 1;

    while index < bytes.len() {
        if backslash_escapes && bytes[index] == b'\\' {
            index += 2;
        } else if bytes[index] == quote {
            if bytes.get(index + 1) == Some(&quote) {
                index += 2;
            } else {
                return Some(index + 1);
            }
        } else {
            index += 1;
        }
    }

    None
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
    fn a_script_read_in_pieces_gives_the_statements_of_the_whole() {
        let scripts = [
            (
                "select 'a;b', \"c;d\" -- e;f\n from t; /* g; */ select `h;i` from u;\n-- only a comment",
                Family::Mysql,
            ),
            ("select 'it''s; fine'; select 'a\\';b'; select ''''", Family::Mysql),
            (
                "create function f() returns int as $body$ begin; return 1; end $body$ language plpgsql; select $1, f()",
                Family::Postgres,
            ),
            (
                "CREATE TRIGGER t AFTER INSERT ON a FOR EACH ROW BEGIN UPDATE b SET n = n + 1; END; SELECT 1",
                Family::Sqlite,
            ),
            (
                "DELIMITER //\nCREATE PROCEDURE p() BEGIN SELECT 1; END//\nDELIMITER ;\nCALL p();\n/*!40101 SET NAMES utf8 */;",
                Family::Mysql,
            ),
            ("select 'été'; select 2 # fin\n", Family::Mysql),
        ];

        for (script, family) in scripts {
            let characters: Vec<char> = script.chars().collect();

            for size in 1..=7 {
                let mut splitter = Splitter::new(family);
                let mut statements = Vec::new();

                for piece in characters.chunks(size) {
                    statements.extend(splitter.push(&piece.iter().collect::<String>()));
                }

                statements.extend(splitter.finish());

                assert_eq!(statements, split(script, family), "{script} in pieces of {size}");
            }
        }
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
