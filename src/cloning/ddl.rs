//! The statements that build the schema of the source in the target: written by sea-query in the target's dialect,
//! from the neutral schema of the source.

use std::collections::{HashMap, HashSet};

use sea_query::{
    Check, ColumnDef, ColumnType, Expr, ForeignKey, ForeignKeyAction, Index, MysqlQueryBuilder, PostgresQueryBuilder,
    SchemaBuilder, SqliteQueryBuilder, Table,
};

use crate::cloning::connection::quote;
use crate::cloning::expression::Translator;
use crate::cloning::schema::{
    ColumnDefault, ColumnSchema, Family, ForeignKeySchema, IndexPart, IndexSchema, Kind, TableSchema, TypeDefinition,
    UserType,
};

/// Why an index of the source isn't recreated in the target.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum IndexSkipped {
    /// One of its expressions, or its condition, has no safe translation.
    NotPortable,
    /// The target indexes no expression: MariaDB, and MySQL before 8.0.13.
    Expressions,
    /// The target has no partial index: MySQL.
    Partial,
}

/// What a table of the target holds beyond its columns and keys, written in the target's SQL.
#[derive(Clone, Debug, Default)]
pub struct TableExtras {
    /// The expression of each generated column the target computes; the others hold the values of the source.
    pub generated: HashMap<String, String>,
    /// The checks written in the table itself, as SQLite only takes them.
    pub checks: Vec<(String, String)>,
}

/// How the schema of one engine is written into another.
#[derive(Clone, Copy, Debug)]
pub struct Dialects {
    pub source: Family,
    pub target: Family,
    /// MariaDB takes the types of its own a MySQL target hasn't.
    pub target_is_mariadb: bool,
    /// MySQL before 8.0.13 takes no default on a text, a blob or a json, and indexes no expression.
    pub target_takes_text_defaults: bool,
}

impl Dialects {
    pub fn same_family(self) -> bool {
        self.source == self.target
    }

    /// Whether the target indexes an expression: MySQL since 8.0.13, never MariaDB.
    fn target_indexes_expressions(self) -> bool {
        self.target != Family::Mysql || (!self.target_is_mariadb && self.target_takes_text_defaults)
    }

    fn build(self, statement: &impl Buildable) -> String {
        match self.target {
            Family::Mysql => statement.build_with(MysqlQueryBuilder),
            Family::Postgres => statement.build_with(PostgresQueryBuilder),
            Family::Sqlite => statement.build_with(SqliteQueryBuilder),
        }
    }

    /// The type of the column in the target: its own when both engines are of one family, else the closest one.
    pub fn column_type(self, column: &ColumnSchema, keyed: bool) -> String {
        if self.same_family()
            && !column.native.is_empty()
            && (self.target_is_mariadb || !is_mariadb_own(&column.native))
        {
            return column.native.clone();
        }

        let mysql_text = if keyed { "varchar(255)" } else { "longtext" };

        match (self.target, &column.kind) {
            (Family::Mysql, Kind::Boolean) => "tinyint(1)".into(),
            (_, Kind::Boolean) => "boolean".into(),
            (_, Kind::SmallInt) => "smallint".into(),
            (Family::Mysql, Kind::Integer) => "int".into(),
            (_, Kind::Integer) => "integer".into(),
            (_, Kind::BigInt) => "bigint".into(),
            (Family::Mysql, Kind::UnsignedBigInt) => "bigint unsigned".into(),
            // Its keys and the foreign keys to them must share one type: a value past 2^63 is rare enough.
            (_, Kind::UnsignedBigInt) => "bigint".into(),
            // SQLite keeps 15 digits of a number: more stay exact only as a text.
            (Family::Sqlite, Kind::Decimal(Some((precision, _)))) if *precision > 15 => "text".into(),
            (Family::Mysql, Kind::Decimal(None)) => "decimal(65,30)".into(),
            (_, Kind::Decimal(None)) => "numeric".into(),
            (Family::Mysql, Kind::Decimal(Some((precision, scale)))) => format!("decimal({precision},{scale})"),
            (_, Kind::Decimal(Some((precision, scale)))) => format!("numeric({precision},{scale})"),
            (Family::Mysql, Kind::Float) => "float".into(),
            (_, Kind::Float) => "real".into(),
            (Family::Mysql, Kind::Double) => "double".into(),
            (Family::Postgres, Kind::Double) => "double precision".into(),
            (Family::Sqlite, Kind::Double) => "real".into(),
            (Family::Mysql, Kind::Char(Some(length))) if *length <= 255 => format!("char({length})"),
            (Family::Postgres, Kind::Char(Some(length))) => format!("character({length})"),
            (Family::Sqlite, Kind::Char(Some(length))) => format!("char({length})"),
            (Family::Mysql, Kind::Varchar(Some(length))) => format!("varchar({length})"),
            (Family::Postgres, Kind::Varchar(Some(length))) => format!("character varying({length})"),
            (Family::Sqlite, Kind::Varchar(Some(length))) => format!("varchar({length})"),
            (Family::Postgres, Kind::Varchar(None)) => "character varying".into(),
            (Family::Mysql, Kind::Char(_) | Kind::Varchar(_) | Kind::Text | Kind::Other) => mysql_text.into(),
            (_, Kind::Char(_) | Kind::Varchar(_) | Kind::Text | Kind::Other) => "text".into(),
            (Family::Mysql, Kind::Binary) if keyed => "varbinary(255)".into(),
            (Family::Mysql, Kind::Binary) => "longblob".into(),
            (Family::Postgres, Kind::Binary) => "bytea".into(),
            (Family::Sqlite, Kind::Binary) => "blob".into(),
            (_, Kind::Date) => "date".into(),
            (Family::Postgres, Kind::Duration) => "interval".into(),
            (_, Kind::Time | Kind::Duration) => "time".into(),
            (Family::Mysql, Kind::DateTime | Kind::TimestampTz) => "datetime(6)".into(),
            (Family::Postgres, Kind::DateTime) => "timestamp without time zone".into(),
            (Family::Postgres, Kind::TimestampTz) => "timestamp with time zone".into(),
            (Family::Sqlite, Kind::DateTime | Kind::TimestampTz) => "datetime".into(),
            (Family::Mysql, Kind::Json) => "json".into(),
            (Family::Postgres, Kind::Json) => "jsonb".into(),
            (Family::Sqlite, Kind::Json) => "text".into(),
            (Family::Postgres, Kind::Uuid) => "uuid".into(),
            (_, Kind::Uuid) => "char(36)".into(),
            (Family::Mysql, Kind::Geometry) => "geometry".into(),
            (_, Kind::Geometry) => "text".into(),
            (Family::Sqlite, Kind::Bits(_)) => "text".into(),
            (_, Kind::Bits(bits)) => format!("bit({bits})"),
        }
    }

    /// The default of the column in the target; `None` when the target can't hold it. sea-query writes an expression
    /// in parentheses, as MySQL wants it, and a keyword as it is.
    fn default_expression(self, column: &ColumnSchema, target_type: &str) -> Option<Expr> {
        let lower_type = target_type.to_lowercase();
        let mysql_blob =
            ["text", "blob", "json"].iter().any(|name| lower_type.contains(name)) && !lower_type.starts_with("tinyint");

        let sql = match column.default.as_ref()? {
            ColumnDefault::Null => return None,
            ColumnDefault::Bool(value) => match (self.target, value) {
                (Family::Postgres, true) => "true".into(),
                (Family::Postgres, false) => "false".into(),
                (_, true) => "1".into(),
                (_, false) => "0".into(),
            },
            ColumnDefault::Number(number) => number.clone(),
            ColumnDefault::Text(text) => literal(self.target, text),
            ColumnDefault::CurrentTimestamp => match self.target {
                Family::Mysql if !lower_type.starts_with("datetime") && !lower_type.starts_with("timestamp") => {
                    return None;
                }
                Family::Mysql => mysql_now(&lower_type),
                _ => "CURRENT_TIMESTAMP".into(),
            },
            ColumnDefault::Expression(expression) if self.same_family() => {
                let expression = expression.trim();
                let inner = match expression.starts_with('(') && expression.ends_with(')') {
                    true => &expression[1..expression.len() - 1],
                    false => expression,
                };

                return Some(Expr::cust(inner.to_owned()));
            }
            ColumnDefault::Expression(_) => return None,
        };

        // MySQL takes a default on text, blob or json only as an expression, and before 8.0.13 not at all.
        match (
            self.target == Family::Mysql && mysql_blob,
            self.target_takes_text_defaults,
        ) {
            (true, true) => Some(Expr::cust(sql)),
            (true, false) => None,
            (false, _) => Some(Expr::custom_keyword(sql)),
        }
    }

    /// The columns whose default the target can't hold, which their table is made without: a text, a blob or a json
    /// of MySQL before 8.0.13.
    pub fn refused_defaults(self, table: &TableSchema) -> Vec<&str> {
        let keyed = keyed_columns(table);
        let accepting = Dialects {
            target_takes_text_defaults: true,
            ..self
        };

        table
            .stored_columns()
            .filter(|column| {
                let target_type = self.column_type(column, keyed.contains(&column.name));

                !column.auto_increment
                    && accepting.default_expression(column, &target_type).is_some()
                    && self.default_expression(column, &target_type).is_none()
            })
            .map(|column| column.name.as_str())
            .collect()
    }

    fn column_def(
        self,
        column: &ColumnSchema,
        keyed: bool,
        rowid: bool,
        primary: bool,
        generated: Option<&str>,
    ) -> ColumnDef {
        let target_type = match rowid {
            true => "integer".to_owned(),
            false => self.column_type(column, keyed),
        };

        if let (Some(expression), Some(source)) = (generated, &column.generated) {
            // MySQL takes the expression right after the type, before `NOT NULL`. PostgreSQL computes its generated
            // columns as their row is written only.
            let stored = source.stored || self.target == Family::Postgres;
            let mut definition = ColumnDef::new_with_type(
                column.name.clone(),
                ColumnType::custom(format!(
                    "{target_type} GENERATED ALWAYS AS ({expression}) {}",
                    if stored { "STORED" } else { "VIRTUAL" }
                )),
            );

            // MariaDB refuses `NOT NULL` on a generated column, whose value is computed anyway.
            match (column.nullable, self.target) {
                (_, Family::Mysql) => &mut definition,
                (true, _) => definition.null(),
                (false, _) => definition.not_null(),
            };

            return definition;
        }

        let mut definition = ColumnDef::new_with_type(column.name.clone(), ColumnType::custom(target_type.clone()));

        // SQLite lets a key hold null, which no other engine does. A generated column whose values are copied may be
        // left empty, when the anonymisation would make it give away what it hides.
        match (column.nullable || column.generated.is_some()) && !rowid && !primary {
            true => definition.null(),
            false => definition.not_null(),
        };

        if let Some(default) = self
            .default_expression(column, &target_type)
            .filter(|_| !column.auto_increment)
        {
            definition.default(default);
        }

        if column.auto_increment {
            match self.target {
                Family::Mysql => {
                    definition.auto_increment();
                }
                Family::Postgres if is_integer_type(&target_type) => {
                    definition.extra("GENERATED BY DEFAULT AS IDENTITY");
                }
                _ => {}
            }
        }

        if rowid {
            definition.primary_key();
        }

        if column.on_update_current_timestamp && self.target == Family::Mysql {
            definition.extra(format!("ON UPDATE {}", mysql_now(&target_type.to_lowercase())));
        }

        definition
    }

    /// The table, its keys and the given foreign keys, which SQLite only accepts in the table itself, with what the
    /// extras add to it.
    pub fn create_table(self, table: &TableSchema, foreign_keys: &[&ForeignKeySchema], extras: &TableExtras) -> String {
        let keyed = keyed_columns(table);
        let rowid = self.rowid(table);
        let mut statement = Table::create();

        statement.table(table.name.clone());

        for column in &table.columns {
            let is_rowid = rowid.is_some_and(|name| name == column.name);

            statement.col(self.column_def(
                column,
                keyed.contains(&column.name),
                is_rowid,
                table.primary_key.contains(&column.name),
                extras.generated.get(&column.name).map(String::as_str),
            ));
        }

        for (name, expression) in &extras.checks {
            statement.check(Check::named(name.clone(), Expr::cust(expression.clone())));
        }

        if rowid.is_none() && !table.primary_key.is_empty() {
            let mut primary_key = Index::create();

            for column in &table.primary_key {
                primary_key.col(column.clone());
            }

            statement.primary_key(&mut primary_key);
        }

        for key in foreign_keys {
            statement.foreign_key(&mut self.foreign_key(&table.name, key));
        }

        self.build(&statement)
    }

    /// The auto-increment key of a SQLite table: written `integer primary key`, it numbers the rows.
    fn rowid(self, table: &TableSchema) -> Option<&str> {
        let [key] = table.primary_key.as_slice() else {
            return None;
        };

        table
            .column(key)
            .filter(|column| self.target == Family::Sqlite && column.auto_increment && column.kind.is_integer())
            .map(|column| column.name.as_str())
    }

    /// The indexes of the table that the target can make, their names unique in the target where it needs that.
    /// The statements that recreate the indexes of the table, and the name of each one left out with the reason.
    pub fn create_indexes(
        self,
        table: &TableSchema,
        used_names: &mut HashSet<String>,
    ) -> Vec<Result<String, (String, IndexSkipped)>> {
        table
            .indexes
            .iter()
            .filter_map(|index| {
                if self.same_family()
                    && let Some(definition) = &index.definition
                {
                    return Some(Ok(definition.clone()));
                }

                let columns: Vec<_> = index.columns.iter().filter_map(|name| table.column(name)).collect();

                // MySQL can't index a json column, nor a column that doesn't exist in the copy.
                if columns.len() != index.columns.len()
                    || (self.target == Family::Mysql && columns.iter().any(|column| column.kind == Kind::Json))
                {
                    return None;
                }

                // An expression and a condition are written in each engine's own SQL.
                if !index.expressions.is_empty() || index.predicate.is_some() {
                    return Some(
                        self.written_index(table, index, used_names)
                            .map_err(|skipped| (index.name.clone(), skipped)),
                    );
                }

                let mut statement = Index::create();

                statement
                    .name(self.index_name(table, index, used_names))
                    .table(table.name.clone());

                for column in &index.columns {
                    statement.col(column.clone());
                }

                if index.unique {
                    statement.unique();
                }

                Some(Ok(self.build(&statement)))
            })
            .collect()
    }

    /// An index on expressions or with a condition, translated for the target.
    fn written_index(
        self,
        table: &TableSchema,
        index: &IndexSchema,
        used_names: &mut HashSet<String>,
    ) -> Result<String, IndexSkipped> {
        if !index.expressions.is_empty() && !self.target_indexes_expressions() {
            return Err(IndexSkipped::Expressions);
        }

        if index.predicate.is_some() && self.target == Family::Mysql {
            return Err(IndexSkipped::Partial);
        }

        let translator = Translator::new(self.source, self.target);
        let parts = index
            .parts
            .iter()
            .map(|part| match part {
                IndexPart::Column(column) => Ok(quote(self.target, column)),
                IndexPart::Expression(sql) => translator.translate(sql).map(|sql| format!("({sql})")),
            })
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| IndexSkipped::NotPortable)?;
        let condition = match &index.predicate {
            Some(predicate) => format!(
                " where {}",
                translator.translate(predicate).map_err(|_| IndexSkipped::NotPortable)?
            ),
            None => String::new(),
        };

        Ok(format!(
            "create {}index {} on {} ({}){condition}",
            if index.unique { "unique " } else { "" },
            quote(self.target, &self.index_name(table, index, used_names)),
            quote(self.target, &table.name),
            parts.join(", ")
        ))
    }

    /// PostgreSQL and SQLite name indexes once for the whole database, MySQL once per table.
    fn index_name(self, table: &TableSchema, index: &IndexSchema, used_names: &mut HashSet<String>) -> String {
        if self.target == Family::Mysql || used_names.insert(index.name.clone()) {
            return index.name.clone();
        }

        let name = format!("{}_{}", table.name, index.name);

        used_names.insert(name.clone());

        name
    }

    fn foreign_key(self, table: &str, key: &ForeignKeySchema) -> sea_query::ForeignKeyCreateStatement {
        let mut statement = ForeignKey::create();

        statement
            .name(key.name.clone())
            .from_tbl(table.to_owned())
            .to_tbl(key.referenced_table.clone());

        for column in &key.columns {
            statement.from_col(column.clone());
        }

        for column in &key.referenced_columns {
            statement.to_col(column.clone());
        }

        if let Some(action) = key.on_delete.as_deref().and_then(|rule| self.action(rule)) {
            statement.on_delete(action);
        }

        if let Some(action) = key.on_update.as_deref().and_then(|rule| self.action(rule)) {
            statement.on_update(action);
        }

        statement
    }

    /// A foreign key added to a table that exists: MySQL and PostgreSQL only.
    pub fn add_foreign_key(self, table: &str, key: &ForeignKeySchema) -> String {
        self.build(&self.foreign_key(table, key))
    }

    fn action(self, rule: &str) -> Option<ForeignKeyAction> {
        match rule {
            "CASCADE" => Some(ForeignKeyAction::Cascade),
            "SET NULL" => Some(ForeignKeyAction::SetNull),
            "RESTRICT" => Some(ForeignKeyAction::Restrict),
            // InnoDB refuses SET DEFAULT.
            "SET DEFAULT" if self.target != Family::Mysql => Some(ForeignKeyAction::SetDefault),
            _ => None,
        }
    }

    /// A column of the source that a table of the target lacks.
    pub fn add_column(self, table: &TableSchema, column: &ColumnSchema) -> String {
        let keyed = keyed_columns(table).contains(&column.name);
        let mut definition = self.column_def(column, keyed, false, false, None);
        let mut statement = Table::alter();

        // A column added to a table with rows takes no auto-increment: it would number them.
        if column.auto_increment {
            definition =
                ColumnDef::new_with_type(column.name.clone(), ColumnType::custom(self.column_type(column, keyed)));
            definition.null();
        }

        statement.table(table.name.clone()).add_column(&mut definition);

        self.build(&statement)
    }

    /// A check added to a table that exists: MySQL and PostgreSQL only.
    pub fn add_check(self, table: &str, name: &str, expression: &str) -> String {
        format!(
            "alter table {} add constraint {} check ({expression})",
            quote(self.target, table),
            quote(self.target, name)
        )
    }

    /// The check that keeps the values of an enum column among its labels, in an engine that has no such type.
    pub fn enum_check(self, table: &str, column: &ColumnSchema) -> Option<(String, String)> {
        if column.labels.is_empty() || self.same_family() {
            return None;
        }

        let labels: Vec<String> = column.labels.iter().map(|label| literal(self.target, label)).collect();

        Some((
            format!("{table}_{}_enum", column.name),
            format!("{} in ({})", quote(self.target, &column.name), labels.join(", ")),
        ))
    }

    pub fn drop_column(self, table: &str, column: &str) -> String {
        let mut statement = Table::alter();

        statement.table(table.to_owned()).drop_column(column.to_owned());

        self.build(&statement)
    }

    pub fn drop_table(self, table: &str) -> String {
        let mut statement = Table::drop();

        statement.table(table.to_owned()).if_exists();

        self.build(&statement)
    }
}

/// A type MariaDB has and MySQL hasn't: a clone from one into the other writes the closest type instead.
fn is_mariadb_own(native: &str) -> bool {
    ["uuid", "inet4", "inet6"].contains(&native.to_lowercase().as_str())
}

/// A type of a PostgreSQL database, made in another one.
pub fn create_type(user_type: &UserType) -> String {
    let name = quote(Family::Postgres, &user_type.name);

    match &user_type.definition {
        TypeDefinition::Enum { labels } => {
            let labels: Vec<_> = labels.iter().map(|label| literal(Family::Postgres, label)).collect();

            format!("create type {name} as enum ({})", labels.join(", "))
        }
        TypeDefinition::Composite { attributes } => format!("create type {name} as ({})", attributes.join(", ")),
        TypeDefinition::Domain {
            base,
            default,
            not_null,
            constraints,
        } => {
            let mut sql = format!("create domain {name} as {base}");

            if let Some(default) = default {
                sql.push_str(&format!(" default {default}"));
            }

            if *not_null {
                sql.push_str(" not null");
            }

            for (constraint, definition) in constraints {
                sql.push_str(&format!(
                    " constraint {} {definition}",
                    quote(Family::Postgres, constraint)
                ));
            }

            sql
        }
    }
}

/// The columns of a key or an index: MySQL can't index a text without a length, so they become varchar.
fn keyed_columns(table: &TableSchema) -> HashSet<String> {
    table
        .primary_key
        .iter()
        .chain(table.indexes.iter().flat_map(|index| index.columns.iter()))
        .chain(table.foreign_keys.iter().flat_map(|key| key.columns.iter()))
        .cloned()
        .collect()
}

fn is_integer_type(target_type: &str) -> bool {
    let lower = target_type.to_lowercase();

    ["smallint", "integer", "bigint", "int2", "int4", "int8"].contains(&lower.as_str())
}

/// MySQL wants the precision of the column in its current time: `datetime(6)` takes `CURRENT_TIMESTAMP(6)`.
fn mysql_now(lower_type: &str) -> String {
    let precision: String = lower_type
        .split_once('(')
        .map(|(_, rest)| rest.chars().take_while(char::is_ascii_digit).collect())
        .unwrap_or_default();

    match precision.is_empty() || precision == "0" {
        true => "CURRENT_TIMESTAMP".into(),
        false => format!("CURRENT_TIMESTAMP({precision})"),
    }
}

/// A text as an SQL literal of the engine.
pub fn literal(family: Family, text: &str) -> String {
    let escaped = text.replace('\'', "''");

    match family {
        Family::Mysql => format!("'{}'", escaped.replace('\\', "\\\\")),
        _ => format!("'{escaped}'"),
    }
}

/// The statements of sea-query that are written for one dialect.
trait Buildable {
    fn build_with<B: SchemaBuilder>(&self, builder: B) -> String;
}

impl Buildable for sea_query::TableCreateStatement {
    fn build_with<B: SchemaBuilder>(&self, builder: B) -> String {
        self.to_string(builder)
    }
}

impl Buildable for sea_query::TableAlterStatement {
    fn build_with<B: SchemaBuilder>(&self, builder: B) -> String {
        self.to_string(builder)
    }
}

impl Buildable for sea_query::TableDropStatement {
    fn build_with<B: SchemaBuilder>(&self, builder: B) -> String {
        self.to_string(builder)
    }
}

impl Buildable for sea_query::IndexCreateStatement {
    fn build_with<B: SchemaBuilder>(&self, builder: B) -> String {
        self.to_string(builder)
    }
}

impl Buildable for sea_query::ForeignKeyCreateStatement {
    fn build_with<B: SchemaBuilder>(&self, builder: B) -> String {
        self.to_string(builder)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloning::schema::{ForeignKeySchema, IndexSchema};

    fn column(name: &str, kind: Kind, native: &str) -> ColumnSchema {
        ColumnSchema {
            name: name.into(),
            kind,
            native: native.into(),
            nullable: false,
            default: None,
            auto_increment: false,
            on_update_current_timestamp: false,
            generated: None,
            labels: Vec::new(),
        }
    }

    fn users() -> TableSchema {
        TableSchema {
            name: "users".into(),
            columns: vec![
                ColumnSchema {
                    auto_increment: true,
                    ..column("id", Kind::BigInt, "bigint")
                },
                column("email", Kind::Varchar(None), "character varying"),
                ColumnSchema {
                    default: Some(ColumnDefault::Text("it's".into())),
                    ..column("bio", Kind::Text, "text")
                },
                ColumnSchema {
                    default: Some(ColumnDefault::CurrentTimestamp),
                    nullable: true,
                    ..column("created_at", Kind::DateTime, "timestamp without time zone")
                },
            ],
            primary_key: vec!["id".into()],
            indexes: vec![IndexSchema {
                name: "users_email_unique".into(),
                columns: vec!["email".into()],
                expressions: Vec::new(),
                compared_columns: Some(vec!["email".into()]),
                unique: true,
                parts: vec![IndexPart::Column("email".into())],
                predicate: None,
                definition: None,
            }],
            foreign_keys: Vec::new(),
            checks: Vec::new(),
        }
    }

    #[test]
    fn an_index_on_an_expression_is_translated_for_each_engine() {
        let mut table = users();

        table.indexes = vec![IndexSchema {
            name: "users_email_lower".into(),
            columns: vec!["id".into()],
            expressions: vec!["lower(email::text)".into()],
            compared_columns: Some(vec!["id".into(), "email".into()]),
            unique: true,
            parts: vec![
                IndexPart::Column("id".into()),
                IndexPart::Expression("lower(email::text)".into()),
            ],
            predicate: Some("bio::text <> 'none'::text".into()),
            definition: Some("CREATE UNIQUE INDEX users_email_lower ON public.users …".into()),
        }];

        let dialects = |target, target_is_mariadb, target_takes_text_defaults| Dialects {
            source: Family::Postgres,
            target,
            target_is_mariadb,
            target_takes_text_defaults,
        };
        let indexes = |dialects: Dialects, table: &TableSchema| dialects.create_indexes(table, &mut HashSet::new());
        let skipped = |reason| vec![Err(("users_email_lower".to_owned(), reason))];

        assert_eq!(
            indexes(dialects(Family::Sqlite, false, true), &table),
            [Ok(
                "create unique index \"users_email_lower\" on \"users\" (\"id\", (lower(\"email\"))) where \"bio\" <> 'none'"
                    .to_owned()
            )]
        );
        assert_eq!(
            indexes(dialects(Family::Mysql, false, true), &table),
            skipped(IndexSkipped::Partial)
        );

        table.indexes[0].predicate = None;

        assert_eq!(
            indexes(dialects(Family::Mysql, false, true), &table),
            [Ok(
                "create unique index `users_email_lower` on `users` (`id`, (lower(`email`)))".to_owned()
            )]
        );
        assert_eq!(
            indexes(dialects(Family::Mysql, true, true), &table),
            skipped(IndexSkipped::Expressions)
        );
        assert_eq!(
            indexes(dialects(Family::Mysql, false, false), &table),
            skipped(IndexSkipped::Expressions)
        );

        table.indexes[0].parts[1] = IndexPart::Expression("email::text ~ '^a'".into());

        assert_eq!(
            indexes(dialects(Family::Sqlite, false, true), &table),
            skipped(IndexSkipped::NotPortable)
        );
    }

    #[test]
    fn a_postgres_table_is_written_for_mysql() {
        let dialects = Dialects {
            source: Family::Postgres,
            target: Family::Mysql,
            target_is_mariadb: false,
            target_takes_text_defaults: true,
        };

        assert_eq!(
            dialects.create_table(&users(), &[], &TableExtras::default()),
            "CREATE TABLE `users` ( `id` bigint NOT NULL AUTO_INCREMENT, `email` varchar(255) NOT NULL, \
             `bio` longtext NOT NULL DEFAULT ('it''s'), `created_at` datetime(6) NULL DEFAULT CURRENT_TIMESTAMP(6), \
             PRIMARY KEY (`id`) )"
        );
        assert_eq!(
            dialects.create_indexes(&users(), &mut HashSet::new()),
            [Ok(
                "CREATE UNIQUE INDEX `users_email_unique` ON `users` (`email`)".to_owned()
            )]
        );
    }

    #[test]
    fn a_sqlite_key_numbers_its_rows() {
        let dialects = Dialects {
            source: Family::Postgres,
            target: Family::Sqlite,
            target_is_mariadb: false,
            target_takes_text_defaults: true,
        };
        let key = ForeignKeySchema {
            name: "posts_user_id_fkey".into(),
            columns: vec!["user_id".into()],
            referenced_table: "users".into(),
            referenced_columns: vec!["id".into()],
            on_update: None,
            on_delete: Some("CASCADE".into()),
        };
        let posts = TableSchema {
            name: "posts".into(),
            columns: vec![
                ColumnSchema {
                    auto_increment: true,
                    ..column("id", Kind::BigInt, "bigint")
                },
                column("user_id", Kind::BigInt, "bigint"),
            ],
            primary_key: vec!["id".into()],
            indexes: Vec::new(),
            foreign_keys: vec![key.clone()],
            checks: Vec::new(),
        };

        assert_eq!(
            dialects.create_table(&posts, &[&key], &TableExtras::default()),
            "CREATE TABLE \"posts\" ( \"id\" integer NOT NULL PRIMARY KEY, \"user_id\" bigint NOT NULL, \
             FOREIGN KEY (\"user_id\") REFERENCES \"users\" (\"id\") ON DELETE CASCADE )"
        );
    }

    #[test]
    fn a_generated_column_and_a_check_are_written_in_a_sqlite_table() {
        let dialects = Dialects {
            source: Family::Mysql,
            target: Family::Sqlite,
            target_is_mariadb: false,
            target_takes_text_defaults: true,
        };
        let table = TableSchema {
            name: "orders".into(),
            columns: vec![
                column("quantity", Kind::Integer, "int"),
                ColumnSchema {
                    generated: Some(crate::cloning::schema::Generated {
                        expression: "(`quantity` * 2)".into(),
                        stored: false,
                    }),
                    ..column("double", Kind::BigInt, "bigint")
                },
            ],
            primary_key: Vec::new(),
            indexes: Vec::new(),
            foreign_keys: Vec::new(),
            checks: Vec::new(),
        };
        let extras = TableExtras {
            generated: [("double".to_owned(), "(\"quantity\" * 2)".to_owned())].into(),
            checks: vec![("orders_quantity_check".into(), "\"quantity\" > 0".into())],
        };

        assert_eq!(
            dialects.create_table(&table, &[], &extras),
            "CREATE TABLE \"orders\" ( \"quantity\" integer NOT NULL, \
             \"double\" bigint GENERATED ALWAYS AS ((\"quantity\" * 2)) VIRTUAL NOT NULL, \
             CONSTRAINT \"orders_quantity_check\" CHECK (\"quantity\" > 0) )"
        );
        // Without its expression, it holds the values of the source, and may be left empty.
        assert_eq!(
            dialects.create_table(&table, &[], &TableExtras::default()),
            "CREATE TABLE \"orders\" ( \"quantity\" integer NOT NULL, \"double\" bigint NULL )"
        );
    }

    #[test]
    fn a_mysql_key_becomes_an_identity_in_postgres() {
        let dialects = Dialects {
            source: Family::Mysql,
            target: Family::Postgres,
            target_is_mariadb: false,
            target_takes_text_defaults: true,
        };
        let table = TableSchema {
            name: "tags".into(),
            columns: vec![
                ColumnSchema {
                    auto_increment: true,
                    ..column("id", Kind::UnsignedBigInt, "bigint unsigned")
                },
                ColumnSchema {
                    default: Some(ColumnDefault::Bool(true)),
                    ..column("visible", Kind::Boolean, "tinyint(1)")
                },
            ],
            primary_key: vec!["id".into()],
            indexes: Vec::new(),
            foreign_keys: Vec::new(),
            checks: Vec::new(),
        };

        assert_eq!(
            dialects.create_table(&table, &[], &TableExtras::default()),
            "CREATE TABLE \"tags\" ( \"id\" bigint NOT NULL GENERATED BY DEFAULT AS IDENTITY, \
             \"visible\" boolean NOT NULL DEFAULT true, PRIMARY KEY (\"id\") )"
        );
    }
}
