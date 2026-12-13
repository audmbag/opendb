//! The column types the designer offers, written by the schema builder of Laravel Rust for each engine, and how a
//! column described by the database is read back as one of them.

use std::sync::LazyLock;

use laravel::db::schema::{Blueprint, Column, ColumnDefinition};
use laravel::db::{self, sqlx::AssertSqlSafe};
use regex::Regex;

use crate::cloning::expression;
use crate::designer::{ColumnDesign, DefaultKind};

pub const TYPES: [&str; 25] = [
    "string",
    "char",
    "text",
    "mediumText",
    "longText",
    "tinyInteger",
    "smallInteger",
    "mediumInteger",
    "integer",
    "bigInteger",
    "decimal",
    "float",
    "double",
    "boolean",
    "date",
    "dateTime",
    "timestamp",
    "time",
    "year",
    "json",
    "jsonb",
    "uuid",
    "ulid",
    "binary",
    "enum",
];

pub const INTEGER_TYPES: [&str; 5] = ["tinyInteger", "smallInteger", "mediumInteger", "integer", "bigInteger"];

/// The type of a column of the database that the designer does not offer: the column is left as it is unless the
/// user gives it another type.
pub const CUSTOM: &str = "custom";

pub fn is_integer(kind: &str) -> bool {
    INTEGER_TYPES.contains(&kind)
}

/// The type of the designer a column of the database is read as, with its size, sign and options.
pub struct ReadType {
    pub kind: String,
    pub length: Option<u32>,
    pub precision: Option<u8>,
    pub scale: Option<u8>,
    pub unsigned: bool,
    pub options: Vec<String>,
}

static SIZE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\((\d+)(?:\s*,\s*(\d+))?\)").expect("the pattern of a size is valid"));

/// The type of the designer a column of the database is read as. A type it does not offer is kept as `custom`.
pub fn from_database(column: &Column) -> ReadType {
    let full = column.type_name.to_lowercase();
    let name = bare_name(&full);
    let size = SIZE.captures(&full);
    let number = |index: usize| {
        size.as_ref()
            .and_then(|size| size.get(index))
            .and_then(|digits| digits.as_str().parse::<u32>().ok())
    };

    let kind = match name.as_str() {
        "tinyint" if full.starts_with("tinyint(1)") => "boolean",
        "bool" | "boolean" => "boolean",
        "varchar" | "character varying" | "nvarchar" | "varchar2" => "string",
        "char" | "character" | "bpchar" | "nchar" => "char",
        "text" | "tinytext" | "clob" => "text",
        "mediumtext" => "mediumText",
        "longtext" => "longText",
        "tinyint" => "tinyInteger",
        "smallint" | "int2" | "smallserial" => "smallInteger",
        "mediumint" => "mediumInteger",
        "int" | "integer" | "int4" | "serial" => "integer",
        "bigint" | "int8" | "bigserial" => "bigInteger",
        "decimal" | "numeric" => "decimal",
        "float" | "real" | "float4" => "float",
        "double" | "double precision" | "float8" => "double",
        "date" => "date",
        "datetime" => "dateTime",
        name if name.starts_with("timestamp") => "timestamp",
        name if name.starts_with("time") => "time",
        "year" => "year",
        "json" => "json",
        "jsonb" => "jsonb",
        "uuid" => "uuid",
        "blob" | "bytea" | "binary" | "varbinary" | "tinyblob" | "mediumblob" | "longblob" => "binary",
        "enum" => "enum",
        _ => CUSTOM,
    };

    ReadType {
        kind: kind.to_owned(),
        length: matches!(kind, "string" | "char").then(|| number(1)).flatten(),
        precision: matches!(kind, "decimal" | "float" | "double")
            .then(|| number(1))
            .flatten()
            .and_then(|digits| u8::try_from(digits).ok()),
        scale: (kind == "decimal")
            .then(|| number(2))
            .flatten()
            .and_then(|digits| u8::try_from(digits).ok()),
        unsigned: full.contains("unsigned"),
        options: if kind == "enum" {
            expression::mysql_enum_labels(&column.type_name)
        } else {
            Vec::new()
        },
    }
}

/// The name of a type without its size and its attributes: `varchar` for `varchar(255)`, `int` for `int unsigned`.
fn bare_name(full: &str) -> String {
    let name = full.split('(').next().unwrap_or(full);
    let name = name
        .trim_end_matches(" zerofill")
        .trim_end_matches(" unsigned")
        .trim_end_matches(" zerofill");

    name.trim().to_owned()
}

static CURRENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:current_timestamp(?:\(\d*\))?|now\(\))$").expect("the pattern of the current time is valid")
});

static QUOTED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)^'(.*)'(::[\w\s]+)?$").expect("the pattern of a quoted value is valid"));

/// How the default of a column described by the database is shown in the designer.
pub fn default_from_database(default: Option<&str>) -> (DefaultKind, Option<String>) {
    let Some(raw) = default.filter(|raw| !raw.eq_ignore_ascii_case("null")) else {
        return (DefaultKind::None, None);
    };

    if CURRENT.is_match(raw) {
        return (DefaultKind::Current, None);
    }

    if let Some(quoted) = QUOTED.captures(raw) {
        return (DefaultKind::Value, Some(quoted[1].replace("''", "'")));
    }

    if raw.trim().parse::<f64>().is_ok() {
        return (DefaultKind::Value, Some(raw.to_owned()));
    }

    (DefaultKind::Expression, Some(raw.to_owned()))
}

/// Add the column to the blueprint with every attribute of the design: a changed column is written again whole.
pub fn define<'b>(table: &'b mut Blueprint, column: &ColumnDesign) -> &'b mut ColumnDefinition {
    let name = column.name.clone();
    let definition = match column.kind.as_str() {
        "string" => table.string(name).length(column.length.unwrap_or(255)),
        "char" => table.char(name).length(column.length.unwrap_or(255)),
        "text" => table.text(name),
        "mediumText" => table.medium_text(name),
        "longText" => table.long_text(name),
        "tinyInteger" => table.tiny_integer(name),
        "smallInteger" => table.small_integer(name),
        "mediumInteger" => table.medium_integer(name),
        "integer" => table.integer(name),
        "bigInteger" => table.big_integer(name),
        "decimal" => table.decimal(name, column.precision.unwrap_or(10), column.scale.unwrap_or(0)),
        "float" => table.float(name).precision(column.precision.unwrap_or(53)),
        "double" => table.double(name),
        "boolean" => table.boolean(name),
        "date" => table.date(name),
        "dateTime" => table.date_time(name).precision(0),
        "timestamp" => table.timestamp(name).precision(0),
        "time" => table.time(name).precision(0),
        "year" => table.year(name),
        "json" => table.json(name),
        "jsonb" => table.jsonb(name),
        "uuid" => table.uuid(name),
        "ulid" => table.ulid(name),
        "binary" => table.binary(name),
        "enum" => table.enumeration(name, column.options.clone()),
        // Checked by the validator: only a column left as it is keeps a type the designer does not offer.
        _ => table.text(name),
    };

    // MySQL alone has unsigned numbers, and Laravel Rust only for integers.
    if column.unsigned && is_integer(&column.kind) {
        definition.unsigned();
    }

    if column.auto_increment {
        definition.auto_increment();
    }

    if column.nullable {
        definition.nullable();
    }

    match column.default_kind {
        DefaultKind::Value => {
            definition.default(column.default.clone().unwrap_or_default());
        }
        DefaultKind::Current => {
            definition.use_current();
        }
        DefaultKind::Expression => {
            definition.default(db::raw!(AssertSqlSafe(column.default.clone().unwrap_or_default())));
        }
        DefaultKind::None => {}
    }

    definition
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_defaults_of_the_database_are_read_as_kinds() {
        assert_eq!(default_from_database(None), (DefaultKind::None, None));
        assert_eq!(default_from_database(Some("NULL")), (DefaultKind::None, None));
        assert_eq!(
            default_from_database(Some("CURRENT_TIMESTAMP")),
            (DefaultKind::Current, None)
        );
        assert_eq!(default_from_database(Some("now()")), (DefaultKind::Current, None));
        assert_eq!(
            default_from_database(Some("'it''s'::character varying")),
            (DefaultKind::Value, Some("it's".to_owned()))
        );
        assert_eq!(
            default_from_database(Some("0")),
            (DefaultKind::Value, Some("0".to_owned()))
        );
        assert_eq!(
            default_from_database(Some("nextval('users_id_seq'::regclass)")),
            (
                DefaultKind::Expression,
                Some("nextval('users_id_seq'::regclass)".to_owned())
            )
        );
    }

    #[test]
    fn the_names_of_types_lose_their_size_and_sign() {
        assert_eq!(bare_name("int unsigned"), "int");
        assert_eq!(bare_name("varchar(255)"), "varchar");
        assert_eq!(bare_name("timestamp(0) without time zone"), "timestamp");
        assert_eq!(bare_name("double precision"), "double precision");
    }
}
