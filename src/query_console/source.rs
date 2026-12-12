//! The table whose rows a SELECT of the editor gives as they are, so that its cells can be changed in the result: a
//! single table, without join, grouping, distinct rows or combined queries, read by its columns named as they are, its
//! primary key among them. Anything else is not editable: guessing wrong would change another column or row.

use serde::Serialize;
use sqlparser::ast::{Expr, GroupByExpr, SelectItem, SetExpr, Statement, TableFactor};

use crate::ai::tools::bindings::BoundQuery;
use crate::cloning::schema::DatabaseSchema;
use crate::models::Driver;
use crate::query_console::run::Bindings;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResultSource {
    pub table: String,
    pub primary_key: Vec<String>,
}

/// The table the rows of a statement of the editor come from, its parameters read as placeholders of the engine.
pub fn detect_sql(
    schema: &DatabaseSchema,
    sql: &str,
    bindings: &Bindings,
    driver: Driver,
    columns: &[String],
) -> Option<ResultSource> {
    use sqlparser::dialect::{Dialect, MySqlDialect, PostgreSqlDialect, SQLiteDialect};
    use sqlparser::parser::Parser;

    let query = BoundQuery::named(sql, bindings).ok()?;
    let (dialect, text): (&dyn Dialect, String) = match driver {
        Driver::Pgsql => (&PostgreSqlDialect {}, query.sql_with(|position| format!("${position}"))),
        Driver::Mysql | Driver::Mariadb => (&MySqlDialect {}, query.sql_with(|_| "?".to_owned())),
        Driver::Sqlite => (&SQLiteDialect {}, query.sql_with(|_| "?".to_owned())),
    };
    let statements = Parser::parse_sql(dialect, &text).ok()?;

    match statements.as_slice() {
        [statement] => detect(schema, statement, columns),
        _ => None,
    }
}

/// The table the rows come from, read on the tree of the statement, when its cells can be changed.
pub fn detect(schema: &DatabaseSchema, statement: &Statement, columns: &[String]) -> Option<ResultSource> {
    let Statement::Query(query) = statement else {
        return None;
    };

    if query.with.is_some() || !query.locks.is_empty() || query.for_clause.is_some() || !query.pipe_operators.is_empty()
    {
        return None;
    }

    let SetExpr::Select(select) = query.body.as_ref() else {
        return None;
    };
    let groups = matches!(&select.group_by, GroupByExpr::Expressions(expressions, _) if expressions.is_empty());

    if select.distinct.is_some()
        || select.into.is_some()
        || select.having.is_some()
        || !groups
        || !select.lateral_views.is_empty()
        || select.from.len() != 1
        || !select.from[0].joins.is_empty()
    {
        return None;
    }

    let TableFactor::Table { name, args: None, .. } = &select.from[0].relation else {
        return None;
    };
    let [part] = name.0.as_slice() else {
        return None;
    };
    let plain = select.projection.iter().all(|item| {
        matches!(
            item,
            SelectItem::Wildcard(_)
                | SelectItem::QualifiedWildcard(..)
                | SelectItem::UnnamedExpr(Expr::Identifier(_) | Expr::CompoundIdentifier(_))
        )
    });

    if !plain {
        return None;
    }

    let table_name = part.as_ident()?.value.as_str();
    let table = schema
        .tables
        .iter()
        .find(|table| table.name.eq_ignore_ascii_case(table_name))?;
    let mut unique = columns.to_vec();

    unique.sort();
    unique.dedup();

    let readable = !table.primary_key.is_empty()
        && unique.len() == columns.len()
        && columns
            .iter()
            .all(|column| table.columns.iter().any(|known| &known.name == column))
        && table.primary_key.iter().all(|key| columns.contains(key));

    readable.then(|| ResultSource {
        table: table.name.clone(),
        primary_key: table.primary_key.clone(),
    })
}
