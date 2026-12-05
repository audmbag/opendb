//! The fingerprint of a query on a project, to find its previous plans: the same query written with other spaces, other
//! comments or keywords in another case has the same fingerprint. The values of its parameters are no part of it.

use std::sync::LazyLock;

use regex::Regex;
use sha2::{Digest, Sha256};

const KEYWORDS: &[&str] = &[
    "select", "from", "where", "and", "or", "not", "in", "is", "null", "like", "between", "join", "inner", "left",
    "right", "full", "outer", "cross", "on", "using", "group", "by", "having", "order", "asc", "desc", "limit",
    "offset", "as", "distinct", "union", "all", "with", "case", "when", "then", "else", "end", "exists", "interval",
    "count", "sum", "avg", "min", "max",
];

static STRING: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)'(?:[^'\\]|\\.|'')*'").expect("the pattern is valid"));
static COMMENT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)--[^\n]*|/\*.*?\*/").expect("the pattern is valid"));
static KEYWORD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"(?i)\b({})\b", KEYWORDS.join("|"))).expect("the pattern is valid"));
static WHITESPACE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").expect("the pattern is valid"));
static PUNCTUATION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s*([(),;])\s*").expect("the pattern is valid"));

pub fn of(sql: &str, project_id: &str) -> String {
    let digest = Sha256::digest(format!("{project_id}|{}", normalize(sql)).as_bytes());

    digest.iter().take(8).map(|byte| format!("{byte:02x}")).collect()
}

pub fn normalize(sql: &str) -> String {
    let mut normalized = String::with_capacity(sql.len());
    let mut copied = 0;

    for string in STRING.find_iter(sql) {
        normalized.push_str(&outside_strings(&sql[copied..string.start()]));
        normalized.push_str(string.as_str());
        copied = string.end();
    }

    normalized.push_str(&outside_strings(&sql[copied..]));

    let normalized = WHITESPACE.replace_all(&normalized, " ");
    let normalized = PUNCTUATION.replace_all(&normalized, "$1");

    normalized.trim().trim_end_matches(';').to_owned()
}

fn outside_strings(sql: &str) -> String {
    let without_comments = COMMENT.replace_all(sql, " ");

    KEYWORD
        .replace_all(&without_comments, |found: &regex::Captures| found[1].to_uppercase())
        .into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_query_written_otherwise_has_the_same_fingerprint() {
        assert_eq!(
            of("SELECT * FROM orders WHERE status = :status", "p1"),
            of("select *\n  from orders -- paid\n where status = :status;", "p1")
        );
        assert_ne!(of("SELECT * FROM orders", "p1"), of("SELECT * FROM orders", "p2"));
        assert_eq!(normalize("select 'from x'  from t"), "SELECT 'from x' FROM t");
        assert_eq!(of("SELECT 1", "p").len(), 16);
    }
}
