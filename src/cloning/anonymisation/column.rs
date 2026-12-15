//! What a column of the source allows: its category, its bounds, and the strategies that keep its copy valid.

use serde::{Deserialize, Serialize};

use crate::cloning::anonymisation::remapping::{self, KeyKind};
use crate::cloning::schema::{ColumnSchema, DatabaseSchema, Kind, TableSchema};

/// The largest integer the page handles exactly, as JavaScript's numbers.
pub const SAFE_INTEGER: i64 = 9_007_199_254_740_991;

/// How a column is anonymised, in the order the page lists them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Strategy {
    Keep,
    Fake,
    Hash,
    Mask,
    Null,
    Static,
    /// New values for a primary key, which the foreign keys that reference it follow.
    Remapping,
}

/// What a column holds, as the anonymisation sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Category {
    Text,
    Uuid,
    Integer,
    Decimal,
    Boolean,
    Date,
    Time,
    DateTime,
    Json,
    Binary,
    /// A type of the source engine alone, such as an enum or an array.
    Other,
}

/// A column of the source, with what its table says of it.
pub struct ColumnInfo<'a> {
    pub column: &'a ColumnSchema,
    pub primary_key: bool,
    /// The whole primary key of its table, alone.
    pub sole_primary_key: bool,
    /// A foreign key, or a column that references a key by its name or as a polymorphic relation does.
    pub foreign_key: bool,
    /// Alone in a unique index, other than the primary key.
    pub unique: bool,
}

impl<'a> ColumnInfo<'a> {
    pub fn of(schema: &DatabaseSchema, table: &TableSchema, column: &'a ColumnSchema) -> Self {
        let name = column.name.as_str();

        Self {
            column,
            primary_key: table.primary_key.iter().any(|key| key == name),
            sole_primary_key: table.primary_key.len() == 1 && table.primary_key[0] == name,
            foreign_key: table
                .foreign_keys
                .iter()
                .any(|key| key.columns.iter().any(|column| column == name))
                || remapping::reference(schema, &table.name, name).is_some(),
            unique: table.indexes.iter().any(|index| {
                index.unique
                    && index
                        .compared_columns
                        .as_deref()
                        .is_some_and(|columns| columns == [name])
            }),
        }
    }

    pub fn nullable(&self) -> bool {
        self.column.nullable
    }

    pub fn category(&self) -> Category {
        match &self.column.kind {
            Kind::Boolean => Category::Boolean,
            Kind::SmallInt | Kind::Integer | Kind::BigInt | Kind::UnsignedBigInt => Category::Integer,
            Kind::Decimal(_) | Kind::Float | Kind::Double => Category::Decimal,
            Kind::Char(_) | Kind::Varchar(_) | Kind::Text => Category::Text,
            Kind::Uuid => Category::Uuid,
            // Only their own bytes, or NULL, fit a spatial or bit column.
            Kind::Binary | Kind::Geometry | Kind::Bits(_) => Category::Binary,
            Kind::Date => Category::Date,
            Kind::Time | Kind::Duration => Category::Time,
            Kind::DateTime | Kind::TimestampTz => Category::DateTime,
            Kind::Json => Category::Json,
            Kind::Other => Category::Other,
        }
    }

    /// The name of the declared type, lowercase and without its size: `int`, `varchar`, `tinytext`.
    fn base_type(&self) -> String {
        self.column
            .native
            .to_lowercase()
            .chars()
            .take_while(|character| character.is_ascii_alphabetic())
            .collect()
    }

    fn unsigned(&self) -> bool {
        self.column.native.to_lowercase().contains("unsigned")
    }

    /// The most characters a text column takes, if it says so.
    pub fn max_length(&self) -> Option<u32> {
        match &self.column.kind {
            Kind::Char(length) | Kind::Varchar(length) => *length,
            Kind::Text if self.base_type() == "tinytext" => Some(255),
            Kind::Uuid => Some(36),
            _ => None,
        }
    }

    /// The smallest and largest values of an integer column, within what the page handles exactly.
    pub fn integer_range(&self) -> Option<(i64, i64)> {
        if self.category() != Category::Integer {
            return None;
        }

        let unsigned = self.unsigned();
        let bits: u32 = match (self.base_type().as_str(), &self.column.kind) {
            ("year", _) => return Some((1901, 2155)),
            ("tinyint", _) => 8,
            ("smallint", _) => 16,
            ("mediumint", _) => 24,
            (_, Kind::SmallInt) => 16,
            (_, Kind::Integer) => 32,
            ("int" | "integer", Kind::BigInt) if unsigned => 32,
            _ => 64,
        };
        let (low, high) = match (bits, unsigned) {
            (64, true) => (0, i64::MAX),
            (64, false) => (i64::MIN, i64::MAX),
            (bits, true) => (0, (1_i64 << bits) - 1),
            (bits, false) => (-(1_i64 << (bits - 1)), (1_i64 << (bits - 1)) - 1),
        };

        Some((low.max(-SAFE_INTEGER), high.min(SAFE_INTEGER)))
    }

    /// The digits and the decimals of a decimal column that declares them.
    pub fn decimal_precision(&self) -> Option<(u32, u32)> {
        match self.column.kind {
            Kind::Decimal(precision) => precision,
            _ => None,
        }
    }

    /// The bounds of a numeric column: those of its type, or of its digits.
    pub fn numeric_bounds(&self) -> (Option<f64>, Option<f64>) {
        if self.category() == Category::Boolean {
            return (Some(0.0), Some(1.0));
        }

        if let Some((low, high)) = self.integer_range() {
            return (Some(low as f64), Some(high as f64));
        }

        match self.decimal_precision() {
            Some((digits, scale)) => {
                let high =
                    (10_f64.powi(digits as i32 - scale as i32) - 10_f64.powi(-(scale as i32))).min(SAFE_INTEGER as f64);

                (Some(if self.unsigned() { 0.0 } else { -high }), Some(high))
            }
            None => (None, None),
        }
    }

    /// The strategies that keep the copy of the column valid. A key keeps its values, or for a column of a primary
    /// key, gets new ones: a foreign key follows the primary key it references.
    pub fn strategies(&self) -> Vec<Strategy> {
        use Strategy::*;

        if self.primary_key {
            return match self.remapped_as().is_some() {
                true => vec![Keep, Remapping],
                false => vec![Keep],
            };
        }

        if self.foreign_key {
            return match self.nullable() {
                true => vec![Keep, Null],
                false => vec![Keep],
            };
        }

        let candidates: &[Strategy] = match self.category() {
            Category::Text if self.hash_fits() => &[Keep, Fake, Hash, Mask, Null, Static],
            Category::Text => &[Keep, Fake, Mask, Null, Static],
            Category::Uuid => &[Keep, Fake, Null],
            Category::Integer
            | Category::Decimal
            | Category::Boolean
            | Category::Date
            | Category::Time
            | Category::DateTime => &[Keep, Fake, Null, Static],
            Category::Json | Category::Other => &[Keep, Null, Static],
            Category::Binary => &[Keep, Null],
        };

        // A unique column takes no strategy that repeats values: a fixed value, a mask that leaves the same visible
        // characters, or a fake boolean. A fake value is drawn again when it repeats one.
        candidates
            .iter()
            .copied()
            .filter(|strategy| match strategy {
                Null => self.nullable(),
                Static | Mask => !self.unique,
                Fake => !(self.unique && self.category() == Category::Boolean),
                _ => true,
            })
            .collect()
    }

    /// What the new values of the column are, if it can be remapped: a column of a primary key that doesn't follow
    /// another table's key, of integers that may start at 1, of uuids or of texts. Each column of a composite key is
    /// remapped on its own, which keeps its rows distinct.
    pub fn remapped_as(&self) -> Option<KeyKind> {
        if !self.primary_key || self.foreign_key {
            return None;
        }

        match self.category() {
            Category::Integer if self.integer_range().is_some_and(|(low, _)| low <= 1) => Some(KeyKind::Integer),
            Category::Uuid => Some(KeyKind::Uuid),
            Category::Text => Some(KeyKind::Text),
            _ => None,
        }
    }

    /// Whether the page proposes to remap the column: a key alone in its table, that numbers its rows or holds
    /// identifiers drawn at random, as uuids and ULIDs, rather than codes that mean something, such as a country's.
    pub fn proposes_remapping(&self) -> bool {
        self.sole_primary_key
            && match self.remapped_as() {
                Some(KeyKind::Integer | KeyKind::Uuid) => true,
                Some(KeyKind::Text) => matches!(self.column.kind, Kind::Char(Some(26 | 36))),
                None => false,
            }
    }

    /// Whether the shortest of the hashes, MD5's 32 characters, fits in the column.
    fn hash_fits(&self) -> bool {
        self.max_length().is_none_or(|length| length >= 32)
    }
}
