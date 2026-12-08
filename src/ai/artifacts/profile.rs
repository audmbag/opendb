//! The profile of the data a table holds: how each column is filled, computed on a sample of its rows.

use serde::Serialize;
use serde_json::Value as Json;

use crate::ai::artifacts::ArtifactError;
use crate::ai::tools::bindings::BoundQuery;
use crate::ai::tools::statement;
use crate::cloning::connection::{Database, quote};
use crate::cloning::schema::{ColumnSchema, Family, Kind, TableSchema};
use crate::tables::rows::JsonRow;

pub const SAMPLE_SIZE: u64 = 10_000;
pub const TOP_VALUES: usize = 5;

/// The types of PostgreSQL and MySQL whose values can't be compared, so neither counted apart nor grouped.
const INCOMPARABLE_TYPES: [&str; 8] = [
    "geometry",
    "geography",
    "point",
    "linestring",
    "polygon",
    "xml",
    "multipolygon",
    "geometrycollection",
];

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TableProfile {
    pub table: String,
    pub total_rows: u64,
    pub sample_size: u64,
    pub columns: Vec<ColumnProfile>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ColumnProfile {
    pub name: String,
    #[serde(rename = "type")]
    pub column_type: String,
    pub key: Option<&'static str>,
    pub kind: ProfileKind,
    pub null_count: u64,
    pub null_ratio: f64,
    pub distinct_count: Option<u64>,
    pub min: Json,
    pub max: Json,
    pub average_length: Option<f64>,
    pub min_length: Option<u64>,
    pub max_length: Option<u64>,
    pub top_values: Vec<TopValue>,
}

#[derive(Debug, Serialize)]
pub struct TopValue {
    pub value: Json,
    pub count: u64,
}

/// The statistics a column supports, whatever its engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ProfileKind {
    Boolean,
    Numeric,
    Temporal,
    Text,
    Categorical,
    /// Values neither counted apart nor grouped, such as JSON, bytes or geometry.
    Other,
}

impl ProfileKind {
    fn of(column: &ColumnSchema) -> Self {
        let native = column.native.to_lowercase();
        let base = native.split(['(', ' ']).next().unwrap_or_default();

        if INCOMPARABLE_TYPES.contains(&base) {
            return Self::Other;
        }

        match column.kind {
            Kind::Boolean => Self::Boolean,
            Kind::SmallInt
            | Kind::Integer
            | Kind::BigInt
            | Kind::UnsignedBigInt
            | Kind::Decimal(_)
            | Kind::Float
            | Kind::Double => Self::Numeric,
            Kind::Date | Kind::Time | Kind::Duration | Kind::DateTime | Kind::TimestampTz => Self::Temporal,
            Kind::Char(_) | Kind::Varchar(_) | Kind::Text => Self::Text,
            Kind::Json | Kind::Binary | Kind::Geometry => Self::Other,
            Kind::Uuid | Kind::Bits(_) | Kind::Other => Self::Categorical,
        }
    }

    fn has_bounds(self) -> bool {
        matches!(self, Self::Numeric | Self::Temporal)
    }
}

/// Profile the table: its rows counted, then every column measured on a sample of them, all the aggregates in a single
/// query so that the sample is read once, and the most frequent values of each column.
pub async fn profile(database: &mut Database, table: &TableSchema) -> Result<TableProfile, ArtifactError> {
    let family = database.family();
    let quoted_table = quote(family, &table.name);

    let total_rows = scalar(database, &format!("select count(*) as aggregate from {quoted_table}"))
        .await?
        .and_then(|count| as_u64(&count))
        .unwrap_or(0);
    let sample = format!("(select * from {quoted_table} limit {SAMPLE_SIZE}) as opendb_sample");
    let sample_size = total_rows.min(SAMPLE_SIZE);

    let kinds: Vec<ProfileKind> = table.columns.iter().map(ProfileKind::of).collect();
    let statistics = if table.columns.is_empty() {
        JsonRow::new()
    } else {
        aggregates(database, table, &kinds, &sample).await?
    };

    let mut columns = Vec::with_capacity(table.columns.len());

    for (index, (column, kind)) in table.columns.iter().zip(&kinds).enumerate() {
        let stat = |name: &str| {
            statistics
                .get(&format!("c{index}_{name}"))
                .cloned()
                .unwrap_or(Json::Null)
        };
        let filled = as_u64(&stat("filled")).unwrap_or(0);
        let null_count = sample_size.saturating_sub(filled);

        let top_values = if *kind == ProfileKind::Other {
            Vec::new()
        } else {
            top_values(database, &quote(family, &column.name), &sample).await?
        };

        columns.push(ColumnProfile {
            name: column.name.clone(),
            column_type: column.native.clone(),
            key: key_of(table, &column.name),
            kind: *kind,
            null_count,
            null_ratio: if sample_size == 0 {
                0.0
            } else {
                (null_count as f64 / sample_size as f64 * 10_000.0).round() / 10_000.0
            },
            distinct_count: as_u64(&stat("distinct")),
            min: stat("min"),
            max: stat("max"),
            average_length: as_f64(&stat("average_length")).map(|length| (length * 10.0).round() / 10.0),
            min_length: as_u64(&stat("min_length")),
            max_length: as_u64(&stat("max_length")),
            top_values,
        });
    }

    Ok(TableProfile {
        table: table.name.clone(),
        total_rows,
        sample_size,
        columns,
    })
}

async fn aggregates(
    database: &mut Database,
    table: &TableSchema,
    kinds: &[ProfileKind],
    sample: &str,
) -> Result<JsonRow, ArtifactError> {
    let family = database.family();
    let length = if family == Family::Sqlite {
        "length"
    } else {
        "char_length"
    };
    let mut aggregates = Vec::new();

    for (index, (column, kind)) in table.columns.iter().zip(kinds).enumerate() {
        let name = quote(family, &column.name);

        aggregates.push(format!("count({name}) as c{index}_filled"));

        if *kind != ProfileKind::Other {
            aggregates.push(format!("count(distinct {name}) as c{index}_distinct"));
        }

        if kind.has_bounds() {
            aggregates.push(format!("min({name}) as c{index}_min, max({name}) as c{index}_max"));
        }

        if *kind == ProfileKind::Text {
            aggregates.push(format!(
                "avg({length}({name})) as c{index}_average_length, min({length}({name})) as c{index}_min_length, \
                 max({length}({name})) as c{index}_max_length"
            ));
        }
    }

    let query = plain(&format!("select {} from {sample}", aggregates.join(", ")))?;

    Ok(statement::read_only(database, &query, 1)
        .await
        .map_err(ArtifactError::Text)?
        .rows
        .into_iter()
        .next()
        .unwrap_or_default())
}

async fn top_values(database: &mut Database, column: &str, sample: &str) -> Result<Vec<TopValue>, ArtifactError> {
    let query = plain(&format!(
        "select {column} as value, count(*) as occurrences from {sample} where {column} is not null \
         group by {column} order by occurrences desc, {column} limit {TOP_VALUES}"
    ))?;
    let read = statement::read_only(database, &query, TOP_VALUES)
        .await
        .map_err(ArtifactError::Text)?;

    Ok(read
        .rows
        .into_iter()
        .map(|mut row| TopValue {
            value: row.remove("value").unwrap_or(Json::Null),
            count: row.get("occurrences").and_then(as_u64).unwrap_or(0),
        })
        .collect())
}

/// The key a column forms on its own: the primary key first, then a unique index, then a foreign key.
fn key_of(table: &TableSchema, column: &str) -> Option<&'static str> {
    if table.primary_key.iter().any(|name| name == column) {
        Some("PK")
    } else if table
        .indexes
        .iter()
        .any(|index| index.unique && index.columns.len() == 1 && index.columns[0] == column)
    {
        Some("UQ")
    } else if table
        .foreign_keys
        .iter()
        .any(|key| key.columns.iter().any(|name| name == column))
    {
        Some("FK")
    } else {
        None
    }
}

async fn scalar(database: &mut Database, sql: &str) -> Result<Option<Json>, ArtifactError> {
    let read = statement::read_only(database, &plain(sql)?, 1)
        .await
        .map_err(ArtifactError::Text)?;

    Ok(read
        .rows
        .into_iter()
        .next()
        .and_then(|row| row.into_iter().next())
        .map(|(_, value)| value))
}

/// A statement of opendb, without parameters: names are quoted, so none of their characters reads as one.
fn plain(sql: &str) -> Result<BoundQuery, ArtifactError> {
    BoundQuery::new(sql, None).map_err(ArtifactError::Text)
}

/// A number the engine may give as text, like the decimals of MySQL.
fn as_f64(value: &Json) -> Option<f64> {
    value.as_f64().or_else(|| value.as_str()?.parse().ok())
}

fn as_u64(value: &Json) -> Option<u64> {
    value.as_u64().or_else(|| value.as_str()?.parse().ok())
}
