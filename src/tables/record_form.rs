//! The form adding a row to a table, generated from the structure of its columns: the fields the user fills, the checks
//! of what they typed, and the row written with the values the database expects.

use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::ai::tools::bindings::BoundQuery;
use crate::ai::tools::statement;
use crate::cloning::connection::{Database, quote};
use crate::cloning::schema::{ColumnDefault, ColumnSchema, Family, Kind, TableSchema};
use crate::tables::TableError;
use crate::tables::rows::JsonRow;

/// The kind of value a field takes, and so the input that types it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldType {
    String,
    Text,
    Integer,
    Decimal,
    Boolean,
    Date,
    Datetime,
    Time,
    Json,
    Uuid,
    Enum,
    /// Bytes, typed in hexadecimal as the grid shows them.
    Binary,
    /// A geometry of MySQL, typed as its well-known text, such as `POINT(1 2)`.
    Geometry,
    /// A bit field of MySQL, typed as its bits, such as `0101`.
    Bits,
}

impl FieldType {
    /// The field of a column, or none for one whose values can't be typed.
    fn of(column: &ColumnSchema) -> Option<Self> {
        Some(match &column.kind {
            Kind::Boolean => Self::Boolean,
            kind if kind.is_integer() => Self::Integer,
            Kind::Decimal(_) | Kind::Float | Kind::Double => Self::Decimal,
            Kind::Text => Self::Text,
            Kind::Date => Self::Date,
            Kind::Time => Self::Time,
            Kind::DateTime | Kind::TimestampTz => Self::Datetime,
            Kind::Json => Self::Json,
            Kind::Uuid => Self::Uuid,
            Kind::Binary => Self::Binary,
            Kind::Geometry => Self::Geometry,
            Kind::Bits(_) => Self::Bits,
            Kind::Other if !column.labels.is_empty() => Self::Enum,
            _ => Self::String,
        })
    }

    /// Whether the value typed is not the one stored, but read by a function of the database: the grid, which
    /// shows only the beginning of long bytes, doesn't change it.
    pub fn is_encoded(self) -> bool {
        matches!(self, Self::Binary | Self::Geometry | Self::Bits)
    }

    /// Where a value of the field goes in a statement: `?`, or the function of the database reading what was typed.
    pub fn placeholder(self, family: Family) -> &'static str {
        match (self, family) {
            (Self::Binary, Family::Mysql) => "UNHEX(?)",
            (Self::Binary, Family::Postgres) => "decode(?, 'hex')",
            (Self::Binary, Family::Sqlite) => "unhex(?)",
            (Self::Geometry, _) => "ST_GeomFromText(?)",
            (Self::Bits, _) => "CAST(CONV(?, 2, 10) AS UNSIGNED)",
            _ => "?",
        }
    }
}

/// A field of the form, for one column of the table.
#[derive(Clone, Debug, Serialize)]
pub struct RecordField {
    pub name: String,
    #[serde(rename = "type")]
    pub field_type: FieldType,
    /// The type as the database declares it.
    pub db_type: String,
    /// A column that takes no null and has no default must be filled.
    pub required: bool,
    pub nullable: bool,
    /// The default of the column, unquoted, or the expression the database computes, such as CURRENT_TIMESTAMP.
    pub default: Option<String>,
    pub max_length: Option<u32>,
    pub options: Option<Vec<String>>,
    /// The column alone is a unique key: a value already taken is refused before the row is written.
    pub unique: bool,
    /// The row of another table the column alone references: a value naming none is refused.
    pub references: Option<Reference>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Reference {
    pub table: String,
    pub column: String,
}

/// The form of a table: a field for each column the user may fill. A column the database fills itself, numbered or
/// generated, has none.
#[derive(Clone, Debug, Serialize)]
pub struct RecordForm {
    pub table: String,
    pub fields: Vec<RecordField>,
    /// The column the database numbers, whose value the new row reads back.
    #[serde(skip)]
    numbered_column: Option<String>,
    #[serde(skip)]
    primary_key: Vec<String>,
}

/// Why the values the user submitted can't be written: a message for each field, the key of its translation or a JSON
/// `{key, params}`, or the error of the database.
#[derive(Debug)]
pub enum RecordError {
    Invalid(Vec<(String, String)>),
    Table(TableError),
}

impl From<TableError> for RecordError {
    fn from(error: TableError) -> Self {
        Self::Table(error)
    }
}

impl From<laravel::db::sqlx::Error> for RecordError {
    fn from(error: laravel::db::sqlx::Error) -> Self {
        Self::Table(error.into())
    }
}

static DECIMAL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[+-]?(\d+\.?\d*|\.\d+)([eE][+-]?\d+)?$").expect("the pattern is valid"));
static DATE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(\d{4})-(\d{2})-(\d{2})$").expect("the pattern is valid"));
static DATE_TIME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(\d{4}-\d{2}-\d{2})(?:[T ](\d{1,2}):(\d{2})(?::(\d{2})(?:\.\d+)?)?)?$").expect("the pattern is valid")
});
static TIME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(\d{1,2}):(\d{2})(?::(\d{2})(?:\.\d+)?)?$").expect("the pattern is valid"));

impl RecordForm {
    pub fn of(table: &TableSchema) -> Self {
        let mut numbered_column = None;
        let mut fields = Vec::new();

        for column in &table.columns {
            if column.auto_increment {
                numbered_column = Some(column.name.clone());

                continue;
            }

            fields.extend(RecordField::of(table, column));
        }

        Self {
            table: table.name.clone(),
            fields,
            numbered_column,
            primary_key: table.primary_key.clone(),
        }
    }

    /// Check the values the user submitted, and give them as the database expects them. An optional field left empty
    /// is left out, so that the default of its column applies; a value for no field is ignored.
    pub async fn validate(
        &self,
        database: &mut Database,
        input: &Map<String, Value>,
    ) -> Result<Map<String, Value>, RecordError> {
        let mut values = Map::new();
        let mut errors = Vec::new();

        for field in &self.fields {
            let given = input.get(&field.name).filter(|value| !is_empty(value));

            let Some(given) = given else {
                if field.required {
                    errors.push((field.name.clone(), "validation.required".to_owned()));
                }

                continue;
            };

            match normalized(field, given) {
                Ok(value) => {
                    values.insert(field.name.clone(), value);
                }
                Err(message) => errors.push((field.name.clone(), message)),
            }
        }

        if !errors.is_empty() {
            return Err(RecordError::Invalid(errors));
        }

        for field in &self.fields {
            let Some(value) = values.get(&field.name) else {
                continue;
            };

            let placeholder = field.field_type.placeholder(database.family());

            if field.unique && holds(database, &self.table, &field.name, placeholder, value, None).await? {
                errors.push((field.name.clone(), "validation.unique".to_owned()));
            }

            if let Some(reference) = &field.references
                && !holds(database, &reference.table, &reference.column, placeholder, value, None).await?
            {
                errors.push((field.name.clone(), "validation.exists".to_owned()));
            }
        }

        if errors.is_empty() {
            Ok(values)
        } else {
            Err(RecordError::Invalid(errors))
        }
    }

    /// Write the row with the checked values, and give it as the database wrote it, its defaults and numbered key
    /// included. MySQL, which can't give back the row it writes, gives the row read again by its key, or else the
    /// values written.
    pub async fn insert(&self, database: &mut Database, values: &Map<String, Value>) -> Result<JsonRow, TableError> {
        let family = database.family();
        let filled: Vec<(&String, &Value, &RecordField)> = values
            .iter()
            .filter_map(|(name, value)| Some((name, value, self.fields.iter().find(|field| &field.name == name)?)))
            .collect();
        let table = quote(family, &self.table);
        let mut sql = if filled.is_empty() {
            match family {
                Family::Mysql => format!("INSERT INTO {table} () VALUES ()"),
                Family::Postgres | Family::Sqlite => format!("INSERT INTO {table} DEFAULT VALUES"),
            }
        } else {
            let columns: Vec<String> = filled.iter().map(|(name, ..)| quote(family, name)).collect();
            let placeholders: Vec<&str> = filled
                .iter()
                .map(|(.., field)| field.field_type.placeholder(family))
                .collect();
            let placeholders = placeholders.join(", ");

            format!("INSERT INTO {table} ({}) VALUES ({placeholders})", columns.join(", "))
        };
        let bindings = Value::Array(filled.iter().map(|(_, value, _)| (*value).clone()).collect());

        if family != Family::Mysql {
            sql.push_str(" RETURNING *");
        }

        let query = BoundQuery::new(&sql, Some(&bindings)).map_err(TableError::Query)?;
        let inserted = statement::insert(database, &query).await?;

        if let Some(row) = inserted.row {
            return Ok(row);
        }

        let mut written: JsonRow = filled
            .into_iter()
            .map(|(name, value, _)| (name.clone(), value.clone()))
            .collect();
        let key: Option<Vec<(String, Value)>> = match (&self.numbered_column, inserted.last_insert_id) {
            (Some(column), Some(id)) if id > 0 => Some(vec![(column.clone(), json!(id))]),
            _ if !self.primary_key.is_empty() => self
                .primary_key
                .iter()
                .map(|column| Some((column.clone(), written.get(column)?.clone())))
                .collect(),
            _ => None,
        };

        if let Some(key) = key {
            let conditions: Vec<String> = key
                .iter()
                .map(|(column, _)| format!("{} = ?", quote(family, column)))
                .collect();
            let sql = format!("SELECT * FROM {table} WHERE {}", conditions.join(" AND "));
            let bindings = Value::Array(key.iter().map(|(_, value)| value.clone()).collect());
            let query = BoundQuery::new(&sql, Some(&bindings)).map_err(TableError::Query)?;

            if let Some(row) = statement::read_only(database, &query, 1)
                .await
                .map_err(TableError::Query)?
                .rows
                .pop()
            {
                return Ok(row);
            }

            for (column, value) in key {
                written.entry(column).or_insert(value);
            }
        }

        Ok(written)
    }
}

impl RecordField {
    /// The field of a column the user may fill, or none for one the database computes or whose values can't be typed.
    pub fn of(table: &TableSchema, column: &ColumnSchema) -> Option<Self> {
        if column.generated.is_some() {
            return None;
        }

        let field_type = FieldType::of(column)?;
        let single_column = |columns: &[String]| columns == [column.name.clone()];
        // A partial index, or one on an expression, doesn't make its column unique in the whole table.
        let unique = single_column(&table.primary_key)
            || table
                .indexes
                .iter()
                .any(|index| index.unique && index.definition.is_none() && single_column(&index.columns));
        let default = default_text(column.default.as_ref());
        let references = table
            .foreign_keys
            .iter()
            .find(|key| single_column(&key.columns))
            .and_then(|key| {
                Some(Reference {
                    table: key.referenced_table.clone(),
                    column: key.referenced_columns.first()?.clone(),
                })
            });

        Some(Self {
            required: !column.nullable && default.is_none(),
            nullable: column.nullable,
            default,
            max_length: match (&column.kind, field_type) {
                (Kind::Char(length) | Kind::Varchar(length), FieldType::String) => *length,
                (Kind::Bits(length), _) => Some(*length),
                _ => None,
            },
            options: (field_type == FieldType::Enum).then(|| column.labels.clone()),
            unique,
            references,
            name: column.name.clone(),
            field_type,
            db_type: column.native.clone(),
        })
    }

    /// Whether an empty text is a value of the field rather than no value.
    pub fn is_textual(&self) -> bool {
        matches!(self.field_type, FieldType::String | FieldType::Text | FieldType::Enum)
    }
}

/// Whether a row of the table holds the value in the column, as the database compares them, the row with the given key
/// left out. The placeholder is the one of the value's field.
pub async fn holds(
    database: &mut Database,
    table: &str,
    column: &str,
    placeholder: &str,
    value: &Value,
    except: Option<&Map<String, Value>>,
) -> Result<bool, TableError> {
    let family = database.family();
    let mut sql = format!(
        "SELECT 1 FROM {} WHERE {} = {placeholder}",
        quote(family, table),
        quote(family, column)
    );
    let mut values = vec![value.clone()];

    if let Some(key) = except.filter(|key| !key.is_empty()) {
        let conditions: Vec<String> = key.keys().map(|name| format!("{} = ?", quote(family, name))).collect();

        sql.push_str(&format!(" AND NOT ({})", conditions.join(" AND ")));
        values.extend(key.values().cloned());
    }

    let query = BoundQuery::new(&sql, Some(&Value::Array(values))).map_err(TableError::Query)?;

    Ok(!statement::read_only(database, &query, 1)
        .await
        .map_err(TableError::Query)?
        .rows
        .is_empty())
}

/// The default of a column as the form shows it, none for a column without one or whose default is null.
fn default_text(default: Option<&ColumnDefault>) -> Option<String> {
    match default? {
        ColumnDefault::Null => None,
        ColumnDefault::Text(text) => Some(text.clone()),
        ColumnDefault::Number(number) => Some(number.clone()),
        ColumnDefault::Bool(value) => Some(value.to_string()),
        ColumnDefault::CurrentTimestamp => Some("CURRENT_TIMESTAMP".to_owned()),
        ColumnDefault::Expression(expression) => Some(expression.clone()),
    }
}

/// A field left empty: no value, or a text of spaces.
fn is_empty(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(text) => text.trim().is_empty(),
        _ => false,
    }
}

/// The value as the database expects it, or the message saying why it isn't one the field takes.
pub fn normalized(field: &RecordField, value: &Value) -> Result<Value, String> {
    let text = match value {
        Value::String(text) => Some(text.trim()),
        _ => None,
    };
    let number_text = match value {
        Value::Number(number) => Some(number.to_string()),
        _ => text.map(str::to_owned),
    };
    let invalid = |key: &str| Err(key.to_owned());

    match field.field_type {
        FieldType::Integer => {
            let Some(number) = number_text else {
                return invalid("validation.integer");
            };

            number
                .parse::<i64>()
                .map(Value::from)
                .or_else(|_| number.parse::<u64>().map(Value::from))
                .or_else(|_| invalid("validation.integer"))
        }
        FieldType::Decimal => match number_text {
            Some(number) if DECIMAL.is_match(&number) => Ok(Value::String(number)),
            _ => invalid("validation.numeric"),
        },
        FieldType::Boolean => match (value, text.map(str::to_lowercase).as_deref()) {
            (Value::Bool(value), _) => Ok(Value::Bool(*value)),
            (_, Some("1" | "true" | "on" | "yes")) => Ok(Value::Bool(true)),
            (_, Some("0" | "false" | "off" | "no")) => Ok(Value::Bool(false)),
            (Value::Number(number), _) if number.as_u64() == Some(1) => Ok(Value::Bool(true)),
            (Value::Number(number), _) if number.as_u64() == Some(0) => Ok(Value::Bool(false)),
            _ => invalid("validation.boolean"),
        },
        FieldType::Date => text
            .and_then(date)
            .map(Value::String)
            .ok_or_else(|| "validation.date".to_owned()),
        FieldType::Datetime => text
            .and_then(date_time)
            .map(Value::String)
            .ok_or_else(|| "validation.date".to_owned()),
        FieldType::Time => text
            .and_then(time)
            .map(Value::String)
            .ok_or_else(|| json!({ "key": "validation.date_format", "params": { "format": "HH:MM" } }).to_string()),
        FieldType::Json => match text {
            Some(text) if serde_json::from_str::<Value>(text).is_ok() => Ok(Value::String(text.to_owned())),
            Some(_) => invalid("validation.json"),
            // A model giving a known value as an object rather than as its text.
            None => Ok(Value::String(value.to_string())),
        },
        FieldType::Uuid => match text {
            Some(text) if laravel::str::Uuid::parse_str(text).is_ok() => Ok(Value::String(text.to_owned())),
            _ => invalid("validation.uuid"),
        },
        FieldType::Enum => match text {
            Some(text)
                if field
                    .options
                    .as_deref()
                    .unwrap_or_default()
                    .iter()
                    .any(|option| option == text) =>
            {
                Ok(Value::String(text.to_owned()))
            }
            _ => invalid("validation.in"),
        },
        FieldType::Binary => {
            let hexadecimal = text.map(|text| {
                text.strip_prefix("0x")
                    .or_else(|| text.strip_prefix("0X"))
                    .or_else(|| text.strip_prefix("\\x"))
                    .unwrap_or(text)
            });

            match hexadecimal {
                Some(hexadecimal)
                    if hexadecimal.len() % 2 == 0 && hexadecimal.bytes().all(|byte| byte.is_ascii_hexdigit()) =>
                {
                    Ok(Value::String(hexadecimal.to_ascii_lowercase()))
                }
                _ => invalid("tables.records.errors.binary"),
            }
        }
        FieldType::Geometry => match text {
            Some(text) => Ok(Value::String(text.to_owned())),
            None => invalid("validation.string"),
        },
        FieldType::Bits => {
            let bits = match value {
                Value::Number(number) => number.to_string(),
                _ => text.unwrap_or_default().to_owned(),
            };
            let max = field.max_length.unwrap_or(64);

            if bits.is_empty() || !bits.bytes().all(|byte| matches!(byte, b'0' | b'1')) {
                invalid("tables.records.errors.bits")
            } else if bits.trim_start_matches('0').len() > max as usize {
                Err(json!({ "key": "validation.max.string", "params": { "max": max } }).to_string())
            } else {
                Ok(Value::String(bits))
            }
        }
        FieldType::String | FieldType::Text => {
            // The text as the user typed it, its spaces included.
            let text = match value {
                Value::String(text) => text.clone(),
                Value::Number(number) => number.to_string(),
                _ => return invalid("validation.string"),
            };

            match field.max_length {
                Some(max) if text.chars().count() > max as usize => {
                    Err(json!({ "key": "validation.max.string", "params": { "max": max } }).to_string())
                }
                _ => Ok(Value::String(text)),
            }
        }
    }
}

/// A date of the calendar, written `YYYY-MM-DD`.
fn date(text: &str) -> Option<String> {
    let parts = DATE.captures(text)?;
    let number = |index: usize| parts[index].parse::<u32>().ok();
    let (year, month, day) = (number(1)?, number(2)?, number(3)?);
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return None,
    };

    (1..=days).contains(&day).then(|| text.to_owned())
}

/// A date and a time, the time being midnight when only the date is given, written `YYYY-MM-DD HH:MM:SS`.
fn date_time(text: &str) -> Option<String> {
    let parts = DATE_TIME.captures(text)?;
    let day = date(&parts[1])?;
    let time = match parts.get(2) {
        Some(_) => clock(
            &parts[2],
            &parts[3],
            parts.get(4).map_or("00", |seconds| seconds.as_str()),
        )?,
        None => "00:00:00".to_owned(),
    };

    Some(format!("{day} {time}"))
}

/// A time of the day, written `HH:MM:SS`.
fn time(text: &str) -> Option<String> {
    let parts = TIME.captures(text)?;

    clock(
        &parts[1],
        &parts[2],
        parts.get(3).map_or("00", |seconds| seconds.as_str()),
    )
}

fn clock(hours: &str, minutes: &str, seconds: &str) -> Option<String> {
    let (hours, minutes, seconds) = (
        hours.parse::<u8>().ok()?,
        minutes.parse::<u8>().ok()?,
        seconds.parse::<u8>().ok()?,
    );

    (hours < 24 && minutes < 60 && seconds < 60).then(|| format!("{hours:02}:{minutes:02}:{seconds:02}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(field_type: FieldType) -> RecordField {
        RecordField {
            name: "value".to_owned(),
            field_type,
            db_type: String::new(),
            required: false,
            nullable: true,
            default: None,
            max_length: None,
            options: Some(vec!["draft".to_owned(), "sent".to_owned()]),
            unique: false,
            references: None,
        }
    }

    #[test]
    fn values_are_written_as_the_database_expects_them() {
        let cases = [
            (FieldType::Integer, json!(" 42 "), Ok(json!(42))),
            (
                FieldType::Integer,
                json!("18446744073709551615"),
                Ok(json!(18_446_744_073_709_551_615_u64)),
            ),
            (FieldType::Integer, json!("4.2"), Err("validation.integer")),
            (FieldType::Decimal, json!("12.50"), Ok(json!("12.50"))),
            (FieldType::Decimal, json!("NaN"), Err("validation.numeric")),
            (FieldType::Boolean, json!(true), Ok(json!(true))),
            (FieldType::Boolean, json!("0"), Ok(json!(false))),
            (FieldType::Boolean, json!("maybe"), Err("validation.boolean")),
            (FieldType::Date, json!("2026-02-28"), Ok(json!("2026-02-28"))),
            (FieldType::Date, json!("2026-02-30"), Err("validation.date")),
            (
                FieldType::Datetime,
                json!("2026-12-08T09:05"),
                Ok(json!("2026-12-08 09:05:00")),
            ),
            (FieldType::Datetime, json!("2026-12-08 25:00"), Err("validation.date")),
            (FieldType::Time, json!("9:30"), Ok(json!("09:30:00"))),
            (FieldType::Json, json!("{\"a\": 1}"), Ok(json!("{\"a\": 1}"))),
            (FieldType::Json, json!("{a: 1}"), Err("validation.json")),
            (FieldType::Uuid, json!("not-a-uuid"), Err("validation.uuid")),
            (FieldType::Enum, json!("sent"), Ok(json!("sent"))),
            (FieldType::Enum, json!("lost"), Err("validation.in")),
            (FieldType::String, json!(" spaced "), Ok(json!(" spaced "))),
            (FieldType::Binary, json!("0x1F2a"), Ok(json!("1f2a"))),
            (FieldType::Binary, json!("\\x00ff"), Ok(json!("00ff"))),
            (FieldType::Binary, json!("abc"), Err("tables.records.errors.binary")),
            (FieldType::Binary, json!("0xzz"), Err("tables.records.errors.binary")),
            (FieldType::Geometry, json!(" POINT(1 2) "), Ok(json!("POINT(1 2)"))),
            (FieldType::Bits, json!("0101"), Ok(json!("0101"))),
            (FieldType::Bits, json!(101), Ok(json!("101"))),
            (FieldType::Bits, json!("0102"), Err("tables.records.errors.bits")),
        ];

        for (field_type, given, expected) in cases {
            assert_eq!(
                normalized(&field(field_type), &given),
                expected.map_err(str::to_owned),
                "{field_type:?} {given}"
            );
        }

        let mut bits = field(FieldType::Bits);
        bits.max_length = Some(3);

        assert_eq!(normalized(&bits, &json!("00101")), Ok(json!("00101")));
        assert_eq!(
            normalized(&bits, &json!("1010")),
            Err(json!({ "key": "validation.max.string", "params": { "max": 3 } }).to_string())
        );

        let mut short = field(FieldType::String);
        short.max_length = Some(3);

        assert_eq!(
            normalized(&short, &json!("abcd")),
            Err(json!({ "key": "validation.max.string", "params": { "max": 3 } }).to_string())
        );
        assert!(normalized(&field(FieldType::Time), &json!("24:00")).is_err());
    }
}
