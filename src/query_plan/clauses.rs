//! The clauses of a SELECT and the columns an expression names. The clauses are found in the text, its strings and
//! parentheses masked so that only the keywords of the main query are found; the tables and their aliases are read on
//! the tree of the query, where a FROM inside a function (`EXTRACT(YEAR FROM created_at)`) is no table.

use std::collections::HashMap;
use std::ops::ControlFlow;
use std::sync::LazyLock;

use regex::Regex;
use sqlparser::ast::{Statement, TableFactor, Visit, Visitor};

const NOT_IDENTIFIERS: &[&str] = &[
    "and",
    "or",
    "not",
    "null",
    "is",
    "in",
    "like",
    "ilike",
    "between",
    "true",
    "false",
    "interval",
    "case",
    "when",
    "then",
    "else",
    "end",
    "asc",
    "desc",
    "as",
    "on",
    "using",
    "distinct",
    "all",
    "any",
    "some",
    "exists",
    "escape",
    "collate",
    "binary",
    "unknown",
    "year",
    "month",
    "week",
    "day",
    "hour",
    "minute",
    "second",
    "microsecond",
    "current_date",
    "current_time",
    "current_timestamp",
    "text",
    "integer",
    "bigint",
    "numeric",
    "date",
    "timestamp",
    "without",
    "with",
    "time",
    "zone",
    "character",
    "varying",
    "nulls",
    "first",
    "last",
];

static CLAUSE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(SELECT|FROM|WHERE|GROUP\s+BY|HAVING|WINDOW|ORDER\s+BY|LIMIT|OFFSET|FETCH|UNION|EXCEPT|INTERSECT)\b",
    )
    .expect("the pattern is valid")
});

static CAST: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"::\s*[A-Za-z0-9_ ]+(?:\[\])?").expect("the pattern is valid"));

static REFERENCE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"((?:[A-Za-z_][A-Za-z0-9_]*\.){0,2})([A-Za-z_][A-Za-z0-9_]*)\b").expect("the pattern is valid")
});

static SCHEMA_PREFIX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"`[^`]+`\.(`[^`]+`\.`[^`]+`)").expect("the pattern is valid"));

static WHITESPACE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").expect("the pattern is valid"));

/// A column an expression names, with the prefix of its table when it has one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColumnReference {
    pub table: Option<String>,
    pub column: String,
}

pub struct SqlClauses {
    sql: String,
    /// Where the text of each clause of the main query starts and ends, the first time it appears.
    clauses: HashMap<String, (usize, usize)>,
    /// The tables of the query, subqueries included, by their alias and by their own name, lowercased.
    tables: HashMap<String, String>,
}

impl SqlClauses {
    /// The clauses of the query, and its tables read on its tree, as its engine parsed it.
    pub fn new(sql: &str, statement: Option<&Statement>) -> Self {
        let top_level = mask_parentheses(&mask_strings(sql));
        let mut clauses = SqlClauses {
            sql: sql.to_owned(),
            clauses: HashMap::new(),
            tables: HashMap::new(),
        };

        clauses.locate_clauses(&top_level);

        if let Some(statement) = statement {
            let mut tables = TableNames::default();
            let _ = statement.visit(&mut tables);

            clauses.tables = tables.0;
        }

        clauses
    }

    /// The expressions the main SELECT returns.
    pub fn select_list(&self) -> Option<String> {
        self.clause("SELECT").map(|list| {
            let upper = list.to_uppercase();

            for keyword in ["DISTINCT ", "ALL "] {
                if upper.starts_with(keyword) {
                    return list[keyword.len()..].trim_start().to_owned();
                }
            }

            list
        })
    }

    pub fn is_distinct(&self) -> bool {
        self.clause("SELECT").is_some_and(|list| {
            let upper = list.to_uppercase();

            upper == "DISTINCT" || upper.starts_with("DISTINCT ")
        })
    }

    pub fn where_clause(&self) -> Option<String> {
        self.clause("WHERE")
    }

    pub fn group_by(&self) -> Option<String> {
        self.clause("GROUP BY")
    }

    pub fn order_by(&self) -> Option<String> {
        self.clause("ORDER BY")
    }

    pub fn limit(&self) -> Option<i64> {
        let limit = self.clause("LIMIT")?;
        let digits: String = limit.chars().take_while(char::is_ascii_digit).collect();

        digits.parse().ok()
    }

    /// The tables of the query, by their alias and by their own name.
    pub fn tables(&self) -> &HashMap<String, String> {
        &self.tables
    }

    /// The distinct tables the query reads.
    pub fn table_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.tables.values().cloned().collect();

        names.sort();
        names.dedup();

        names
    }

    /// The table an alias or a name designates in the query.
    pub fn table_for(&self, alias_or_table: Option<&str>) -> Option<String> {
        self.tables.get(&unquote(alias_or_table?).to_lowercase()).cloned()
    }

    fn clause(&self, keyword: &str) -> Option<String> {
        let (start, end) = *self.clauses.get(keyword)?;

        Some(WHITESPACE.replace_all(self.sql[start..end].trim(), " ").into_owned())
    }

    fn locate_clauses(&mut self, top_level: &str) {
        let mut positions: Vec<(String, usize, usize)> = Vec::new();

        for found in CLAUSE.find_iter(top_level) {
            let keyword = WHITESPACE.replace_all(found.as_str(), " ").to_uppercase();

            if positions.iter().any(|(known, _, _)| *known == keyword) {
                continue;
            }

            let stops = matches!(keyword.as_str(), "UNION" | "EXCEPT" | "INTERSECT");

            positions.push((keyword, found.start(), found.end()));

            if stops {
                break;
            }
        }

        for (index, (keyword, _, content_start)) in positions.iter().enumerate() {
            let end = positions.get(index + 1).map_or(self.sql.len(), |next| next.1);

            self.clauses.insert(keyword.clone(), (*content_start, end));
        }
    }

    /// The columns an expression names (filter, join condition, sort key), with their table prefix when they have one.
    pub fn column_references(expression: &str) -> Vec<ColumnReference> {
        let masked = mask_strings(expression);
        let without_casts = CAST.replace_all(&masked, " ");
        let expression = without_casts.replace(['`', '"'], "").replace("<cache>", "");
        let bytes = expression.as_bytes();
        let mut references: Vec<ColumnReference> = Vec::new();

        for found in REFERENCE.captures_iter(&expression) {
            let whole = found.get(0).expect("a match has a whole");
            let before = whole.start().checked_sub(1).map(|index| bytes[index]);

            if before.is_some_and(|byte| byte.is_ascii_alphanumeric() || b"_.:$?".contains(&byte)) {
                continue;
            }

            if expression[whole.end()..].trim_start().starts_with('(') {
                continue;
            }

            let column = found[2].to_owned();

            if NOT_IDENTIFIERS.contains(&column.to_lowercase().as_str()) {
                continue;
            }

            let prefix = found[1].trim_end_matches('.');
            let table = (!prefix.is_empty()).then(|| prefix.rsplit('.').next().unwrap_or(prefix).to_owned());
            let reference = ColumnReference { table, column };

            let same = |known: &ColumnReference| {
                known.column.eq_ignore_ascii_case(&reference.column)
                    && known.table.as_deref().map(str::to_lowercase)
                        == reference.table.as_deref().map(str::to_lowercase)
            };

            if !references.iter().any(same) {
                references.push(reference);
            }
        }

        references
    }

    /// A condition of the engine made readable: without schema nor identifier quotes, without doubled parentheses.
    pub fn readable(condition: &str) -> String {
        let condition = condition.replace("<cache>", "");
        let mut condition = SCHEMA_PREFIX.replace_all(&condition, "$1").replace('`', "");

        while let Some(collapsed) = collapse_doubled_parentheses(&condition) {
            condition = collapsed;
        }

        Self::unwrap(condition.trim())
    }

    /// The expression without the parentheses that wrap all of it.
    pub fn unwrap(expression: &str) -> String {
        let mut expression = expression.trim();

        while expression.starts_with('(')
            && expression.ends_with(')')
            && closing_parenthesis(expression, 0) == Some(expression.len() - 1)
        {
            expression = expression[1..expression.len() - 1].trim();
        }

        expression.to_owned()
    }
}

/// The real tables a statement reads, by alias and by name.
#[derive(Default)]
struct TableNames(HashMap<String, String>);

impl Visitor for TableNames {
    type Break = ();

    fn pre_visit_table_factor(&mut self, factor: &TableFactor) -> ControlFlow<()> {
        if let TableFactor::Table { name, alias, .. } = factor
            && let Some(part) = name.0.last().and_then(|part| part.as_ident())
        {
            let table = part.value.clone();

            self.0.insert(table.to_lowercase(), table.clone());

            if let Some(alias) = alias {
                self.0.insert(alias.name.value.to_lowercase(), table);
            }
        }

        ControlFlow::Continue(())
    }
}

/// The text whose string values are replaced by spaces, so that what they hold is never read as SQL. The text keeps
/// its length, so that a position in it is one in the query.
pub fn mask_strings(sql: &str) -> String {
    let mut bytes = sql.as_bytes().to_vec();
    let mut index = 0;

    while index < bytes.len() {
        if bytes[index] != b'\'' {
            index += 1;
            continue;
        }

        let mut end = index + 1;

        while end < bytes.len() {
            match bytes[end] {
                b'\\' => end += 2,
                b'\'' if bytes.get(end + 1) == Some(&b'\'') => end += 2,
                b'\'' => break,
                _ => end += 1,
            }
        }

        if end >= bytes.len() {
            break;
        }

        for byte in &mut bytes[index + 1..end] {
            *byte = b' ';
        }

        index = end + 1;
    }

    String::from_utf8(bytes).unwrap_or_else(|_| sql.to_owned())
}

/// The text whose parentheses hide what they hold behind spaces, keeping its length.
fn mask_parentheses(sql: &str) -> String {
    let mut depth = 0_usize;
    let mut masked = String::with_capacity(sql.len());

    for character in sql.chars() {
        if character == ')' {
            depth = depth.saturating_sub(1);
        }

        if depth > 0 {
            masked.extend(std::iter::repeat_n(' ', character.len_utf8()));
        } else {
            masked.push(character);
        }

        if character == '(' {
            depth += 1;
        }
    }

    masked
}

fn closing_parenthesis(expression: &str, opening: usize) -> Option<usize> {
    let mut depth = 0_i32;

    for (position, byte) in expression.bytes().enumerate().skip(opening) {
        match byte {
            b'(' => depth += 1,
            b')' => depth -= 1,
            _ => {}
        }

        if depth == 0 {
            return Some(position);
        }
    }

    None
}

/// `((a = b))` becomes `(a = b)`: the first pair of parentheses that wraps exactly another one loses it.
fn collapse_doubled_parentheses(condition: &str) -> Option<String> {
    let bytes = condition.as_bytes();

    for index in 0..bytes.len().saturating_sub(1) {
        if bytes[index] != b'(' || bytes[index + 1] != b'(' {
            continue;
        }

        let inner = closing_parenthesis(condition, index + 1)?;

        if closing_parenthesis(condition, index) == Some(inner + 1) {
            return Some(format!(
                "{}{}{}",
                &condition[..index],
                &condition[index + 1..=inner],
                &condition[inner + 2..]
            ));
        }
    }

    None
}

fn unquote(identifier: &str) -> &str {
    identifier.trim_matches(|character| matches!(character, '`' | '"' | '[' | ']'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::tools::bindings::BoundQuery;
    use crate::ai::tools::guards;
    use crate::models::Driver;

    fn clauses(sql: &str) -> SqlClauses {
        let query = BoundQuery::new(sql, Some(&serde_json::json!({ "since": "2026-01-01" }))).unwrap();

        SqlClauses::new(sql, guards::statement(&query, Driver::Mysql).as_ref())
    }

    #[test]
    fn the_clauses_of_the_main_query_are_found_outside_strings_and_subqueries() {
        let clauses = clauses(
            "SELECT DISTINCT c.city, COUNT(*) AS n FROM customers c JOIN orders o ON o.customer_id = c.id \
             WHERE o.status = 'paid order by x' AND o.id IN (SELECT order_id FROM items WHERE price > 3) \
             GROUP BY c.city ORDER BY n DESC LIMIT 20",
        );

        assert_eq!(clauses.select_list().as_deref(), Some("c.city, COUNT(*) AS n"));
        assert!(clauses.is_distinct());
        assert_eq!(
            clauses.where_clause().as_deref(),
            Some("o.status = 'paid order by x' AND o.id IN (SELECT order_id FROM items WHERE price > 3)")
        );
        assert_eq!(clauses.group_by().as_deref(), Some("c.city"));
        assert_eq!(clauses.order_by().as_deref(), Some("n DESC"));
        assert_eq!(clauses.limit(), Some(20));
        assert_eq!(clauses.table_for(Some("c")).as_deref(), Some("customers"));
        assert_eq!(clauses.table_for(Some("items")).as_deref(), Some("items"));
        assert_eq!(clauses.table_names(), ["customers", "items", "orders"]);
    }

    #[test]
    fn a_from_inside_a_function_names_no_table() {
        let clauses = clauses("SELECT EXTRACT(YEAR FROM created_at) AS y FROM orders WHERE created_at >= :since");

        assert_eq!(clauses.table_names(), ["orders"]);
    }

    #[test]
    fn the_columns_of_an_expression_are_found_with_their_prefix() {
        let references = SqlClauses::column_references(
            "(o.status = 'a.b') and (`shop`.`c`.`id` = o.customer_id) and lower(name) like :name and total::numeric > $1",
        );

        assert_eq!(
            references,
            [
                ColumnReference {
                    table: Some("o".into()),
                    column: "status".into()
                },
                ColumnReference {
                    table: Some("c".into()),
                    column: "id".into()
                },
                ColumnReference {
                    table: Some("o".into()),
                    column: "customer_id".into()
                },
                ColumnReference {
                    table: None,
                    column: "name".into()
                },
                ColumnReference {
                    table: None,
                    column: "total".into()
                },
            ]
        );
    }

    #[test]
    fn a_condition_of_the_engine_is_made_readable() {
        assert_eq!(
            SqlClauses::readable("((`shop`.`o`.`status` = 'paid') and (`shop`.`o`.`customer_id` is not null))"),
            "(o.status = 'paid') and (o.customer_id is not null)"
        );
        assert_eq!(SqlClauses::readable("((((a = 1))))"), "a = 1");
        assert_eq!(SqlClauses::unwrap("(a = 1) and (b = 2)"), "(a = 1) and (b = 2)");
    }
}
