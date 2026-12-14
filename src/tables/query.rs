//! The statements that read the rows of a table matching a view. Each one comes twice: with its values bound, as it
//! runs, and with its values written in, as the user would type it to read the same rows.

use crate::cloning::connection::quote;
use crate::cloning::copy::select_expression;
use crate::cloning::ddl::literal;
use crate::cloning::schema::{ColumnSchema, Family, Kind, TableSchema};
use crate::tables::TableError;
use crate::tables::view::{Direction, Filter, FilterOperator, Match, TableView};

/// A statement with its values bound, in the order of its placeholders.
#[derive(Debug, Default, PartialEq)]
pub struct Statement {
    pub sql: String,
    pub params: Vec<String>,
    /// The same statement with its values written in.
    pub readable: String,
}

impl Statement {
    fn push(&mut self, sql: &str) {
        self.sql.push_str(sql);
        self.readable.push_str(sql);
    }

    /// A value of the column: a placeholder in the statement, a literal in the readable one. PostgreSQL compares a value
    /// with a column of its own type only, so the value takes the type of the column there.
    fn push_value(&mut self, family: Family, column: &ColumnSchema, value: String) {
        self.readable.push_str(&readable_value(family, column, &value));
        self.params.push(value);

        match family {
            Family::Postgres => self.sql.push_str(&format!(
                "cast(${} as {})",
                self.params.len(),
                comparable_type(&column.native)
            )),
            Family::Mysql | Family::Sqlite => self.sql.push('?'),
        }
    }

    /// A text pattern of LIKE: compared as text, whatever the type of the column.
    fn push_pattern(&mut self, family: Family, pattern: String) {
        self.readable.push_str(&literal(family, &pattern));
        self.params.push(pattern);

        match family {
            Family::Postgres => self.sql.push_str(&format!("${}", self.params.len())),
            Family::Mysql | Family::Sqlite => self.sql.push('?'),
        }
    }
}

/// The page of rows of the view, with one row more than the page to know whether another one follows. The readable
/// statement reads the page alone.
pub fn page(family: Family, table: &TableSchema, view: &TableView) -> Result<Statement, TableError> {
    let mut statement = all(family, table, view)?;
    let offset = view.offset();

    statement
        .sql
        .push_str(&format!(" limit {} offset {offset}", view.per_page + 1));
    statement
        .readable
        .push_str(&format!(" limit {} offset {offset}", view.per_page));

    Ok(statement)
}

/// Every row of the view, in its order, as its export writes them.
pub fn all(family: Family, table: &TableSchema, view: &TableView) -> Result<Statement, TableError> {
    let mut statement = Statement::default();
    let columns = table
        .columns
        .iter()
        .map(|column| display_expression(family, column))
        .collect::<Vec<_>>()
        .join(", ");

    statement.sql = format!("select {columns}");
    statement.readable = "select *".to_owned();
    statement.push(&format!(" from {}", quote(family, &table.name)));
    filters(&mut statement, family, table, view)?;
    order(&mut statement, family, table, view)?;

    Ok(statement)
}

/// The number of rows matching the filters of the view.
pub fn count(family: Family, table: &TableSchema, view: &TableView) -> Result<Statement, TableError> {
    let mut statement = Statement::default();

    statement.push(&format!("select count(*) from {}", quote(family, &table.name)));
    filters(&mut statement, family, table, view)?;

    Ok(statement)
}

/// The rows whose columns hold the given values, all of them or only the first `limit`.
pub fn matching(
    family: Family,
    table: &TableSchema,
    values: &[(String, String)],
    limit: Option<u32>,
) -> Result<Statement, TableError> {
    let mut statement = Statement::default();
    let columns = table
        .columns
        .iter()
        .map(|column| display_expression(family, column))
        .collect::<Vec<_>>()
        .join(", ");

    statement.sql = format!("select {columns}");
    statement.readable = "select *".to_owned();
    statement.push(&format!(" from {} where ", quote(family, &table.name)));
    equalities(&mut statement, family, table, values)?;

    if let Some(limit) = limit {
        statement.push(&format!(" limit {limit}"));
    }

    Ok(statement)
}

/// The number of rows whose columns hold the given values.
pub fn count_matching(
    family: Family,
    table: &TableSchema,
    values: &[(String, String)],
) -> Result<Statement, TableError> {
    let mut statement = Statement::default();

    statement.push(&format!("select count(*) from {} where ", quote(family, &table.name)));
    equalities(&mut statement, family, table, values)?;

    Ok(statement)
}

fn equalities(
    statement: &mut Statement,
    family: Family,
    table: &TableSchema,
    values: &[(String, String)],
) -> Result<(), TableError> {
    for (index, (name, value)) in values.iter().enumerate() {
        let column = column(table, name)?;

        if index > 0 {
            statement.push(" and ");
        }

        statement.push(&format!("{} = ", quote(family, &column.name)));
        statement.push_value(family, column, value.clone());
    }

    Ok(())
}

/// How a column is read for the grid: like the cloning reads it, but a PostgreSQL time with its time zone keeps its
/// offset, as the user wrote it.
pub fn display_expression(family: Family, column: &ColumnSchema) -> String {
    if family == Family::Postgres && column.kind == Kind::TimestampTz {
        return format!("{}::text", quote(family, &column.name));
    }

    select_expression(family, column)
}

fn column<'a>(table: &'a TableSchema, name: &str) -> Result<&'a ColumnSchema, TableError> {
    table.column(name).ok_or_else(|| TableError::UnknownColumn {
        column: name.to_owned(),
        table: table.name.clone(),
    })
}

fn filters(statement: &mut Statement, family: Family, table: &TableSchema, view: &TableView) -> Result<(), TableError> {
    if view.filters.is_empty() {
        return Ok(());
    }

    let joint = match view.r#match {
        Match::All => " and ",
        Match::Any => " or ",
    };

    statement.push(" where ");

    for (index, filter) in view.filters.iter().enumerate() {
        if index > 0 {
            statement.push(joint);
        }

        condition(statement, family, column(table, &filter.column)?, filter);
    }

    Ok(())
}

fn condition(statement: &mut Statement, family: Family, column: &ColumnSchema, filter: &Filter) {
    let name = quote(family, &column.name);
    let value = filter.value.clone().unwrap_or_default();

    let comparison = match filter.operator {
        FilterOperator::Equals => "=",
        FilterOperator::NotEquals => "<>",
        FilterOperator::GreaterThan => ">",
        FilterOperator::GreaterThanOrEquals => ">=",
        FilterOperator::LessThan => "<",
        FilterOperator::LessThanOrEquals => "<=",
        FilterOperator::IsNull => return statement.push(&format!("{name} is null")),
        FilterOperator::IsNotNull => return statement.push(&format!("{name} is not null")),
        FilterOperator::In => {
            let values = filter.values();

            if values.is_empty() {
                return statement.push("1 = 0");
            }

            statement.push(&format!("{name} in ("));

            for (index, value) in values.into_iter().enumerate() {
                if index > 0 {
                    statement.push(", ");
                }

                statement.push_value(family, column, value);
            }

            return statement.push(")");
        }
        FilterOperator::Contains
        | FilterOperator::NotContains
        | FilterOperator::StartsWith
        | FilterOperator::EndsWith => {
            let escaped = escape_like(&value);
            let pattern = match filter.operator {
                FilterOperator::StartsWith => format!("{escaped}%"),
                FilterOperator::EndsWith => format!("%{escaped}"),
                _ => format!("%{escaped}%"),
            };
            let negation = if filter.operator == FilterOperator::NotContains {
                "not "
            } else {
                ""
            };
            // PostgreSQL searches text alone, without regard to case with ILIKE: a number or a date is searched as text.
            let (searched, like) = match family {
                Family::Postgres => (format!("cast({name} as text)"), "ilike"),
                Family::Mysql | Family::Sqlite => (name, "like"),
            };

            statement.push(&format!("{searched} {negation}{like} "));
            statement.push_pattern(family, pattern);

            return statement.push(" escape '!'");
        }
    };

    statement.push(&format!("{name} {comparison} "));
    statement.push_value(family, column, value);
}

/// The sorts of the view, or else the primary key, so that the rows of two pages never come in another order.
/// The order of the rows, by the primary key when the user chose none. The statement names each column with its table:
/// PostgreSQL would otherwise sort by the column of the `select`, which is read as text, and put 999 after 9990.
fn order(statement: &mut Statement, family: Family, table: &TableSchema, view: &TableView) -> Result<(), TableError> {
    let sorts: Vec<(&str, &str)> = if view.sorts.is_empty() {
        table.primary_key.iter().map(|name| (name.as_str(), "")).collect()
    } else {
        view.sorts
            .iter()
            .map(|sort| {
                let direction = match sort.direction {
                    Direction::Asc => " asc",
                    Direction::Desc => " desc",
                };

                Ok((column(table, &sort.column)?.name.as_str(), direction))
            })
            .collect::<Result<_, TableError>>()?
    };

    if !sorts.is_empty() {
        let written = |qualified: bool| {
            sorts
                .iter()
                .map(|(name, direction)| {
                    let name = quote(family, name);

                    if qualified {
                        format!("{}.{name}{direction}", quote(family, &table.name))
                    } else {
                        format!("{name}{direction}")
                    }
                })
                .collect::<Vec<_>>()
                .join(", ")
        };

        statement.sql.push_str(&format!(" order by {}", written(true)));
        statement.readable.push_str(&format!(" order by {}", written(false)));
    }

    Ok(())
}

/// A searched text with the wildcards of LIKE kept as they are, `!` being the escape character.
fn escape_like(text: &str) -> String {
    text.replace('!', "!!").replace('%', "!%").replace('_', "!_")
}

/// The type a PostgreSQL value is cast to before it is compared with the column. Without its modifier, so that the
/// value is never cut nor rounded first: `numeric(10,2)` would round 1.234, and `char(3)` would cut `abcd`.
fn comparable_type(native: &str) -> String {
    let lower = native.to_lowercase();

    if lower.starts_with("character") || lower.starts_with("bpchar") {
        return "text".to_owned();
    }

    if lower.starts_with("bit") {
        return "bit varying".to_owned();
    }

    let mut comparable = String::with_capacity(native.len());
    let mut depth = 0;
    let mut quoted = false;

    for character in native.chars() {
        match character {
            '"' => {
                quoted = !quoted;
                comparable.push(character);
            }
            '(' if !quoted => depth += 1,
            ')' if !quoted => depth -= 1,
            _ if depth == 0 => comparable.push(character),
            _ => {}
        }
    }

    comparable.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A value as written in the readable statement: a number of a numeric column as it is, any other value quoted.
fn readable_value(family: Family, column: &ColumnSchema, value: &str) -> String {
    let numeric = column.kind.is_integer() || matches!(column.kind, Kind::Decimal(_) | Kind::Float | Kind::Double);

    if numeric && value.parse::<f64>().is_ok_and(f64::is_finite) {
        value.to_owned()
    } else {
        literal(family, value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloning::schema::ColumnSchema;
    use crate::tables::view::Sort;

    fn column(name: &str, kind: Kind, native: &str) -> ColumnSchema {
        ColumnSchema {
            name: name.to_owned(),
            kind,
            native: native.to_owned(),
            nullable: true,
            default: None,
            auto_increment: false,
            on_update_current_timestamp: false,
            generated: None,
            labels: Vec::new(),
        }
    }

    fn orders() -> TableSchema {
        TableSchema {
            name: "orders".to_owned(),
            columns: vec![
                column("id", Kind::BigInt, "bigint"),
                column("total", Kind::Decimal(Some((10, 2))), "numeric(10,2)"),
                column("note", Kind::Text, "text"),
            ],
            primary_key: vec!["id".to_owned()],
            indexes: Vec::new(),
            foreign_keys: Vec::new(),
            checks: Vec::new(),
        }
    }

    fn view(filters: Vec<Filter>, sorts: Vec<Sort>) -> TableView {
        TableView {
            filters,
            r#match: Match::All,
            sorts,
            page: 2,
            per_page: 50,
        }
    }

    fn filter(column: &str, operator: FilterOperator, value: &str) -> Filter {
        Filter {
            column: column.to_owned(),
            operator,
            value: Some(value.to_owned()),
        }
    }

    #[test]
    fn a_postgres_value_takes_the_type_of_its_column_without_its_modifier() {
        let statement = page(
            Family::Postgres,
            &orders(),
            &view(vec![filter("total", FilterOperator::GreaterThan, "12.5")], Vec::new()),
        )
        .unwrap();

        assert_eq!(
            statement.sql,
            "select \"id\"::bigint, \"total\"::text, \"note\"::text from \"orders\" where \"total\" > cast($1 as numeric) \
             order by \"orders\".\"id\" limit 51 offset 50"
        );
        assert_eq!(statement.params, vec!["12.5"]);
        assert_eq!(
            statement.readable,
            "select * from \"orders\" where \"total\" > 12.5 order by \"id\" limit 50 offset 50"
        );
    }

    #[test]
    fn postgres_sorts_by_the_column_of_the_table_rather_than_by_its_text() {
        let statement = page(
            Family::Postgres,
            &orders(),
            &view(
                Vec::new(),
                vec![Sort {
                    column: "total".to_owned(),
                    direction: Direction::Desc,
                }],
            ),
        )
        .unwrap();

        assert!(
            statement
                .sql
                .ends_with(" order by \"orders\".\"total\" desc limit 51 offset 50")
        );
        assert!(
            statement
                .readable
                .ends_with(" order by \"total\" desc limit 50 offset 50")
        );
    }

    #[test]
    fn a_searched_text_keeps_its_wildcards() {
        let statement = count(
            Family::Mysql,
            &orders(),
            &view(vec![filter("note", FilterOperator::Contains, "50%_off")], Vec::new()),
        )
        .unwrap();

        assert_eq!(
            statement.sql,
            "select count(*) from `orders` where `note` like ? escape '!'"
        );
        assert_eq!(statement.params, vec!["%50!%!_off%"]);
    }

    #[test]
    fn an_unknown_column_is_refused() {
        let error = page(
            Family::Sqlite,
            &orders(),
            &view(
                Vec::new(),
                vec![Sort {
                    column: "id; drop table orders".to_owned(),
                    direction: Direction::Desc,
                }],
            ),
        )
        .unwrap_err();

        assert!(matches!(error, TableError::UnknownColumn { .. }));
    }

    #[test]
    fn the_types_are_compared_without_their_modifier() {
        assert_eq!(comparable_type("numeric(10,2)"), "numeric");
        assert_eq!(comparable_type("character varying(255)"), "text");
        assert_eq!(
            comparable_type("timestamp(3) with time zone"),
            "timestamp with time zone"
        );
        assert_eq!(comparable_type("bit(8)"), "bit varying");
        assert_eq!(comparable_type("\"Mood(x)\""), "\"Mood(x)\"");
        assert_eq!(comparable_type("integer[]"), "integer[]");
    }
}
