//! The anonymisation of a cloning: what each column of the copy becomes. The page proposes a transformation for the
//! personal data it recognizes, the user changes them, then each row is transformed on its way to the target.

pub mod column;
pub mod faker;
pub mod matchers;
mod proposal;
pub mod remapping;

use std::collections::HashMap;

use md5::Md5;
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};
use sha1::Sha1;
use sha2::{Digest, Sha256, Sha512};

use crate::cloning::connection::Database;
use crate::cloning::copy::Value;
use crate::cloning::schema::DatabaseSchema;
use column::{Category, ColumnInfo, Strategy};
use faker::{Fake, FakerMethod, Generator, Locale};
use remapping::{KeyKind, KeyMap};

pub use proposal::{Proposal, propose};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum HashAlgorithm {
    Sha256,
    Sha512,
    Sha1,
    Md5,
}

impl HashAlgorithm {
    /// The length of its hexadecimal digest.
    fn length(self) -> u32 {
        match self {
            Self::Sha256 => 64,
            Self::Sha512 => 128,
            Self::Sha1 => 40,
            Self::Md5 => 32,
        }
    }

    fn digest(self, salt: &str, value: &str) -> String {
        fn hex(bytes: &[u8]) -> String {
            bytes.iter().map(|byte| format!("{byte:02x}")).collect()
        }

        macro_rules! digest {
            ($hasher:ty) => {{
                let mut hasher = <$hasher>::new();

                hasher.update(salt.as_bytes());
                hasher.update(value.as_bytes());
                hex(&hasher.finalize())
            }};
        }

        match self {
            Self::Sha256 => digest!(Sha256),
            Self::Sha512 => digest!(Sha512),
            Self::Sha1 => digest!(Sha1),
            Self::Md5 => digest!(Md5),
        }
    }
}

/// What a column of the copy becomes, as the page sends it.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(tag = "strategy", rename_all = "lowercase")]
pub enum Transformation {
    Keep,
    Null,
    Static {
        value: Json,
    },
    Fake {
        #[serde(rename = "fakerMethod")]
        method: FakerMethod,
        #[serde(rename = "fakerArguments", default)]
        arguments: Vec<Json>,
    },
    Hash {
        algorithm: HashAlgorithm,
    },
    Mask {
        #[serde(rename = "visibleChars")]
        visible_chars: u32,
        #[serde(rename = "maskChar")]
        mask_char: String,
        #[serde(rename = "preserveFormat")]
        preserve_format: bool,
    },
    Remapping,
}

impl Transformation {
    pub fn strategy(&self) -> Strategy {
        match self {
            Self::Keep => Strategy::Keep,
            Self::Null => Strategy::Null,
            Self::Static { .. } => Strategy::Static,
            Self::Fake { .. } => Strategy::Fake,
            Self::Hash { .. } => Strategy::Hash,
            Self::Mask { .. } => Strategy::Mask,
            Self::Remapping => Strategy::Remapping,
        }
    }
}

/// Why the transformation of a column was refused.
#[derive(Debug)]
pub enum Reason {
    UnknownTable,
    UnknownColumn,
    Invalid,
    Strategy(Strategy),
    Method(FakerMethod),
    Argument(&'static str),
    HashLength,
    StaticValue,
    MaskChar,
}

#[derive(Debug)]
pub struct AnonymisationError {
    pub table: String,
    pub column: Option<String>,
    pub reason: Reason,
}

impl AnonymisationError {
    /// The field the page shows the error on.
    pub fn field(&self) -> String {
        match &self.column {
            Some(column) => format!("anonymisation.tables.{}.{column}", self.table),
            None => format!("anonymisation.tables.{}", self.table),
        }
    }

    /// The message, a key of lang/ with its parameters, as the page translates them.
    pub fn message(&self) -> String {
        let label = |key: String| json!({ "key": key });
        let (reason, extra) = match &self.reason {
            Reason::UnknownTable => ("unknown_table", json!({})),
            Reason::UnknownColumn => ("unknown_column", json!({})),
            Reason::Invalid => ("invalid", json!({})),
            Reason::Strategy(strategy) => (
                "strategy",
                json!({ "strategy": label(format!("cloning.strategies.{}", json!(strategy).as_str().unwrap_or(""))) }),
            ),
            Reason::Method(method) => ("method", json!({ "method": json!(method) })),
            Reason::Argument(parameter) => (
                "argument",
                json!({ "parameter": label(format!("cloning.faker.parameters.{parameter}")) }),
            ),
            Reason::HashLength => ("hash_length", json!({})),
            Reason::StaticValue => ("static_value", json!({})),
            Reason::MaskChar => ("mask_char", json!({})),
        };
        let mut params = json!({ "table": self.table, "column": self.column.clone().unwrap_or_default() });

        if let (Some(params), Some(extra)) = (params.as_object_mut(), extra.as_object()) {
            params.extend(extra.clone());
        }

        json!({ "key": format!("requests.cloning.anonymisation.{reason}"), "params": params }).to_string()
    }
}

/// The transformation of a column, checked against the column.
#[derive(Debug)]
enum Rule {
    Null,
    Static(Value),
    Fake {
        fake: Fake,
        max_length: Option<usize>,
    },
    Hash(HashAlgorithm),
    Mask {
        visible: usize,
        character: char,
        preserve_format: bool,
    },
}

impl Rule {
    /// The rule of the transformation, or why the column refuses it; none for a column kept as it is.
    fn new(transformation: &Transformation, info: &ColumnInfo) -> Result<Option<Self>, Reason> {
        let strategy = transformation.strategy();

        if !info.strategies().contains(&strategy) {
            return Err(Reason::Strategy(strategy));
        }

        Ok(Some(match transformation {
            // A remapping is no rule of its own column: its keys, and those that reference them, are renewed together.
            Transformation::Keep | Transformation::Remapping => return Ok(None),
            Transformation::Null => Rule::Null,
            Transformation::Static { value } => Rule::Static(static_value(value, info).ok_or(Reason::StaticValue)?),
            Transformation::Fake { method, arguments } => {
                if !method.fits(info.category()) {
                    return Err(Reason::Method(*method));
                }

                Rule::Fake {
                    fake: Fake::new(*method, arguments, info).map_err(|error| Reason::Argument(error.parameter))?,
                    max_length: match info.category() {
                        Category::Text => info.max_length().map(|length| length as usize),
                        _ => None,
                    },
                }
            }
            Transformation::Hash { algorithm } => {
                if info.max_length().is_some_and(|length| length < algorithm.length()) {
                    return Err(Reason::HashLength);
                }

                Rule::Hash(*algorithm)
            }
            Transformation::Mask {
                visible_chars,
                mask_char,
                preserve_format,
            } => {
                let mut characters = mask_char.chars();
                let (Some(character), None) = (characters.next(), characters.next()) else {
                    return Err(Reason::MaskChar);
                };

                Rule::Mask {
                    visible: *visible_chars as usize,
                    character,
                    preserve_format: *preserve_format,
                }
            }
        }))
    }

    /// The value of the copy. A null stays null: there is nothing to hide, and no data to invent.
    fn apply(&self, value: Value, generator: &mut Generator, salt: &str) -> Value {
        if value == Value::Null {
            return value;
        }

        match self {
            Rule::Null => Value::Null,
            Rule::Static(value) => value.clone(),
            Rule::Fake { fake, max_length } => match (fake.generate(generator), max_length) {
                (Value::Text(text), Some(length)) if text.chars().count() > *length => {
                    Value::Text(text.chars().take(*length).collect())
                }
                (value, _) => value,
            },
            Rule::Hash(algorithm) => Value::Text(algorithm.digest(salt, &text(value))),
            Rule::Mask {
                visible,
                character,
                preserve_format,
            } => Value::Text(mask(&text(value), *visible, *character, *preserve_format)),
        }
    }
}

fn text(value: Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::Bool(value) => i64::from(value).to_string(),
        Value::Int(value) => value.to_string(),
        Value::Float(value) => value.to_string(),
        Value::Text(text) => text,
        Value::Bytes(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
    }
}

/// The value hidden after its first `visible` characters. Keeping its format keeps the characters other than letters
/// and digits, such as the dashes of a phone number, and counts the visible ones among letters and digits only.
fn mask(value: &str, visible: usize, character: char, preserve_format: bool) -> String {
    match preserve_format {
        true => {
            let mut seen = 0;

            value
                .chars()
                .map(|current| match current.is_alphanumeric() {
                    false => current,
                    true if seen < visible => {
                        seen += 1;
                        current
                    }
                    true => character,
                })
                .collect()
        }
        false => value
            .chars()
            .enumerate()
            .map(|(index, current)| if index < visible { current } else { character })
            .collect(),
    }
}

/// A fixed value as the column takes it, or none if it doesn't fit.
fn static_value(value: &Json, info: &ColumnInfo) -> Option<Value> {
    if value.is_null() {
        return info.nullable().then_some(Value::Null);
    }

    let text = match value {
        Json::String(text) => text.clone(),
        Json::Number(number) => number.to_string(),
        Json::Bool(value) => value.to_string(),
        _ if info.category() == Category::Json => value.to_string(),
        _ => return None,
    };
    let trimmed = text.trim();

    match info.category() {
        Category::Text => info
            .max_length()
            .is_none_or(|length| text.chars().count() <= length as usize)
            .then_some(Value::Text(text)),
        Category::Integer => {
            let (low, high) = info.integer_range()?;

            trimmed
                .parse::<i64>()
                .ok()
                .filter(|number| (low..=high).contains(number))
                .map(Value::Int)
        }
        Category::Decimal => {
            let (low, high) = info.numeric_bounds();
            let number: f64 = trimmed.parse().ok().filter(|number: &f64| number.is_finite())?;

            (low.is_none_or(|low| number >= low) && high.is_none_or(|high| number <= high))
                .then(|| Value::Text(trimmed.to_owned()))
        }
        Category::Boolean => match trimmed.to_lowercase().as_str() {
            "1" | "true" => Some(Value::Bool(true)),
            "0" | "false" => Some(Value::Bool(false)),
            _ => None,
        },
        Category::Date => trimmed
            .parse::<laravel::time::civil::Date>()
            .ok()
            .map(|_| Value::Text(trimmed.to_owned())),
        Category::Time => trimmed
            .parse::<laravel::time::civil::Time>()
            .ok()
            .map(|_| Value::Text(trimmed.to_owned())),
        Category::DateTime => trimmed
            .parse::<laravel::time::civil::DateTime>()
            .ok()
            .map(|_| Value::Text(trimmed.to_owned())),
        Category::Json => serde_json::from_str::<Json>(&text).ok().map(|_| Value::Text(text)),
        Category::Other => Some(Value::Text(text)),
        Category::Uuid | Category::Binary => None,
    }
}

/// The anonymisation the page asks for: the transformation of each column of each table, and the language of the
/// fake values.
#[derive(Clone, Debug, Default)]
pub struct AnonymisationRequest {
    pub locale: Locale,
    pub tables: HashMap<String, HashMap<String, Json>>,
}

/// The rules of the columns a cloning transforms, checked against the schema of its source.
pub struct Anonymiser {
    tables: HashMap<String, Vec<(String, Rule)>>,
    /// The primary keys to remap: their table, their column and what they hold.
    remapped: Vec<(String, String, KeyKind)>,
    /// The new values of the remapped keys, by table, once read from the source.
    keys: HashMap<String, KeyMap>,
    /// The columns that take the new values of a remapped key, by table: the key itself, and the foreign keys that
    /// reference it, with the table of the key.
    remapped_columns: HashMap<String, Vec<(String, String)>>,
    generator: Generator,
    /// The salt of the hashes: one value hashes the same throughout the cloning, but not from one cloning to another.
    salt: String,
}

impl Anonymiser {
    pub fn new(request: &AnonymisationRequest, schema: &DatabaseSchema) -> Result<Self, AnonymisationError> {
        let mut tables = HashMap::new();
        let mut remapped = Vec::new();
        let error = |table: &str, column: Option<&str>, reason| AnonymisationError {
            table: table.to_owned(),
            column: column.map(str::to_owned),
            reason,
        };

        for (table_name, columns) in &request.tables {
            let table = schema
                .table(table_name)
                .ok_or_else(|| error(table_name, None, Reason::UnknownTable))?;
            let mut rules = Vec::new();

            for (column_name, transformation) in columns {
                let column = table
                    .stored_columns()
                    .find(|column| &column.name == column_name)
                    .ok_or_else(|| error(table_name, Some(column_name), Reason::UnknownColumn))?;
                let transformation: Transformation = serde_json::from_value(transformation.clone())
                    .map_err(|_| error(table_name, Some(column_name), Reason::Invalid))?;
                let info = ColumnInfo::of(table, column);

                match Rule::new(&transformation, &info) {
                    Ok(Some(rule)) => rules.push((column_name.clone(), rule)),
                    Ok(None) => {
                        if let (Transformation::Remapping, Some(kind)) = (&transformation, info.remapped_as()) {
                            remapped.push((table_name.clone(), column_name.clone(), kind));
                        }
                    }
                    Err(reason) => return Err(error(table_name, Some(column_name), reason)),
                }
            }

            if !rules.is_empty() {
                tables.insert(table_name.clone(), rules);
            }
        }

        let mut remapped_columns: HashMap<String, Vec<(String, String)>> = HashMap::new();

        for (table, column, _) in &remapped {
            remapped_columns
                .entry(table.clone())
                .or_default()
                .push((column.clone(), table.clone()));
        }

        for table in &schema.tables {
            for column in table.stored_columns() {
                let followed =
                    remapping::referenced_key(schema, &table.name, &column.name).filter(|(key_table, key)| {
                        remapped
                            .iter()
                            .any(|(remapped_table, remapped_key, _)| remapped_table == key_table && remapped_key == key)
                    });

                if let Some((key_table, _)) = followed {
                    remapped_columns
                        .entry(table.name.clone())
                        .or_default()
                        .push((column.name.clone(), key_table.to_owned()));
                }
            }
        }

        let salt: [u8; 32] = fake::rand::random();

        Ok(Self {
            tables,
            remapped,
            keys: HashMap::new(),
            remapped_columns,
            generator: Generator::new(request.locale),
            salt: salt.iter().map(|byte| format!("{byte:02x}")).collect(),
        })
    }

    /// Draw the new values of the remapped keys: those of integers need the largest key of their table.
    pub async fn read_keys(&mut self, source: &mut Database) -> Result<(), laravel::db::sqlx::Error> {
        for (table, column, kind) in &self.remapped {
            let map = match kind {
                KeyKind::Integer => KeyMap::integer(source.largest_key(table, column).await?),
                KeyKind::Uuid => Some(KeyMap::uuid()),
            };

            if let Some(map) = map {
                self.keys.insert(table.clone(), map);
            }
        }

        Ok(())
    }

    /// The transformation of the rows of a table, whose columns are read in this order; none if it keeps them all.
    pub fn rows<'a>(&'a mut self, table: &str, columns: &[&str]) -> Option<RowAnonymiser<'a>> {
        let position = |column: &str| columns.iter().position(|name| *name == column);
        let rules: Vec<(usize, &Rule)> = self
            .tables
            .get(table)
            .into_iter()
            .flatten()
            .filter_map(|(column, rule)| position(column).map(|index| (index, rule)))
            .collect();
        let keys: Vec<(usize, &KeyMap)> = self
            .remapped_columns
            .get(table)
            .into_iter()
            .flatten()
            .filter_map(|(column, key_table)| position(column).zip(self.keys.get(key_table)))
            .collect();

        (!rules.is_empty() || !keys.is_empty()).then(|| RowAnonymiser {
            rules,
            keys,
            generator: &mut self.generator,
            salt: &self.salt,
        })
    }
}

pub struct RowAnonymiser<'a> {
    rules: Vec<(usize, &'a Rule)>,
    keys: Vec<(usize, &'a KeyMap)>,
    generator: &'a mut Generator,
    salt: &'a str,
}

impl RowAnonymiser<'_> {
    pub fn apply(&mut self, values: &mut [Value]) {
        for (index, map) in &self.keys {
            let value = std::mem::replace(&mut values[*index], Value::Null);

            values[*index] = map.apply(value);
        }

        for (index, rule) in &self.rules {
            let value = std::mem::replace(&mut values[*index], Value::Null);

            values[*index] = rule.apply(value, self.generator, self.salt);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mask_keeps_the_format_and_the_characters_of_any_alphabet() {
        assert_eq!(mask("06-12-34-56-78", 2, '*', true), "06-**-**-**-**");
        assert_eq!(mask("Hélène", 2, '#', false), "Hé####");
        assert_eq!(mask("ab", 4, '*', false), "ab");
    }

    #[test]
    fn a_hash_depends_on_its_salt() {
        let first = HashAlgorithm::Sha256.digest("a", "alice@example.org");

        assert_eq!(first.len(), 64);
        assert_eq!(first, HashAlgorithm::Sha256.digest("a", "alice@example.org"));
        assert_ne!(first, HashAlgorithm::Sha256.digest("b", "alice@example.org"));
        assert_eq!(HashAlgorithm::Md5.digest("", "").len(), 32);
        assert_eq!(HashAlgorithm::Sha1.digest("", "").len(), 40);
        assert_eq!(HashAlgorithm::Sha512.digest("", "").len(), 128);
    }
}
