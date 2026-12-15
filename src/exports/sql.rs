//! The SQL dump of tables, for the engine they come from: their definitions, then their rows in batches of INSERT, then
//! what loads faster once the rows are in (indexes, checks, foreign keys of PostgreSQL).

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use laravel::db::sqlx;
use laravel::stream::TryStreamExt;
use tokio::io::{AsyncWriteExt, BufWriter};

use crate::cloning::connection::{Database, quote};
use crate::cloning::copy::{Value, copy_read, decode};
use crate::cloning::ddl::{self, Dialects, TableExtras, literal};
use crate::cloning::expression::Translator;
use crate::cloning::schema::{DatabaseSchema, Family, TableSchema};
use crate::exports::{CHUNK_ROWS, ExportError, Selected};

/// The size past which an INSERT is written before it reaches its rows, under the packets a server takes.
const MAX_STATEMENT_BYTES: usize = 1024 * 1024;

/// A file of the export, written through a buffer.
pub(super) struct Output {
    file: BufWriter<tokio::fs::File>,
    path: PathBuf,
}

impl Output {
    pub(super) async fn create(path: &Path) -> Result<Self, ExportError> {
        let file = tokio::fs::File::create(path)
            .await
            .map_err(|_| ExportError::File(path.to_owned()))?;

        Ok(Self {
            file: BufWriter::new(file),
            path: path.to_owned(),
        })
    }

    pub(super) async fn write(&mut self, text: &str) -> Result<(), ExportError> {
        self.file
            .write_all(text.as_bytes())
            .await
            .map_err(|_| ExportError::File(self.path.clone()))
    }

    pub(super) async fn finish(mut self) -> Result<(), ExportError> {
        self.file.flush().await.map_err(|_| ExportError::File(self.path))
    }
}

/// Write the dump of the tables: with `rows`, the rows of those whose data is exported; without, the schema alone.
pub(super) async fn write(
    database: &mut Database,
    schema: &DatabaseSchema,
    selected: &[Selected<'_>],
    path: &Path,
    header: &str,
    rows: bool,
) -> Result<(), ExportError> {
    let family = database.family();
    let mut output = Output::create(path).await?;
    let defined: Vec<&TableSchema> = selected
        .iter()
        .filter(|table| table.parts.schema)
        .map(|table| table.table)
        .collect();
    let mut after_rows = Vec::new();
    let mut index_names = HashSet::new();

    output.write(header).await?;
    output.write(preamble(family)).await?;

    if family == Family::Postgres && !defined.is_empty() {
        for user_type in &schema.types {
            output.write(&format!("{};\n", ddl::create_type(user_type))).await?;
        }

        if !schema.types.is_empty() {
            output.write("\n").await?;
        }
    }

    for table in &defined {
        let definition = definition(database, table, &mut index_names).await?;

        output.write(&format!("{};\n\n", definition.create)).await?;
        after_rows.extend(definition.after_rows);
    }

    if rows {
        for table in selected.iter().filter(|table| table.parts.data) {
            insert_rows(database, table.table, &mut output).await?;

            if family == Family::Postgres {
                after_rows.extend(follow_sequences(table.table));
            }
        }
    }

    if family == Family::Postgres {
        let names: HashSet<&str> = defined.iter().map(|table| table.name.as_str()).collect();
        let dialects = same_family(Family::Postgres);

        for table in &defined {
            // A foreign key to a table left out of the export would stop the dump where that table doesn't exist.
            for key in table
                .foreign_keys
                .iter()
                .filter(|key| names.contains(key.referenced_table.as_str()))
            {
                after_rows.push(dialects.add_foreign_key(&table.name, key));
            }
        }
    }

    if !after_rows.is_empty() {
        output.write("\n").await?;

        for statement in &after_rows {
            output.write(&format!("{statement};\n")).await?;
        }
    }

    output.write(postamble(family)).await?;
    output.finish().await
}

fn same_family(family: Family) -> Dialects {
    Dialects {
        source: family,
        target: family,
        target_is_mariadb: true,
        target_takes_text_defaults: true,
    }
}

/// The settings a dump starts with: dates in UTC as they were read, and foreign keys unchecked while the tables of a
/// cycle are made. SQLite loads its rows far faster in a single transaction.
fn preamble(family: Family) -> &'static str {
    match family {
        Family::Mysql => "SET FOREIGN_KEY_CHECKS = 0;\nSET time_zone = '+00:00';\n\n",
        Family::Postgres => "SET TIME ZONE 'UTC';\n\n",
        Family::Sqlite => "PRAGMA foreign_keys = OFF;\nBEGIN TRANSACTION;\n\n",
    }
}

fn postamble(family: Family) -> &'static str {
    match family {
        Family::Mysql => "\nSET FOREIGN_KEY_CHECKS = 1;\n",
        Family::Postgres => "",
        Family::Sqlite => "\nCOMMIT;\nPRAGMA foreign_keys = ON;\n",
    }
}

/// The statement that makes a table, and those that complete it once its rows are in.
pub(super) struct Definition {
    pub create: String,
    pub after_rows: Vec<String>,
}

/// A table of MySQL or SQLite is made by its own statements, which keep all it holds (generated columns, checks,
/// collations, foreign keys). A table of PostgreSQL, which has no such statement, is written from its schema.
pub(super) async fn definition(
    database: &mut Database,
    table: &TableSchema,
    index_names: &mut HashSet<String>,
) -> Result<Definition, ExportError> {
    match database {
        Database::Mysql { connection, .. } => {
            let sql = sqlx::AssertSqlSafe(format!("show create table {}", quote(Family::Mysql, &table.name)));
            let (_, create): (String, String) = sqlx::query_as(sql).fetch_one(&mut *connection).await?;

            Ok(Definition {
                create: if_not_exists(&create),
                after_rows: Vec::new(),
            })
        }
        Database::Sqlite(connection) => {
            let statements: Vec<String> = sqlx::query_scalar(
                "select sql from sqlite_schema where tbl_name = ? and type in ('table', 'index') \
                 and sql is not null order by type = 'index'",
            )
            .bind(&table.name)
            .fetch_all(&mut *connection)
            .await?;
            let mut statements = statements.iter().map(|statement| if_not_exists(statement));

            Ok(Definition {
                create: statements.next().unwrap_or_default(),
                after_rows: statements.collect(),
            })
        }
        Database::Postgres(_) => Ok(postgres_definition(table, index_names)),
    }
}

fn postgres_definition(table: &TableSchema, index_names: &mut HashSet<String>) -> Definition {
    let dialects = same_family(Family::Postgres);
    let translator = Translator::new(Family::Postgres, Family::Postgres);
    let mut extras = TableExtras::default();

    for column in &table.columns {
        if let Some(expression) = column
            .generated
            .as_ref()
            .and_then(|generated| translator.translate(&generated.expression).ok())
        {
            extras.generated.insert(column.name.clone(), expression);
        }
    }

    let mut after_rows: Vec<String> = dialects
        .create_indexes(table, index_names)
        .iter()
        .filter_map(|index| index.as_deref().ok())
        .map(if_not_exists)
        .collect();

    after_rows.extend(
        table
            .checks
            .iter()
            .map(|check| dialects.add_check(&table.name, &check.name, &check.expression)),
    );

    Definition {
        create: if_not_exists(&dialects.create_table(table, &[], &extras)),
        after_rows,
    }
}

/// The statement made with `IF NOT EXISTS`, so that a dump loaded into a database that has some of its tables goes on.
fn if_not_exists(statement: &str) -> String {
    let statement = statement.trim().trim_end_matches(';');

    for prefix in ["CREATE TABLE ", "CREATE UNIQUE INDEX ", "CREATE INDEX "] {
        let starts = statement
            .get(..prefix.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(prefix));
        let already = statement
            .get(prefix.len()..prefix.len() + 14)
            .is_some_and(|next| next.eq_ignore_ascii_case("IF NOT EXISTS "));

        if starts && !already {
            return format!("{prefix}IF NOT EXISTS {}", &statement[prefix.len()..]);
        }
    }

    statement.to_owned()
}

/// The sequences of the auto-increment columns of a PostgreSQL table, set after its rows.
fn follow_sequences(table: &TableSchema) -> Vec<String> {
    let name = quote(Family::Postgres, &table.name);

    table
        .columns
        .iter()
        .filter(|column| column.auto_increment)
        .map(|column| {
            format!(
                "SELECT setval(pg_get_serial_sequence({}, {}), coalesce(max({}), 0) + 1, false) FROM {name}",
                literal(Family::Postgres, &name),
                literal(Family::Postgres, &column.name),
                quote(Family::Postgres, &column.name),
            )
        })
        .collect()
}

/// Write the rows of the table as INSERT statements, sorted on its primary key, with the columns it stores: a generated
/// column is computed again where the dump is loaded.
async fn insert_rows(database: &mut Database, table: &TableSchema, output: &mut Output) -> Result<(), ExportError> {
    let family = database.family();
    let columns: Vec<_> = table.stored_columns().collect();

    if columns.is_empty() {
        return Ok(());
    }

    let (expressions, reads): (Vec<String>, Vec<_>) =
        columns.iter().map(|column| copy_read(family, family, column)).unzip();
    let select = sqlx::AssertSqlSafe(format!(
        "select {} from {}{}",
        expressions.join(", "),
        quote(family, &table.name),
        order_by(family, table),
    ));
    let names: Vec<String> = columns.iter().map(|column| quote(family, &column.name)).collect();
    let insert = format!(
        "INSERT INTO {} ({}) VALUES\n",
        quote(family, &table.name),
        names.join(", ")
    );
    let mut tuples: Vec<String> = Vec::with_capacity(CHUNK_ROWS);
    let mut size = 0;

    macro_rules! stream {
        ($connection:expr) => {{
            let mut rows = sqlx::query(select).fetch($connection);

            while let Some(row) = rows.try_next().await? {
                let mut tuple = String::from("(");

                for (index, read) in reads.iter().enumerate() {
                    if index > 0 {
                        tuple.push_str(", ");
                    }

                    tuple.push_str(&sql_literal(family, &decode(&row, index, *read)?));
                }

                tuple.push(')');
                size += tuple.len();
                tuples.push(tuple);

                if tuples.len() == CHUNK_ROWS || size >= MAX_STATEMENT_BYTES {
                    output.write(&format!("{insert}{};\n", tuples.join(",\n"))).await?;
                    tuples.clear();
                    size = 0;
                }
            }
        }};
    }

    match database {
        Database::Mysql { connection, .. } => stream!(&mut *connection),
        Database::Postgres(connection) => stream!(&mut *connection),
        Database::Sqlite(connection) => stream!(&mut *connection),
    }

    if !tuples.is_empty() {
        output.write(&format!("{insert}{};\n", tuples.join(",\n"))).await?;
    }

    Ok(())
}

/// The rows sorted on the primary key, so that two exports of the same rows are the same file.
pub(super) fn order_by(family: Family, table: &TableSchema) -> String {
    match table.primary_key.is_empty() {
        true => String::new(),
        false => {
            let columns: Vec<String> = table.primary_key.iter().map(|column| quote(family, column)).collect();

            format!(" order by {}", columns.join(", "))
        }
    }
}

/// A value as an SQL literal of the engine it was read from.
fn sql_literal(family: Family, value: &Value) -> String {
    match value {
        Value::Null => "NULL".to_owned(),
        Value::Bool(value) => match (family, value) {
            (Family::Postgres, true) => "TRUE".to_owned(),
            (Family::Postgres, false) => "FALSE".to_owned(),
            (_, true) => "1".to_owned(),
            (_, false) => "0".to_owned(),
        },
        Value::Int(value) => value.to_string(),
        Value::Float(value) if value.is_finite() => value.to_string(),
        // Only SQLite gives its reals as floats: it reads an infinity back from a number too large to hold.
        Value::Float(value) if value.is_infinite() => match value.is_sign_positive() {
            true => "9e999".to_owned(),
            false => "-9e999".to_owned(),
        },
        Value::Float(_) => "NULL".to_owned(),
        Value::Text(text) => literal(family, text),
        Value::Bytes(bytes) => {
            let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();

            match family {
                Family::Postgres => format!("'\\x{hex}'::bytea"),
                _ => format!("X'{hex}'"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn definitions_are_made_only_when_missing() {
        assert_eq!(
            if_not_exists("CREATE TABLE `users` (id int);"),
            "CREATE TABLE IF NOT EXISTS `users` (id int)"
        );
        assert_eq!(
            if_not_exists("CREATE UNIQUE INDEX users_email ON users (email)"),
            "CREATE UNIQUE INDEX IF NOT EXISTS users_email ON users (email)"
        );
        assert_eq!(
            if_not_exists("CREATE TABLE IF NOT EXISTS users (id int)"),
            "CREATE TABLE IF NOT EXISTS users (id int)"
        );
    }

    #[test]
    fn values_are_literals_of_their_engine() {
        assert_eq!(sql_literal(Family::Postgres, &Value::Bool(true)), "TRUE");
        assert_eq!(sql_literal(Family::Mysql, &Value::Bool(false)), "0");
        assert_eq!(
            sql_literal(Family::Mysql, &Value::Text("it's a \\".into())),
            "'it''s a \\\\'"
        );
        assert_eq!(sql_literal(Family::Sqlite, &Value::Bytes(vec![0, 255])), "X'00ff'");
        assert_eq!(sql_literal(Family::Postgres, &Value::Bytes(vec![1])), "'\\x01'::bytea");
        assert_eq!(sql_literal(Family::Sqlite, &Value::Float(f64::INFINITY)), "9e999");
        assert_eq!(sql_literal(Family::Sqlite, &Value::Float(1.5)), "1.5");
    }
}
