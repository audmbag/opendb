//! The schema of a database as the cloning reads it: one grouped query per kind of object and engine, rather than
//! several queries per table, so that a remote database answers quickly.

use std::collections::{BTreeMap, HashMap, HashSet};

use laravel::db::sqlx::{self, Row};

use crate::cloning::connection::Database;
use crate::cloning::expression::{self, Spanned, Token};
use crate::models::Driver;

/// The family of engines whose native types and expressions may be written as they are read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Family {
    Mysql,
    Postgres,
    Sqlite,
}

impl Family {
    pub fn of(driver: Driver) -> Self {
        match driver {
            Driver::Mysql | Driver::Mariadb => Self::Mysql,
            Driver::Pgsql => Self::Postgres,
            Driver::Sqlite => Self::Sqlite,
        }
    }
}

/// What a column holds, whatever the engine: how it is read, converted and declared in another engine.
#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Boolean,
    SmallInt,
    Integer,
    BigInt,
    /// A MySQL `bigint unsigned`, whose values may not fit in a signed 64-bit integer.
    UnsignedBigInt,
    Decimal(Option<(u32, u32)>),
    Float,
    Double,
    Char(Option<u32>),
    Varchar(Option<u32>),
    Text,
    Binary,
    Date,
    Time,
    /// A MySQL time that holds durations, negative or of a day or more: an interval in PostgreSQL.
    Duration,
    DateTime,
    TimestampTz,
    Json,
    Uuid,
    /// A MySQL spatial value: copied as its own bytes into MySQL, as WKT text into another engine.
    Geometry,
    /// A MySQL `bit(n)` wider than one bit: copied as its own bytes into MySQL, as its binary digits into another engine.
    Bits(u32),
    /// A type of the source engine alone, such as an enum or an array: copied as text into another engine.
    Other,
}

impl Kind {
    pub fn is_integer(&self) -> bool {
        matches!(
            self,
            Self::SmallInt | Self::Integer | Self::BigInt | Self::UnsignedBigInt
        )
    }
}

/// The default value of a column, in a form another engine can write.
#[derive(Clone, Debug, PartialEq)]
pub enum ColumnDefault {
    Null,
    /// A text value, unquoted.
    Text(String),
    /// A number, as written in SQL.
    Number(String),
    Bool(bool),
    CurrentTimestamp,
    /// An expression of the source engine, only written into the same family.
    Expression(String),
}

#[derive(Clone, Debug)]
pub struct ColumnSchema {
    pub name: String,
    pub kind: Kind,
    /// The type as the source engine declares it, written as is into the same family.
    pub native: String,
    pub nullable: bool,
    pub default: Option<ColumnDefault>,
    pub auto_increment: bool,
    /// A MySQL column that takes the current time on each update of its row.
    pub on_update_current_timestamp: bool,
    /// A generated column is computed by the database from the other columns of its row.
    pub generated: Option<Generated>,
    /// The labels of an enum type, which another engine checks with a constraint.
    pub labels: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Generated {
    /// The expression in the source's own SQL.
    pub expression: String,
    /// Computed when its row is written, rather than when it is read.
    pub stored: bool,
}

/// A check constraint, its expression in the source's own SQL.
#[derive(Clone, Debug)]
pub struct CheckSchema {
    pub name: String,
    pub expression: String,
}

#[derive(Clone, Debug)]
pub struct ViewSchema {
    pub name: String,
    /// The names it gives its columns, when its query doesn't.
    pub columns: Vec<String>,
    /// Its query, in the source's own SQL.
    pub query: String,
    /// A PostgreSQL view that keeps the rows of its query.
    pub materialized: bool,
}

/// A trigger, only recreated in an engine of its family: each engine writes them in its own language.
#[derive(Clone, Debug)]
pub struct TriggerSchema {
    pub name: String,
    pub table: String,
    /// The statements that make it, with the function it runs in PostgreSQL.
    pub statements: Vec<String>,
    /// MySQL's SQL mode, which the trigger keeps from its creation.
    pub sql_mode: Option<String>,
}

#[derive(Clone, Debug)]
pub struct IndexSchema {
    pub name: String,
    /// The columns it holds as they are.
    pub columns: Vec<String>,
    /// The expressions it holds, such as `lower(email)`, in the source's own SQL.
    pub expressions: Vec<String>,
    /// The stored columns whose values it compares: its columns, those its expressions read, and those its generated
    /// columns are computed from. None when one of its expressions can't be read.
    pub compared_columns: Option<Vec<String>>,
    pub unique: bool,
    /// Its columns and expressions in their order, which recreate it in another family.
    pub parts: Vec<IndexPart>,
    /// The condition of a partial index, in the source's own SQL.
    pub predicate: Option<String>,
    /// The statement that recreates the index in the same family, for those whose columns don't say it all, such as
    /// an index on an expression or a partial one.
    pub definition: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum IndexPart {
    Column(String),
    /// An expression in the source's own SQL; empty while it is still to be read.
    Expression(String),
}

#[derive(Clone, Debug)]
pub struct ForeignKeySchema {
    pub name: String,
    pub columns: Vec<String>,
    pub referenced_table: String,
    pub referenced_columns: Vec<String>,
    pub on_update: Option<String>,
    pub on_delete: Option<String>,
}

#[derive(Clone, Debug)]
pub struct TableSchema {
    pub name: String,
    pub columns: Vec<ColumnSchema>,
    pub primary_key: Vec<String>,
    pub indexes: Vec<IndexSchema>,
    pub foreign_keys: Vec<ForeignKeySchema>,
    pub checks: Vec<CheckSchema>,
}

impl TableSchema {
    fn new(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            columns: Vec::new(),
            primary_key: Vec::new(),
            indexes: Vec::new(),
            foreign_keys: Vec::new(),
            checks: Vec::new(),
        }
    }

    pub fn column(&self, name: &str) -> Option<&ColumnSchema> {
        self.columns.iter().find(|column| column.name == name)
    }

    /// The columns that hold data of their own, in their order.
    pub fn stored_columns(&self) -> impl Iterator<Item = &ColumnSchema> {
        self.columns.iter().filter(|column| column.generated.is_none())
    }
}

/// A type a PostgreSQL database defines, recreated in another PostgreSQL database before its tables.
#[derive(Clone, Debug)]
pub struct UserType {
    pub name: String,
    pub definition: TypeDefinition,
}

#[derive(Clone, Debug)]
pub enum TypeDefinition {
    Enum {
        labels: Vec<String>,
    },
    /// Its attributes, as `name type` in PostgreSQL's SQL.
    Composite {
        attributes: Vec<String>,
    },
    Domain {
        base: String,
        default: Option<String>,
        not_null: bool,
        /// The name and the definition of each of its constraints.
        constraints: Vec<(String, String)>,
    },
}

#[derive(Clone, Debug, Default)]
pub struct DatabaseSchema {
    pub tables: Vec<TableSchema>,
    /// The types of a PostgreSQL database, in the order they were made: each after those it uses.
    pub types: Vec<UserType>,
    pub views: Vec<ViewSchema>,
    pub triggers: Vec<TriggerSchema>,
}

impl DatabaseSchema {
    pub fn table(&self, name: &str) -> Option<&TableSchema> {
        self.tables.iter().find(|table| table.name == name)
    }

    /// Read the tables of the database, with their columns, keys and indexes.
    pub async fn read(database: &mut Database) -> Result<Self, sqlx::Error> {
        match database {
            Database::Mysql {
                connection, mariadb, ..
            } => read_mysql(connection, *mariadb).await,
            Database::Postgres(connection) => read_postgres(connection).await,
            Database::Sqlite(connection) => read_sqlite(connection).await,
        }
    }
}

/// The stored columns whose values an index compares, in the order it names them; none when one of the expressions it
/// depends on can't be read.
fn compared_columns(table: &TableSchema, index: &IndexSchema, family: Family) -> Option<Vec<String>> {
    let mut names: Vec<String> = index.columns.clone();

    for expression in &index.expressions {
        names.extend(expression::names(expression, family).ok()?);
    }

    let mut compared: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut position = 0;

    while let Some(name) = names.get(position).cloned() {
        position += 1;

        // An unquoted name is folded by the engine: an expression may name a column otherwise than it is spelled.
        let Some(column) = table.column(&name).or_else(|| {
            table
                .columns
                .iter()
                .find(|column| column.name.eq_ignore_ascii_case(&name))
        }) else {
            continue;
        };

        if !seen.insert(column.name.clone()) {
            continue;
        }

        match &column.generated {
            Some(generated) => names.extend(expression::names(&generated.expression, family).ok()?),
            None => compared.push(column.name.clone()),
        }
    }

    Some(compared)
}

/// The tables in name order, each built once its rows are read.
#[derive(Default)]
struct Tables(BTreeMap<String, TableSchema>);

impl Tables {
    fn get(&mut self, name: &str) -> &mut TableSchema {
        self.0.entry(name.to_owned()).or_insert_with(|| TableSchema::new(name))
    }

    fn existing(&mut self, name: &str) -> Option<&mut TableSchema> {
        self.0.get_mut(name)
    }

    fn into_schema(self, types: Vec<UserType>, family: Family) -> DatabaseSchema {
        let mut tables: Vec<TableSchema> = self.0.into_values().collect();

        for column in tables.iter_mut().flat_map(|table| table.columns.iter_mut()) {
            column.default = column.default.take().map(|default| fit_default(default, &column.kind));
        }

        for table in &mut tables {
            let compared: Vec<Option<Vec<String>>> = table
                .indexes
                .iter()
                .map(|index| compared_columns(table, index, family))
                .collect();

            for (index, compared) in table.indexes.iter_mut().zip(compared) {
                index.compared_columns = compared;
            }
        }

        DatabaseSchema {
            tables,
            types,
            views: Vec::new(),
            triggers: Vec::new(),
        }
    }
}

async fn read_mysql(connection: &mut sqlx::MySqlConnection, mariadb: bool) -> Result<DatabaseSchema, sqlx::Error> {
    let mut tables = Tables::default();

    let columns = sqlx::query(
        "select cast(c.table_name as char), cast(c.column_name as char), cast(c.column_type as char), \
         cast(c.is_nullable as char), cast(c.column_default as char), cast(c.extra as char), \
         cast(c.column_key as char), cast(c.generation_expression as char) \
         from information_schema.columns c join information_schema.tables t \
         on t.table_schema = c.table_schema and t.table_name = c.table_name \
         where c.table_schema = database() and t.table_type = 'BASE TABLE' \
         order by c.table_name, c.ordinal_position",
    )
    .fetch_all(&mut *connection)
    .await?;

    for row in columns {
        let table: String = row.try_get(0)?;
        let native: String = row.try_get(2)?;
        let extra: String = row.try_get::<Option<String>, _>(5)?.unwrap_or_default().to_lowercase();
        let raw_default: Option<String> = row.try_get(4)?;
        let kind = mysql_kind(&native);
        let default = match mariadb {
            true => raw_default.as_deref().and_then(|value| mariadb_default(value, &kind)),
            false => raw_default.map(|value| mysql_default(value, &kind, extra.contains("default_generated"))),
        };

        let expression: Option<String> = row.try_get(7)?;
        let generated = (extra.contains("generated") && !extra.contains("default_generated")).then(|| Generated {
            expression: mysql_expression(expression.unwrap_or_default(), mariadb),
            stored: extra.contains("stored"),
        });

        tables.get(&table).columns.push(ColumnSchema {
            name: row.try_get(1)?,
            labels: expression::mysql_enum_labels(&native),
            kind,
            native,
            nullable: row.try_get::<String, _>(3)? == "YES",
            default: default.filter(|_| generated.is_none()),
            auto_increment: extra.contains("auto_increment"),
            on_update_current_timestamp: extra.contains("on update current_timestamp"),
            generated,
        });
    }

    let indexes = sqlx::query(
        "select cast(table_name as char), cast(index_name as char), cast(non_unique as signed), \
         cast(column_name as char) \
         from information_schema.statistics where table_schema = database() \
         order by table_name, index_name, seq_in_index",
    )
    .fetch_all(&mut *connection)
    .await?;

    let mut functional = HashSet::new();

    for row in indexes {
        let table: String = row.try_get(0)?;
        let name: String = row.try_get(1)?;
        let column: Option<String> = row.try_get(3)?;
        let Some(schema) = tables.existing(&table) else {
            continue;
        };

        if let (Some(column), "PRIMARY") = (&column, name.as_str()) {
            schema.primary_key.push(column.clone());
            continue;
        }

        if column.is_none() {
            functional.insert((table.clone(), name.clone()));
        }

        let part = match &column {
            Some(column) => IndexPart::Column(column.clone()),
            None => IndexPart::Expression(String::new()),
        };

        match schema.indexes.iter_mut().find(|index| index.name == name) {
            Some(index) => {
                index.columns.extend(column);
                index.parts.push(part);
            }
            None => schema.indexes.push(IndexSchema {
                name,
                columns: column.into_iter().collect(),
                expressions: Vec::new(),
                compared_columns: None,
                unique: row.try_get::<i64, _>(2)? == 0,
                parts: vec![part],
                predicate: None,
                definition: None,
            }),
        }
    }

    if !functional.is_empty() {
        read_mysql_index_expressions(connection, &mut tables, &functional).await;
    }

    // An index on an expression that couldn't be read is left out: its columns alone would make another index.
    for (table, name) in functional {
        if let Some(schema) = tables.existing(&table) {
            schema
                .indexes
                .retain(|index| index.name != name || !index.expressions.is_empty());
        }
    }

    let foreign_keys = sqlx::query(
        "select cast(k.table_name as char), cast(k.constraint_name as char), cast(k.column_name as char), \
         cast(k.referenced_table_name as char), cast(k.referenced_column_name as char), \
         cast(r.update_rule as char), cast(r.delete_rule as char) \
         from information_schema.key_column_usage k join information_schema.referential_constraints r \
         on r.constraint_schema = k.constraint_schema and r.constraint_name = k.constraint_name \
         and r.table_name = k.table_name \
         where k.table_schema = database() and k.referenced_table_name is not null \
         order by k.table_name, k.constraint_name, k.ordinal_position",
    )
    .fetch_all(&mut *connection)
    .await?;

    for row in foreign_keys {
        let table: String = row.try_get(0)?;

        if let Some(schema) = tables.existing(&table) {
            push_foreign_key(
                schema,
                row.try_get(1)?,
                row.try_get(2)?,
                row.try_get(3)?,
                row.try_get(4)?,
                row.try_get(5)?,
                row.try_get(6)?,
            );
        }
    }

    read_mysql_checks(connection, &mut tables, mariadb).await;

    let database: String = sqlx::query_scalar("select cast(database() as char)")
        .fetch_one(&mut *connection)
        .await?;
    let qualifier = format!("`{}`.", database.replace('`', "``"));
    let views = sqlx::query(
        "select cast(table_name as char), cast(view_definition as char) from information_schema.views \
         where table_schema = database() order by table_name",
    )
    .fetch_all(&mut *connection)
    .await?
    .into_iter()
    .map(|row| {
        Ok(ViewSchema {
            name: row.try_get(0)?,
            columns: Vec::new(),
            // MySQL names the database of each table, which the copy has another name for.
            query: row
                .try_get::<Option<String>, _>(1)?
                .unwrap_or_default()
                .replace(&qualifier, ""),
            materialized: false,
        })
    })
    .collect::<Result<_, sqlx::Error>>()?;
    let triggers = sqlx::query(
        "select cast(trigger_name as char), cast(event_object_table as char), cast(action_timing as char), \
         cast(event_manipulation as char), cast(action_statement as char), cast(sql_mode as char) \
         from information_schema.triggers where trigger_schema = database() \
         order by event_object_table, action_timing, event_manipulation, action_order",
    )
    .fetch_all(&mut *connection)
    .await?
    .into_iter()
    .map(|row| {
        let name: String = row.try_get(0)?;
        let table: String = row.try_get(1)?;
        let statement = format!(
            "create trigger {} {} {} on {} for each row {}",
            crate::cloning::connection::quote(Family::Mysql, &name),
            row.try_get::<String, _>(2)?,
            row.try_get::<String, _>(3)?,
            crate::cloning::connection::quote(Family::Mysql, &table),
            row.try_get::<String, _>(4)?
        );

        Ok(TriggerSchema {
            name,
            table,
            statements: vec![statement],
            sql_mode: row.try_get(5)?,
        })
    })
    .collect::<Result<_, sqlx::Error>>()?;

    let mut schema = tables.into_schema(Vec::new(), Family::Mysql);

    schema.views = views;
    schema.triggers = triggers;

    Ok(schema)
}

/// The expressions of the indexes that hold some, which MySQL lists since 8.0.13.
async fn read_mysql_index_expressions(
    connection: &mut sqlx::MySqlConnection,
    tables: &mut Tables,
    functional: &HashSet<(String, String)>,
) {
    let Ok(rows) = sqlx::query(
        "select cast(table_name as char), cast(index_name as char), cast(expression as char) \
         from information_schema.statistics where table_schema = database() and expression is not null \
         order by table_name, index_name, seq_in_index",
    )
    .fetch_all(&mut *connection)
    .await
    else {
        return;
    };

    for row in rows {
        let (Ok(table), Ok(name), Ok(Some(expression))) = (
            row.try_get::<String, _>(0),
            row.try_get::<String, _>(1),
            row.try_get::<Option<String>, _>(2),
        ) else {
            continue;
        };

        if !functional.contains(&(table.clone(), name.clone())) {
            continue;
        }

        if let Some(index) = tables
            .existing(&table)
            .and_then(|schema| schema.indexes.iter_mut().find(|index| index.name == name))
        {
            let expression = mysql_expression(expression, false);

            if let Some(IndexPart::Expression(unread)) = index
                .parts
                .iter_mut()
                .find(|part| matches!(part, IndexPart::Expression(sql) if sql.is_empty()))
            {
                *unread = expression.clone();
            }

            index.expressions.push(expression);
        }
    }
}

/// The check constraints of the tables. MariaDB holds a json column in a text one, checked by `json_valid`: that
/// column is read as json. A server too old to list its checks has none to copy.
async fn read_mysql_checks(connection: &mut sqlx::MySqlConnection, tables: &mut Tables, mariadb: bool) {
    // MySQL names a check once in the database, MariaDB once in its table.
    let sql = match mariadb {
        true => {
            "select cast(table_name as char), cast(constraint_name as char), cast(check_clause as char) \
             from information_schema.check_constraints where constraint_schema = database() \
             order by table_name, constraint_name"
        }
        false => {
            "select cast(t.table_name as char), cast(c.constraint_name as char), cast(c.check_clause as char) \
             from information_schema.table_constraints t join information_schema.check_constraints c \
             on c.constraint_schema = t.constraint_schema and c.constraint_name = t.constraint_name \
             where t.constraint_schema = database() and t.constraint_type = 'CHECK' \
             order by t.table_name, c.constraint_name"
        }
    };
    let Ok(rows) = sqlx::query(sql).fetch_all(&mut *connection).await else {
        return;
    };

    for row in rows {
        let (Ok(table), Ok(name), Ok(clause)) = (
            row.try_get::<String, _>(0),
            row.try_get::<String, _>(1),
            row.try_get::<String, _>(2),
        ) else {
            continue;
        };
        let Some(schema) = tables.existing(&table) else {
            continue;
        };
        let expression = mysql_expression(clause, mariadb);

        if let Some(column) = json_valid_column(&expression)
            .and_then(|column| schema.columns.iter_mut().find(|candidate| candidate.name == column))
        {
            column.kind = Kind::Json;
        }

        schema.checks.push(CheckSchema { name, expression });
    }
}

/// MySQL lists its expressions with their quotes and backslashes escaped by a backslash; MariaDB as they are.
fn mysql_expression(listed: String, mariadb: bool) -> String {
    if mariadb {
        return listed;
    }

    let mut expression = String::with_capacity(listed.len());
    let mut characters = listed.chars();

    while let Some(current) = characters.next() {
        match current {
            '\\' => expression.extend(characters.next()),
            other => expression.push(other),
        }
    }

    expression
}

/// The column of a check that only says it holds json, as MariaDB's json columns do.
pub fn json_valid_column(expression: &str) -> Option<String> {
    let tokens: Vec<Token> = expression::tokenize(expression, Family::Mysql)
        .ok()?
        .into_iter()
        .map(|spanned| spanned.token)
        .collect();

    match tokens.as_slice() {
        [
            Token::Word(function),
            Token::Symbol("("),
            Token::Quoted(column) | Token::Word(column),
            Token::Symbol(")"),
        ] if function.eq_ignore_ascii_case("json_valid") => Some(column.clone()),
        _ => None,
    }
}

async fn read_postgres(connection: &mut sqlx::PgConnection) -> Result<DatabaseSchema, sqlx::Error> {
    let mut tables = Tables::default();

    let columns = sqlx::query(
        "select c.relname::text, a.attname::text, format_type(a.atttypid, a.atttypmod), t.typname::text, \
         t.typtype::text, not a.attnotnull, pg_get_expr(d.adbin, d.adrelid), a.attidentity <> '', \
         a.attgenerated::text, format_type(t.typbasetype, t.typtypmod) \
         from pg_attribute a join pg_class c on c.oid = a.attrelid \
         join pg_namespace n on n.oid = c.relnamespace join pg_type t on t.oid = a.atttypid \
         left join pg_attrdef d on d.adrelid = a.attrelid and d.adnum = a.attnum \
         where c.relkind in ('r', 'p') and n.nspname = any(current_schemas(false)) \
         and a.attnum > 0 and not a.attisdropped order by c.relname, a.attnum",
    )
    .fetch_all(&mut *connection)
    .await?;

    for row in columns {
        let table: String = row.try_get(0)?;
        let native: String = row.try_get(2)?;
        let type_kind: String = row.try_get(4)?;
        let is_enum = type_kind == "e";
        // A domain holds the values of its base type.
        let kind = match type_kind.as_str() {
            "e" => Kind::Other,
            "d" => postgres_kind(&row.try_get::<String, _>(9)?),
            _ => postgres_kind(&native),
        };
        let expression: Option<String> = row.try_get(6)?;
        let serial = expression.as_deref().is_some_and(|value| value.starts_with("nextval("));
        let generation: String = row.try_get(8)?;
        let generated = (!generation.is_empty()).then(|| Generated {
            expression: expression.clone().unwrap_or_default(),
            stored: generation == "s",
        });

        tables.get(&table).columns.push(ColumnSchema {
            name: row.try_get(1)?,
            default: match serial || generated.is_some() {
                false => expression.as_deref().map(postgres_default),
                true => None,
            },
            // Filled once the enum types are read.
            labels: match is_enum {
                true => vec![row.try_get(3)?],
                false => Vec::new(),
            },
            kind,
            native,
            nullable: row.try_get(5)?,
            auto_increment: serial || row.try_get::<bool, _>(7)?,
            on_update_current_timestamp: false,
            generated,
        });
    }

    let indexes = sqlx::query(
        "select c.relname::text, i.relname::text, ix.indisunique, ix.indisprimary, \
         ix.indexprs is not null or ix.indpred is not null, pg_get_indexdef(ix.indexrelid), \
         array(select a.attname::text from unnest(ix.indkey) with ordinality k(attnum, position) \
         join pg_attribute a on a.attrelid = c.oid and a.attnum = k.attnum order by k.position), \
         array(select pg_get_indexdef(ix.indexrelid, k + 1, true) from generate_subscripts(ix.indkey::int2[], 1) k \
         where ix.indkey[k] = 0 order by k), \
         array(select ix.indkey[k] = 0 from generate_subscripts(ix.indkey::int2[], 1) k \
         where k < ix.indnkeyatts order by k), \
         pg_get_expr(ix.indpred, ix.indrelid, true) \
         from pg_index ix join pg_class i on i.oid = ix.indexrelid join pg_class c on c.oid = ix.indrelid \
         join pg_namespace n on n.oid = c.relnamespace \
         where n.nspname = any(current_schemas(false)) order by c.relname, i.relname",
    )
    .fetch_all(&mut *connection)
    .await?;

    for row in indexes {
        let table: String = row.try_get(0)?;
        let Some(schema) = tables.existing(&table) else {
            continue;
        };
        let columns: Vec<String> = row.try_get(6)?;

        if row.try_get::<bool, _>(3)? {
            schema.primary_key = columns;
            continue;
        }

        let partial_or_expression: bool = row.try_get(4)?;
        let expressions: Vec<String> = row.try_get(7)?;
        let (mut names, mut sqls) = (columns.iter(), expressions.iter());
        let parts = row
            .try_get::<Vec<bool>, _>(8)?
            .into_iter()
            .filter_map(|expression| match expression {
                true => sqls.next().map(|sql| IndexPart::Expression(sql.clone())),
                false => names.next().map(|name| IndexPart::Column(name.clone())),
            })
            .collect();

        schema.indexes.push(IndexSchema {
            name: row.try_get(1)?,
            columns,
            expressions,
            compared_columns: None,
            unique: row.try_get(2)?,
            parts,
            predicate: row.try_get(9)?,
            definition: partial_or_expression.then(|| row.try_get(5)).transpose()?,
        });
    }

    let foreign_keys = sqlx::query(
        "select c.relname::text, k.conname::text, \
         array(select a.attname::text from unnest(k.conkey) with ordinality u(attnum, position) \
         join pg_attribute a on a.attrelid = k.conrelid and a.attnum = u.attnum order by u.position), \
         r.relname::text, \
         array(select a.attname::text from unnest(k.confkey) with ordinality u(attnum, position) \
         join pg_attribute a on a.attrelid = k.confrelid and a.attnum = u.attnum order by u.position), \
         k.confupdtype::text, k.confdeltype::text \
         from pg_constraint k join pg_class c on c.oid = k.conrelid join pg_class r on r.oid = k.confrelid \
         join pg_namespace n on n.oid = c.relnamespace \
         where k.contype = 'f' and n.nspname = any(current_schemas(false)) order by c.relname, k.conname",
    )
    .fetch_all(&mut *connection)
    .await?;

    for row in foreign_keys {
        let table: String = row.try_get(0)?;

        if let Some(schema) = tables.existing(&table) {
            let action = |code: String| match code.as_str() {
                "r" => Some("RESTRICT".to_owned()),
                "c" => Some("CASCADE".to_owned()),
                "n" => Some("SET NULL".to_owned()),
                "d" => Some("SET DEFAULT".to_owned()),
                _ => None,
            };

            schema.foreign_keys.push(ForeignKeySchema {
                name: row.try_get(1)?,
                columns: row.try_get(2)?,
                referenced_table: row.try_get(3)?,
                referenced_columns: row.try_get(4)?,
                on_update: action(row.try_get(5)?),
                on_delete: action(row.try_get(6)?),
            });
        }
    }

    let types = sqlx::query(
        "select t.typname::text, t.typtype::text, \
         array(select e.enumlabel::text from pg_enum e where e.enumtypid = t.oid order by e.enumsortorder), \
         array(select quote_ident(a.attname) || ' ' || format_type(a.atttypid, a.atttypmod) from pg_attribute a \
         where a.attrelid = t.typrelid and a.attnum > 0 and not a.attisdropped order by a.attnum), \
         format_type(t.typbasetype, t.typtypmod), t.typdefault, t.typnotnull, \
         array(select k.conname::text from pg_constraint k where k.contypid = t.oid and k.contype = 'c' order by k.conname), \
         array(select pg_get_constraintdef(k.oid) from pg_constraint k where k.contypid = t.oid and k.contype = 'c' order by k.conname) \
         from pg_type t join pg_namespace n on n.oid = t.typnamespace left join pg_class c on c.oid = t.typrelid \
         where n.nspname = any(current_schemas(false)) \
         and (t.typtype in ('e', 'd') or (t.typtype = 'c' and c.relkind = 'c')) order by t.oid",
    )
    .fetch_all(&mut *connection)
    .await?
    .into_iter()
    .map(|row| {
        let names: Vec<String> = row.try_get(7)?;
        let definitions: Vec<String> = row.try_get(8)?;

        Ok(UserType {
            name: row.try_get(0)?,
            definition: match row.try_get::<String, _>(1)?.as_str() {
                "e" => TypeDefinition::Enum {
                    labels: row.try_get(2)?,
                },
                "c" => TypeDefinition::Composite {
                    attributes: row.try_get(3)?,
                },
                _ => TypeDefinition::Domain {
                    base: row.try_get(4)?,
                    default: row.try_get(5)?,
                    not_null: row.try_get(6)?,
                    constraints: names.into_iter().zip(definitions).collect(),
                },
            },
        })
    })
    .collect::<Result<Vec<UserType>, sqlx::Error>>()?;

    for column in tables.0.values_mut().flat_map(|table| table.columns.iter_mut()) {
        if let [type_name] = column.labels.as_slice() {
            column.labels = types
                .iter()
                .find_map(|user_type| match &user_type.definition {
                    TypeDefinition::Enum { labels } if &user_type.name == type_name => Some(labels.clone()),
                    _ => None,
                })
                .unwrap_or_default();
        }
    }

    let checks = sqlx::query(
        "select c.relname::text, k.conname::text, pg_get_expr(k.conbin, k.conrelid) \
         from pg_constraint k join pg_class c on c.oid = k.conrelid join pg_namespace n on n.oid = c.relnamespace \
         where k.contype = 'c' and n.nspname = any(current_schemas(false)) order by c.relname, k.conname",
    )
    .fetch_all(&mut *connection)
    .await?;

    for row in checks {
        let table: String = row.try_get(0)?;

        if let Some(schema) = tables.existing(&table) {
            schema.checks.push(CheckSchema {
                name: row.try_get(1)?,
                expression: row.try_get(2)?,
            });
        }
    }

    // The objects of an extension belong to it, which the target installs on its own.
    let views = sqlx::query(
        "select c.relname::text, pg_get_viewdef(c.oid), c.relkind = 'm' from pg_class c \
         join pg_namespace n on n.oid = c.relnamespace \
         where c.relkind in ('v', 'm') and n.nspname = any(current_schemas(false)) \
         and not exists (select 1 from pg_depend d where d.objid = c.oid and d.deptype = 'e') order by c.relname",
    )
    .fetch_all(&mut *connection)
    .await?
    .into_iter()
    .map(|row| {
        Ok(ViewSchema {
            name: row.try_get(0)?,
            columns: Vec::new(),
            query: row.try_get(1)?,
            materialized: row.try_get(2)?,
        })
    })
    .collect::<Result<_, sqlx::Error>>()?;
    let triggers = sqlx::query(
        "select t.tgname::text, c.relname::text, pg_get_triggerdef(t.oid), \
         case when p.pronamespace <> 'pg_catalog'::regnamespace then pg_get_functiondef(p.oid) end \
         from pg_trigger t join pg_class c on c.oid = t.tgrelid join pg_namespace n on n.oid = c.relnamespace \
         join pg_proc p on p.oid = t.tgfoid \
         where not t.tgisinternal and n.nspname = any(current_schemas(false)) order by c.relname, t.tgname",
    )
    .fetch_all(&mut *connection)
    .await?
    .into_iter()
    .map(|row| {
        let function: Option<String> = row.try_get(3)?;

        Ok(TriggerSchema {
            name: row.try_get(0)?,
            table: row.try_get(1)?,
            statements: function.into_iter().chain([row.try_get(2)?]).collect(),
            sql_mode: None,
        })
    })
    .collect::<Result<_, sqlx::Error>>()?;

    let mut schema = tables.into_schema(types, Family::Postgres);

    schema.views = views;
    schema.triggers = triggers;

    Ok(schema)
}

async fn read_sqlite(connection: &mut sqlx::SqliteConnection) -> Result<DatabaseSchema, sqlx::Error> {
    let mut tables = Tables::default();
    let tables_filter = "t.schema = 'main' and t.type = 'table' and t.name not like 'sqlite!_%' escape '!'";

    let autoincrement: Vec<String> =
        sqlx::query_scalar("select name from sqlite_schema where type = 'table' and upper(sql) like '%AUTOINCREMENT%'")
            .fetch_all(&mut *connection)
            .await?;

    let columns = sqlx::query(sqlx::AssertSqlSafe(format!(
        "select t.name, c.name, c.type, c.\"notnull\", c.dflt_value, c.pk, c.hidden, t.wr \
         from pragma_table_list t, pragma_table_xinfo(t.name, 'main') c where {tables_filter} \
         order by t.name, c.cid"
    )))
    .fetch_all(&mut *connection)
    .await?;

    let mut primary_keys: HashMap<String, Vec<(i64, String)>> = HashMap::new();
    let mut without_rowid_tables: HashSet<String> = HashSet::new();

    for row in columns {
        let table: String = row.try_get(0)?;
        let name: String = row.try_get(1)?;
        let native: String = row.try_get(2)?;
        let position: i64 = row.try_get(5)?;
        let hidden: i64 = row.try_get(6)?;
        // A table WITHOUT ROWID refuses NULL in its primary key, which the others accept but for their rowid.
        let without_rowid = row.try_get::<i64, _>(7)? == 1;

        if without_rowid {
            without_rowid_tables.insert(table.clone());
        }

        if position > 0 {
            primary_keys
                .entry(table.clone())
                .or_default()
                .push((position, name.clone()));
        }

        tables.get(&table).columns.push(ColumnSchema {
            name,
            kind: sqlite_kind(&native),
            native,
            nullable: row.try_get::<i64, _>(3)? == 0 && !(without_rowid && position > 0),
            default: row.try_get::<Option<String>, _>(4)?.as_deref().map(sqlite_default),
            auto_increment: false,
            on_update_current_timestamp: false,
            // Its expression is only written in the statement of its table.
            generated: (hidden >= 2).then(|| Generated {
                expression: String::new(),
                stored: hidden == 3,
            }),
            labels: Vec::new(),
        });
    }

    for (table, mut columns) in primary_keys {
        columns.sort();

        if let Some(schema) = tables.existing(&table) {
            schema.primary_key = columns.into_iter().map(|(_, name)| name).collect();

            // A single integer key is the rowid: it numbers new rows, as an auto-increment does, and is never NULL.
            if let [key] = schema.primary_key.as_slice()
                && !without_rowid_tables.contains(&table)
            {
                let key = key.clone();
                let rowid = autoincrement.contains(&table);

                if let Some(column) = schema.columns.iter_mut().find(|column| column.name == key) {
                    column.auto_increment = rowid || column.native.eq_ignore_ascii_case("integer");
                    column.nullable = column.nullable && !column.auto_increment;
                }
            }
        }
    }

    let indexes = sqlx::query(sqlx::AssertSqlSafe(format!(
        "select t.name, l.name, l.\"unique\", l.origin, l.partial, i.name, s.sql \
         from pragma_table_list t, pragma_index_list(t.name, 'main') l, pragma_index_info(l.name, 'main') i \
         left join sqlite_schema s on s.type = 'index' and s.name = l.name \
         where {tables_filter} and l.origin <> 'pk' order by t.name, l.name, i.seqno"
    )))
    .fetch_all(&mut *connection)
    .await?;

    for row in indexes {
        let table: String = row.try_get(0)?;
        let name: String = row.try_get(1)?;
        let column: Option<String> = row.try_get(5)?;
        let partial: i64 = row.try_get(4)?;
        let Some(schema) = tables.existing(&table) else {
            continue;
        };
        let definition: Option<String> = match column.is_none() || partial == 1 {
            true => row.try_get(6)?,
            false => None,
        };

        let part = match &column {
            Some(column) => IndexPart::Column(column.clone()),
            None => IndexPart::Expression(String::new()),
        };

        match schema.indexes.iter_mut().find(|index| index.name == name) {
            Some(index) => {
                index.columns.extend(column);
                index.parts.push(part);
                index.definition = index.definition.take().or(definition);
            }
            None => schema.indexes.push(IndexSchema {
                name,
                columns: column.into_iter().collect(),
                expressions: Vec::new(),
                compared_columns: None,
                unique: row.try_get::<i64, _>(2)? == 1,
                parts: vec![part],
                predicate: None,
                definition,
            }),
        }
    }

    for table in tables.0.values_mut() {
        for index in &mut table.indexes {
            if let Some(definition) = &index.definition {
                index.expressions = sqlite_index_expressions(definition);
                index.predicate = sqlite_index_predicate(definition);

                let mut expressions = index.expressions.iter();

                for part in &mut index.parts {
                    if let IndexPart::Expression(unread) = part {
                        *unread = expressions.next().cloned().unwrap_or_default();
                    }
                }
            }
        }
    }

    let foreign_keys = sqlx::query(sqlx::AssertSqlSafe(format!(
        "select t.name, f.id, f.\"from\", f.\"table\", f.\"to\", f.on_update, f.on_delete \
         from pragma_table_list t, pragma_foreign_key_list(t.name, 'main') f where {tables_filter} \
         order by t.name, f.id, f.seq"
    )))
    .fetch_all(&mut *connection)
    .await?;

    let mut implicit = Vec::new();

    for row in foreign_keys {
        let table: String = row.try_get(0)?;
        let id: i64 = row.try_get(1)?;
        let to: Option<String> = row.try_get(4)?;
        let referenced: String = row.try_get(3)?;

        if to.is_none() {
            implicit.push((table.clone(), format!("{table}_fk_{id}"), referenced.clone()));
        }

        if let Some(schema) = tables.existing(&table) {
            push_foreign_key(
                schema,
                format!("{table}_fk_{id}"),
                row.try_get(2)?,
                referenced,
                to.unwrap_or_default(),
                row.try_get(5)?,
                row.try_get(6)?,
            );
        }
    }

    // A key that names no column targets the primary key of the table it references.
    for (table, name, referenced) in implicit {
        let primary_key = tables
            .existing(&referenced)
            .map(|schema| schema.primary_key.clone())
            .unwrap_or_default();

        if let Some(key) = tables
            .existing(&table)
            .and_then(|schema| schema.foreign_keys.iter_mut().find(|key| key.name == name))
        {
            key.referenced_columns = primary_key;
        }
    }

    let statements = sqlx::query(
        "select type, name, tbl_name, sql from sqlite_schema \
         where type in ('table', 'view', 'trigger') and sql is not null order by type, name",
    )
    .fetch_all(&mut *connection)
    .await?;
    let mut views = Vec::new();
    let mut triggers = Vec::new();

    for row in statements {
        let kind: String = row.try_get(0)?;
        let name: String = row.try_get(1)?;
        let table: String = row.try_get(2)?;
        let sql: String = row.try_get(3)?;

        match kind.as_str() {
            "table" => {
                if let Some(schema) = tables.existing(&name) {
                    read_sqlite_statement(schema, &sql);
                }
            }
            "view" => views.extend(sqlite_view(name, &sql)),
            _ => triggers.push(TriggerSchema {
                name,
                table,
                statements: vec![sql],
                sql_mode: None,
            }),
        }
    }

    let mut schema = tables.into_schema(Vec::new(), Family::Sqlite);

    schema.views = views;
    schema.triggers = triggers;

    Ok(schema)
}

/// The expressions a SQLite index holds, read from its statement: the items of its list that aren't a name alone.
/// The condition of a partial index of SQLite, after the list of what it indexes.
fn sqlite_index_predicate(sql: &str) -> Option<String> {
    let tokens = expression::tokenize(sql, Family::Sqlite).ok()?;
    let open = tokens
        .iter()
        .position(|spanned| matches!(&spanned.token, Token::Symbol("(")))?;
    let close = expression::closing(&tokens, open)?;

    match tokens.get(close + 1..)? {
        [where_, first, ..] if matches!(&where_.token, Token::Word(word) if word.eq_ignore_ascii_case("where")) => {
            Some(sql[first.start..].trim().trim_end_matches(';').trim_end().to_owned())
        }
        _ => None,
    }
}

fn sqlite_index_expressions(sql: &str) -> Vec<String> {
    let Ok(tokens) = expression::tokenize(sql, Family::Sqlite) else {
        return Vec::new();
    };
    let Some(open) = tokens
        .iter()
        .position(|spanned| matches!(&spanned.token, Token::Symbol("(")))
    else {
        return Vec::new();
    };
    let Some(close) = expression::closing(&tokens, open) else {
        return Vec::new();
    };
    let mut expressions = Vec::new();
    let mut start = open + 1;
    let mut index = open + 1;

    while index <= close {
        match &tokens[index].token {
            Token::Symbol("(") => index = expression::closing(&tokens, index).unwrap_or(close),
            Token::Symbol("," | ")") => {
                let mut item = &tokens[start..index];

                // Its collation and its order don't change which values it compares.
                if let Some(collate) = item.iter().position(
                    |spanned| matches!(&spanned.token, Token::Word(word) if word.eq_ignore_ascii_case("collate")),
                ) {
                    item = &item[..collate];
                }

                if let [rest @ .., last] = item
                    && matches!(&last.token, Token::Word(word) if ["asc", "desc"].contains(&word.to_lowercase().as_str()))
                {
                    item = rest;
                }

                if let ([first, ..], [.., last]) = (item, item)
                    && !matches!(
                        item,
                        [Spanned {
                            token: Token::Word(_) | Token::Quoted(_),
                            ..
                        }]
                    )
                {
                    expressions.push(sql[first.start..last.end].to_owned());
                }

                start = index + 1;
            }
            _ => {}
        }

        index += 1;
    }

    expressions
}

/// The expressions of the generated columns and the checks of a SQLite table, which only its statement holds.
fn read_sqlite_statement(table: &mut TableSchema, sql: &str) {
    let Ok(tokens) = expression::tokenize(sql, Family::Sqlite) else {
        return;
    };
    let Some(open) = tokens.iter().position(|spanned| spanned.token == Token::Symbol("(")) else {
        return;
    };
    let Some(close) = expression::closing(&tokens, open) else {
        return;
    };
    let mut start = open + 1;
    let mut index = start;
    let mut definitions = Vec::new();

    while index < close {
        match tokens[index].token {
            Token::Symbol("(") => index = expression::closing(&tokens, index).unwrap_or(close),
            Token::Symbol(",") => {
                definitions.push(&tokens[start..index]);
                start = index + 1;
            }
            _ => {}
        }

        index += 1;
    }

    definitions.push(&tokens[start..close]);

    for definition in definitions {
        read_sqlite_definition(table, sql, definition);
    }
}

/// One column or constraint of a SQLite table: the expression of a generated column, and its checks.
fn read_sqlite_definition(table: &mut TableSchema, sql: &str, tokens: &[Spanned]) {
    let is_word = |index: usize, word: &str| matches!(&tokens.get(index).map(|spanned| &spanned.token), Some(Token::Word(found)) if found.eq_ignore_ascii_case(word));
    let enclosed = |open: usize| {
        let close = expression::closing(tokens, open)?;

        Some(sql[tokens[open].end..tokens[close].start].trim().to_owned())
    };
    let name = |index: usize| match tokens.get(index).map(|spanned| &spanned.token) {
        Some(Token::Word(name) | Token::Quoted(name)) => Some(name.clone()),
        _ => None,
    };
    let column = match is_word(0, "constraint")
        || ["primary", "unique", "foreign", "check"]
            .iter()
            .any(|word| is_word(0, word))
    {
        true => None,
        false => name(0),
    };
    let mut constraint = None;
    let mut index = 0;

    while index < tokens.len() {
        let opens = tokens.get(index + 1).map(|spanned| &spanned.token) == Some(&Token::Symbol("("));

        if is_word(index, "constraint") {
            constraint = name(index + 1);
        } else if is_word(index, "check") && opens {
            if let Some(expression) = enclosed(index + 1) {
                let number = table.checks.len() + 1;

                table.checks.push(CheckSchema {
                    name: constraint
                        .take()
                        .unwrap_or_else(|| format!("{}_check_{number}", table.name)),
                    expression,
                });
            }
        } else if is_word(index, "as")
            && opens
            && let Some(expression) = enclosed(index + 1)
            && let Some(generated) = column
                .as_deref()
                .and_then(|name| table.columns.iter_mut().find(|column| column.name == name))
                .and_then(|column| column.generated.as_mut())
        {
            generated.expression = expression;
        }

        index += match tokens[index].token {
            Token::Symbol("(") => expression::closing(tokens, index).map_or(tokens.len(), |close| close - index + 1),
            _ => 1,
        };
    }
}

/// A SQLite view: its name, the names it gives its columns, and the query after its `as`.
fn sqlite_view(name: String, sql: &str) -> Option<ViewSchema> {
    let tokens = expression::tokenize(sql, Family::Sqlite).ok()?;
    let mut columns = Vec::new();
    let mut index = 0;

    while index < tokens.len() {
        match &tokens[index].token {
            Token::Word(word) if word.eq_ignore_ascii_case("as") => {
                return Some(ViewSchema {
                    name,
                    columns,
                    query: sql[tokens[index].end..].trim().to_owned(),
                    materialized: false,
                });
            }
            Token::Symbol("(") => {
                let close = expression::closing(&tokens, index)?;

                columns = tokens[index + 1..close]
                    .iter()
                    .filter_map(|spanned| match &spanned.token {
                        Token::Word(name) | Token::Quoted(name) => Some(name.clone()),
                        _ => None,
                    })
                    .collect();
                index = close;
            }
            _ => {}
        }

        index += 1;
    }

    None
}

fn push_foreign_key(
    schema: &mut TableSchema,
    name: String,
    column: String,
    referenced_table: String,
    referenced_column: String,
    on_update: String,
    on_delete: String,
) {
    let action = |rule: String| {
        let rule = rule.to_uppercase();

        (!rule.is_empty() && rule != "NO ACTION").then_some(rule)
    };

    match schema.foreign_keys.iter_mut().find(|key| key.name == name) {
        Some(key) => {
            key.columns.push(column);

            if !referenced_column.is_empty() {
                key.referenced_columns.push(referenced_column);
            }
        }
        None => schema.foreign_keys.push(ForeignKeySchema {
            name,
            columns: vec![column],
            referenced_table,
            referenced_columns: match referenced_column.is_empty() {
                true => Vec::new(),
                false => vec![referenced_column],
            },
            on_update: action(on_update),
            on_delete: action(on_delete),
        }),
    }
}

/// The name of a type and the numbers in its parentheses, such as `decimal` and `[10, 2]`.
fn split_type(native: &str) -> (String, Vec<u32>) {
    let lower = native.trim().to_lowercase();
    let (name, arguments) = match lower.split_once('(') {
        Some((name, rest)) => (
            name.trim().to_owned(),
            rest.split(')').next().unwrap_or_default().to_owned(),
        ),
        None => (lower.clone(), String::new()),
    };
    let numbers = arguments
        .split(',')
        .filter_map(|part| part.trim().parse().ok())
        .collect();

    (name, numbers)
}

fn decimal(numbers: &[u32]) -> Kind {
    Kind::Decimal(match numbers {
        [precision, scale] => Some((*precision, *scale)),
        [precision] => Some((*precision, 0)),
        _ => None,
    })
}

pub fn mysql_kind(native: &str) -> Kind {
    let lower = native.to_lowercase();
    let unsigned = lower.contains("unsigned");
    let (name, numbers) = split_type(&lower.replace("unsigned", "").replace("zerofill", ""));

    match name.as_str() {
        "tinyint" if numbers.first() == Some(&1) => Kind::Boolean,
        "bit" if numbers.first().is_none_or(|bits| *bits == 1) => Kind::Boolean,
        "bit" => Kind::Bits(numbers[0]),
        "bool" | "boolean" => Kind::Boolean,
        "tinyint" | "smallint" | "year" => Kind::SmallInt,
        "mediumint" | "int" | "integer" if !unsigned => Kind::Integer,
        "mediumint" | "int" | "integer" => Kind::BigInt,
        "bigint" if unsigned => Kind::UnsignedBigInt,
        "bigint" => Kind::BigInt,
        "decimal" | "numeric" => decimal(&numbers),
        "float" => Kind::Float,
        "double" | "real" => Kind::Double,
        "char" => Kind::Char(numbers.first().copied()),
        "varchar" => Kind::Varchar(numbers.first().copied()),
        "tinytext" | "text" | "mediumtext" | "longtext" => Kind::Text,
        "binary" | "varbinary" | "tinyblob" | "blob" | "mediumblob" | "longblob" => Kind::Binary,
        "date" => Kind::Date,
        "time" => Kind::Time,
        "datetime" => Kind::DateTime,
        "timestamp" => Kind::TimestampTz,
        "json" => Kind::Json,
        // MariaDB's own.
        "uuid" => Kind::Uuid,
        "geometry" | "point" | "linestring" | "polygon" | "multipoint" | "multilinestring" | "multipolygon"
        | "geometrycollection" | "geomcollection" => Kind::Geometry,
        _ => Kind::Other,
    }
}

pub fn postgres_kind(native: &str) -> Kind {
    if native.ends_with("[]") {
        return Kind::Other;
    }

    let lower = native.to_lowercase();

    if lower.starts_with("timestamp") {
        return match lower.contains("with time zone") {
            true => Kind::TimestampTz,
            false => Kind::DateTime,
        };
    }

    if lower.starts_with("time") {
        return Kind::Time;
    }

    let (name, numbers) = split_type(native);

    match name.as_str() {
        "boolean" => Kind::Boolean,
        "smallint" => Kind::SmallInt,
        "integer" => Kind::Integer,
        "bigint" => Kind::BigInt,
        "numeric" => decimal(&numbers),
        "real" => Kind::Float,
        "double precision" => Kind::Double,
        "character" => Kind::Char(numbers.first().copied()),
        "character varying" => Kind::Varchar(numbers.first().copied()),
        "text" | "citext" => Kind::Text,
        "bytea" => Kind::Binary,
        "date" => Kind::Date,
        "json" | "jsonb" => Kind::Json,
        "uuid" => Kind::Uuid,
        _ => Kind::Other,
    }
}

/// SQLite accepts any declared type: its name says what it holds, as SQLite's own affinity rules read it.
pub fn sqlite_kind(native: &str) -> Kind {
    let (name, numbers) = split_type(native);

    match name.as_str() {
        "" => Kind::Text,
        "boolean" | "bool" => Kind::Boolean,
        // Laravel declares its booleans so in SQLite.
        "tinyint" if numbers.first() == Some(&1) => Kind::Boolean,
        "tinyint" | "smallint" => Kind::SmallInt,
        "mediumint" => Kind::Integer,
        // SQLite stores every integer on 64 bits, whatever its column declares.
        "int" | "integer" | "bigint" => Kind::BigInt,
        "decimal" | "numeric" => decimal(&numbers),
        "float" | "real" => Kind::Double,
        "double" | "double precision" => Kind::Double,
        "char" | "character" | "nchar" => Kind::Char(numbers.first().copied()),
        "varchar" | "character varying" | "nvarchar" | "varying character" => Kind::Varchar(numbers.first().copied()),
        "blob" => Kind::Binary,
        "date" => Kind::Date,
        "time" => Kind::Time,
        "datetime" | "timestamp" => Kind::DateTime,
        "json" | "jsonb" => Kind::Json,
        "uuid" => Kind::Uuid,
        _ if name.contains("int") => Kind::BigInt,
        _ if name.contains("char") || name.contains("clob") || name.contains("text") => Kind::Text,
        _ if name.contains("blob") => Kind::Binary,
        _ if name.contains("real") || name.contains("floa") || name.contains("doub") => Kind::Double,
        _ => Kind::Text,
    }
}

/// A default written as text in a numeric column, as SQLite and MySQL allow: `'1'` is the number, or the boolean.
fn fit_default(default: ColumnDefault, kind: &Kind) -> ColumnDefault {
    let numeric = matches!(
        kind,
        Kind::SmallInt
            | Kind::Integer
            | Kind::BigInt
            | Kind::UnsignedBigInt
            | Kind::Decimal(_)
            | Kind::Float
            | Kind::Double
    );

    match (default, kind) {
        (ColumnDefault::Text(text) | ColumnDefault::Number(text), Kind::Boolean) => {
            match text.trim().to_lowercase().as_str() {
                "1" | "true" | "t" => ColumnDefault::Bool(true),
                "0" | "false" | "f" => ColumnDefault::Bool(false),
                _ => ColumnDefault::Text(text),
            }
        }
        (ColumnDefault::Text(text), _) if numeric && is_number(text.trim()) => {
            ColumnDefault::Number(text.trim().to_owned())
        }
        (default, _) => default,
    }
}

fn is_number(value: &str) -> bool {
    !value.is_empty() && value.parse::<f64>().is_ok()
}

fn is_current_timestamp(expression: &str) -> bool {
    let lower = expression.trim().to_lowercase();

    ["current_timestamp", "now()", "localtimestamp", "current_timestamp()"]
        .iter()
        .any(|keyword| lower == *keyword || lower.starts_with(&format!("{keyword}(")))
}

/// MySQL gives a literal default as its unquoted value, and an expression as SQL with `DEFAULT_GENERATED`.
fn mysql_default(value: String, kind: &Kind, expression: bool) -> ColumnDefault {
    if expression {
        return match is_current_timestamp(&value) {
            true => ColumnDefault::CurrentTimestamp,
            false => ColumnDefault::Expression(value),
        };
    }

    if is_current_timestamp(&value) {
        return ColumnDefault::CurrentTimestamp;
    }

    match kind {
        Kind::Boolean => ColumnDefault::Bool(value != "0" && value != "b'0'"),
        _ if is_number(&value) && !matches!(kind, Kind::Char(_) | Kind::Varchar(_) | Kind::Text) => {
            ColumnDefault::Number(value)
        }
        _ => ColumnDefault::Text(value),
    }
}

/// MariaDB gives every default as SQL: a quoted literal, a number, `NULL` or an expression.
fn mariadb_default(value: &str, kind: &Kind) -> Option<ColumnDefault> {
    if value.eq_ignore_ascii_case("null") {
        return None;
    }

    Some(match unquote(value, '\'') {
        Some(text) => match kind {
            Kind::Boolean => ColumnDefault::Bool(text != "0"),
            _ => ColumnDefault::Text(text),
        },
        None if is_current_timestamp(value) => ColumnDefault::CurrentTimestamp,
        None if is_number(value) => match kind {
            Kind::Boolean => ColumnDefault::Bool(value != "0"),
            _ => ColumnDefault::Number(value.to_owned()),
        },
        None => ColumnDefault::Expression(value.to_owned()),
    })
}

/// PostgreSQL gives a default as SQL, often with a cast: `'draft'::character varying`.
fn postgres_default(expression: &str) -> ColumnDefault {
    let trimmed = expression.trim();
    let without_cast = match trimmed.starts_with('\'') {
        true => trimmed.rsplit_once("::").map_or(trimmed, |(value, _)| value),
        false => trimmed,
    };

    if let Some(text) = unquote(without_cast, '\'') {
        return ColumnDefault::Text(text);
    }

    let number = without_cast.trim_start_matches('(').trim_end_matches(')');

    match without_cast.to_lowercase().as_str() {
        "null" => ColumnDefault::Null,
        "true" => ColumnDefault::Bool(true),
        "false" => ColumnDefault::Bool(false),
        _ if is_current_timestamp(without_cast) => ColumnDefault::CurrentTimestamp,
        _ if is_number(number) => ColumnDefault::Number(number.to_owned()),
        _ => ColumnDefault::Expression(trimmed.to_owned()),
    }
}

fn sqlite_default(expression: &str) -> ColumnDefault {
    let trimmed = expression.trim();

    if let Some(text) = unquote(trimmed, '\'') {
        return ColumnDefault::Text(text);
    }

    match trimmed.to_lowercase().as_str() {
        "null" => ColumnDefault::Null,
        "true" => ColumnDefault::Bool(true),
        "false" => ColumnDefault::Bool(false),
        _ if is_current_timestamp(trimmed) => ColumnDefault::CurrentTimestamp,
        _ if is_number(trimmed) => ColumnDefault::Number(trimmed.to_owned()),
        _ => ColumnDefault::Expression(trimmed.to_owned()),
    }
}

/// The text of a quoted SQL literal, its doubled quotes made single; `None` when it isn't one literal.
fn unquote(value: &str, quote: char) -> Option<String> {
    let inner = value.strip_prefix(quote)?.strip_suffix(quote)?;
    let doubled = format!("{quote}{quote}");

    // A quote alone inside would end the literal: `'a' || 'b'` is an expression.
    if inner.replace(&doubled, "").contains(quote) {
        return None;
    }

    Some(inner.replace(&doubled, &quote.to_string()).replace("\\'", "'"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_types_are_read_as_kinds() {
        assert_eq!(mysql_kind("tinyint(1)"), Kind::Boolean);
        assert_eq!(mysql_kind("int(10) unsigned"), Kind::BigInt);
        assert_eq!(mysql_kind("bigint unsigned"), Kind::UnsignedBigInt);
        assert_eq!(mysql_kind("decimal(10,2)"), Kind::Decimal(Some((10, 2))));
        assert_eq!(mysql_kind("enum('a','b')"), Kind::Other);
        assert_eq!(mysql_kind("bit(1)"), Kind::Boolean);
        assert_eq!(mysql_kind("bit(64)"), Kind::Bits(64));
        assert_eq!(mysql_kind("point"), Kind::Geometry);
        assert_eq!(mysql_kind("uuid"), Kind::Uuid);
        assert_eq!(postgres_kind("character varying(255)"), Kind::Varchar(Some(255)));
        assert_eq!(postgres_kind("timestamp(3) with time zone"), Kind::TimestampTz);
        assert_eq!(postgres_kind("time without time zone"), Kind::Time);
        assert_eq!(postgres_kind("integer[]"), Kind::Other);
        assert_eq!(sqlite_kind("VARCHAR(40)"), Kind::Varchar(Some(40)));
        assert_eq!(sqlite_kind("UNSIGNED BIG INT"), Kind::BigInt);
        assert_eq!(sqlite_kind(""), Kind::Text);
    }

    #[test]
    fn defaults_are_read_without_their_quotes_or_casts() {
        assert_eq!(
            postgres_default("'draft'::character varying"),
            ColumnDefault::Text("draft".into())
        );
        assert_eq!(postgres_default("'it''s'::text"), ColumnDefault::Text("it's".into()));
        assert_eq!(postgres_default("0"), ColumnDefault::Number("0".into()));
        assert_eq!(postgres_default("now()"), ColumnDefault::CurrentTimestamp);
        assert_eq!(
            sqlite_default("'a' || 'b'"),
            ColumnDefault::Expression("'a' || 'b'".into())
        );
        assert_eq!(
            mariadb_default("'x'", &Kind::Text),
            Some(ColumnDefault::Text("x".into()))
        );
        assert_eq!(mariadb_default("NULL", &Kind::Text), None);
        assert_eq!(
            mysql_default("CURRENT_TIMESTAMP".into(), &Kind::DateTime, true),
            ColumnDefault::CurrentTimestamp
        );
    }
}
