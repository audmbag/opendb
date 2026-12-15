//! The anonymisation of a cloning: what each column of the copy becomes. The page proposes a transformation for the
//! personal data it recognizes, the user changes them, then each row is transformed on its way to the target.

pub mod column;
mod data;
pub mod faker;
pub mod matchers;
mod proposal;
pub mod remapping;

use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasher, Hash, Hasher, RandomState};

use laravel::str::Str;

use md5::Md5;
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};
use sha1::Sha1;
use sha2::{Digest, Sha256, Sha512};

use crate::cloning::CloningError;
use crate::cloning::connection::Database;
use crate::cloning::copy::Value;
use crate::cloning::schema::DatabaseSchema;
use column::{Category, ColumnInfo, Strategy};
use faker::{Fake, FakerMethod, Generator, Locale};
use remapping::{KeyKind, KeyMap, Reference};

pub use proposal::{Proposal, propose};

/// How many times a fake value that repeats one of a unique index is drawn again, before a number is added to it.
const UNIQUE_DRAWS: usize = 50;

/// The draws once a row had to be numbered: the method has given most of its values, and drawing again rarely finds
/// a new one.
const SATURATED_DRAWS: usize = 3;

/// How many numbered values are tried, once the draws repeat, before the cloning gives up on the index.
const UNIQUE_NUMBERS: usize = 100;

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
    /// The column can't take as many distinct values as its unique index needs, such as a narrow range of numbers.
    Unique,
    /// Seen before the cloning: the transformation gives fewer distinct values than the source has rows.
    Domain {
        values: u128,
        rows: u64,
    },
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
            Reason::Unique => ("unique", json!({})),
            Reason::Domain { values, rows } => ("domain", json!({ "values": values.to_string(), "rows": rows })),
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

    /// Whether the values it gives stay as distinct as those of the source: a hash does, and a null is never repeated
    /// in a unique index. A fake value, a mask and a fixed value may repeat.
    fn keeps_distinct(&self) -> bool {
        matches!(self, Rule::Null | Rule::Hash(_))
    }

    /// How many distinct values it gives, when they are few enough to count.
    fn distinct_values(&self) -> Option<u128> {
        match self {
            Rule::Static(_) => Some(1),
            Rule::Fake { fake, .. } => fake.distinct_values(),
            _ => None,
        }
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

/// A fake text made distinct by a number, before the `@` of an email address, within the length of its column; none if
/// the number alone doesn't fit.
fn numbered(text: &str, number: u64, max_length: Option<usize>) -> Option<String> {
    let suffix = number.to_string();
    let (head, tail) = text.split_at(text.find('@').unwrap_or(text.len()));
    let fits = |length: usize| max_length.is_none_or(|max| length <= max);
    let (head, tail) = match fits(suffix.len() + tail.chars().count()) {
        true => (head, tail),
        false => (text, ""),
    };

    if !fits(suffix.len()) {
        return None;
    }

    let room = max_length.map_or(usize::MAX, |max| max - suffix.len() - tail.chars().count());

    Some(format!("{}{suffix}{tail}", head.chars().take(room).collect::<String>()))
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
    /// The new values of the remapped keys, by table and column, once read from the source.
    keys: HashMap<(String, String), KeyMap>,
    /// The columns that take the new values of a remapped key, by table: the key itself, and the columns that
    /// reference it.
    remapped_columns: HashMap<String, Vec<(String, Reference)>>,
    /// The remapped keys alone in their table, by table: those a polymorphic column may name.
    sole_keys: HashMap<String, String>,
    /// The columns of the unique indexes whose values a transformation may repeat, by table.
    /// The columns of each unique index, each with whether it holds decimals.
    unique_indexes: HashMap<String, Vec<Vec<(String, bool)>>>,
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
                let info = ColumnInfo::of(schema, table, column);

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

        let mut remapped_columns: HashMap<String, Vec<(String, Reference)>> = HashMap::new();
        let sole_keys: HashMap<String, String> = remapped
            .iter()
            .filter(|(table, column, _)| {
                schema
                    .table(table)
                    .is_some_and(|table| table.primary_key == [column.clone()])
            })
            .map(|(table, column, _)| (table.clone(), column.clone()))
            .collect();

        for (table, column, _) in &remapped {
            remapped_columns.entry(table.clone()).or_default().push((
                column.clone(),
                Reference::Key {
                    table: table.clone(),
                    column: column.clone(),
                },
            ));
        }

        for table in &schema.tables {
            for column in table.stored_columns() {
                let followed = match remapping::reference(schema, &table.name, &column.name) {
                    Some(Reference::Key {
                        table: key_table,
                        column: key,
                    }) => remapped
                        .iter()
                        .any(|(remapped_table, remapped_key, _)| *remapped_table == key_table && *remapped_key == key)
                        .then_some(Reference::Key {
                            table: key_table,
                            column: key,
                        }),
                    Some(morph @ Reference::Morph { .. }) => (!sole_keys.is_empty()).then_some(morph),
                    None => None,
                };

                if let Some(reference) = followed {
                    remapped_columns
                        .entry(table.name.clone())
                        .or_default()
                        .push((column.name.clone(), reference));
                }
            }
        }

        let mut unique_indexes: HashMap<String, Vec<Vec<(String, bool)>>> = HashMap::new();

        for (table_name, rules) in &tables {
            let Some(table) = schema.table(table_name) else {
                continue;
            };
            let repeats = |column: &String| {
                rules
                    .iter()
                    .any(|(name, rule): &(String, Rule)| name == column && !rule.keeps_distinct())
            };

            let decimal = |name: &String| {
                table
                    .stored_columns()
                    .find(|column| &column.name == name)
                    .is_some_and(|column| ColumnInfo::of(schema, table, column).category() == Category::Decimal)
            };

            // An index on an expression, such as `lower(email)`, compares the columns it is computed from.
            let compared = table
                .indexes
                .iter()
                .filter(|index| index.unique)
                .filter_map(|index| index.compared_columns.as_ref());

            for columns in compared {
                if columns.iter().any(repeats) {
                    unique_indexes
                        .entry(table_name.clone())
                        .or_default()
                        .push(columns.iter().map(|name| (name.clone(), decimal(name))).collect());
                }
            }
        }

        let salt: [u8; 32] = fake::rand::random();

        Ok(Self {
            tables,
            remapped,
            keys: HashMap::new(),
            remapped_columns,
            sole_keys,
            unique_indexes,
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
                KeyKind::Text => Some(KeyMap::text()),
            };

            if let Some(map) = map {
                self.keys.insert((table.clone(), column.clone()), map);
            }
        }

        Ok(())
    }

    /// Refuse, before the target is touched, a unique index whose transformed columns give fewer distinct values than
    /// the source has rows to fill it, such as numbers between 1 and 10 for 30 rows.
    pub async fn check_distinct_values(&self, source: &mut Database, excluded: &[String]) -> Result<(), CloningError> {
        for (table, indexes) in self
            .unique_indexes
            .iter()
            .filter(|(table, _)| !excluded.contains(table))
        {
            let Some(rules) = self.tables.get(table) else {
                continue;
            };

            for columns in indexes {
                // A column kept as it is, or a value too varied to count, leaves the index free of a limit.
                let values = columns.iter().try_fold(1_u128, |values, (name, _)| {
                    let (_, rule) = rules.iter().find(|(column, _)| column == name)?;

                    values.checked_mul(rule.distinct_values()?)
                });
                let Some(values) = values else {
                    continue;
                };
                let names: Vec<&str> = columns.iter().map(|(name, _)| name.as_str()).collect();
                let rows = source.count_filled_rows(table, &names).await?;

                if u128::from(rows) > values {
                    return Err(CloningError::Anonymisation(AnonymisationError {
                        table: table.clone(),
                        column: Some(names.join(", ")),
                        reason: Reason::Domain { values, rows },
                    }));
                }
            }
        }

        Ok(())
    }

    /// Whether the cloning changes values of the table, by a transformation or a remapped key.
    pub fn transforms(&self, table: &str) -> bool {
        self.tables.contains_key(table) || self.remapped_columns.contains_key(table)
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
        let followers = self.remapped_columns.get(table).into_iter().flatten();
        let keys: Vec<(usize, &KeyMap)> = followers
            .clone()
            .filter_map(|(column, reference)| match reference {
                Reference::Key { table, column: key } => {
                    position(column).zip(self.keys.get(&(table.clone(), key.clone())))
                }
                Reference::Morph { .. } => None,
            })
            .collect();
        let morphs: Vec<MorphKey> = followers
            .filter_map(|(column, reference)| match reference {
                Reference::Morph { type_column } => Some(MorphKey {
                    index: position(column)?,
                    type_index: position(type_column)?,
                    named: HashMap::new(),
                }),
                Reference::Key { .. } => None,
            })
            .collect();

        let hasher = RandomState::new();
        let uniques: Vec<UniqueValues> = self
            .unique_indexes
            .get(table)
            .into_iter()
            .flatten()
            .filter_map(|columns| {
                let positions = columns
                    .iter()
                    .map(|(name, decimal)| position(name).map(|index| (index, *decimal)))
                    .collect::<Option<Vec<_>>>()?;

                Some(UniqueValues {
                    names: columns.iter().map(|(name, _)| name.clone()).collect(),
                    positions,
                    seen: HashSet::new(),
                    hasher: hasher.clone(),
                })
            })
            .collect();

        (!rules.is_empty() || !keys.is_empty() || !morphs.is_empty()).then(|| RowAnonymiser {
            table: table.to_owned(),
            rules,
            keys,
            morphs,
            sole_keys: &self.sole_keys,
            all_keys: &self.keys,
            uniques,
            number: 0,
            draws: UNIQUE_DRAWS,
            generator: &mut self.generator,
            salt: &self.salt,
        })
    }
}

/// The values a unique index of the copy already holds, as a hash of each: two values that the target may take as
/// equal, as a case and accent insensitive collation does, hash the same. Two different values rarely do, and then
/// only draw again.
struct UniqueValues {
    names: Vec<String>,
    /// The position of each column in the row, and whether it holds decimals.
    positions: Vec<(usize, bool)>,
    seen: HashSet<u64>,
    hasher: RandomState,
}

impl UniqueValues {
    /// The hash of the row's values in the index; none if one of them is null, which no unique index compares.
    fn key(&self, values: &[Value]) -> Option<u64> {
        let mut hasher = self.hasher.build_hasher();

        for (position, decimal) in &self.positions {
            match &values[*position] {
                Value::Null => return None,
                Value::Text(text) if *decimal => {
                    let text = text.trim();
                    decimal_key(text).as_deref().unwrap_or(text).hash(&mut hasher);
                }
                Value::Float(value) if *decimal => decimal_key(&value.to_string()).hash(&mut hasher),
                Value::Text(text) => text.trim_end().ascii().to_lowercase().hash(&mut hasher),
                Value::Bytes(bytes) => bytes.hash(&mut hasher),
                Value::Bool(value) => i64::from(*value).to_string().hash(&mut hasher),
                Value::Int(value) => value.to_string().hash(&mut hasher),
                Value::Float(value) => value.to_string().hash(&mut hasher),
            }
        }

        Some(hasher.finish())
    }
}

/// The number a decimal written as text holds, written one way only: `1.50`, `01.5` and `+1.5` give `1.5`, and `-0.0`
/// gives `0`. None if the text isn't a plain decimal.
fn decimal_key(text: &str) -> Option<String> {
    let (negative, digits) = match text.as_bytes().first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    };
    let (integer, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    let is_digits = |part: &str| part.bytes().all(|byte| byte.is_ascii_digit());

    if integer.is_empty() && fraction.is_empty() || !is_digits(integer) || !is_digits(fraction) {
        return None;
    }

    let integer = integer.trim_start_matches('0');
    let fraction = fraction.trim_end_matches('0');
    let number = match (integer.is_empty(), fraction.is_empty()) {
        (true, true) => return Some("0".to_owned()),
        (_, true) => integer.to_owned(),
        (true, false) => format!("0.{fraction}"),
        (false, false) => format!("{integer}.{fraction}"),
    };

    Some(if negative { format!("-{number}") } else { number })
}

/// A polymorphic column of the rows, and the new values of the keys its type column names.
struct MorphKey<'a> {
    index: usize,
    type_index: usize,
    /// The key each type names, found once: none when it names no remapped key.
    named: HashMap<String, Option<&'a KeyMap>>,
}

pub struct RowAnonymiser<'a> {
    table: String,
    rules: Vec<(usize, &'a Rule)>,
    keys: Vec<(usize, &'a KeyMap)>,
    morphs: Vec<MorphKey<'a>>,
    sole_keys: &'a HashMap<String, String>,
    all_keys: &'a HashMap<(String, String), KeyMap>,
    uniques: Vec<UniqueValues>,
    /// The last number given to a fake value to make it distinct.
    number: u64,
    /// How many times a repeated fake value is drawn again before it is numbered.
    draws: usize,
    generator: &'a mut Generator,
    salt: &'a str,
}

impl RowAnonymiser<'_> {
    /// Transform the row. Its unique indexes keep distinct values: a fake value that repeats one is drawn again, then
    /// numbered; the error names the index whose values run out.
    pub fn apply(&mut self, values: &mut [Value]) -> Result<(), AnonymisationError> {
        for (index, map) in &self.keys {
            let value = std::mem::replace(&mut values[*index], Value::Null);

            values[*index] = map.apply(value);
        }

        for morph in &mut self.morphs {
            let named = match &values[morph.type_index] {
                Value::Text(named) => named.clone(),
                _ => continue,
            };
            let (sole_keys, all_keys) = (self.sole_keys, self.all_keys);
            let map = *morph.named.entry(named).or_insert_with_key(|named| {
                let table = remapping::morph_table(sole_keys.keys().map(String::as_str), named)?;

                all_keys.get(&(table.to_owned(), sole_keys.get(table)?.clone()))
            });

            if let Some(map) = map {
                let value = std::mem::replace(&mut values[morph.index], Value::Null);

                values[morph.index] = map.apply(value);
            }
        }

        let originals: Vec<Value> = match self.uniques.is_empty() {
            true => Vec::new(),
            false => self.rules.iter().map(|(index, _)| values[*index].clone()).collect(),
        };

        for (index, rule) in &self.rules {
            let value = std::mem::replace(&mut values[*index], Value::Null);

            values[*index] = rule.apply(value, self.generator, self.salt);
        }

        match self.uniques.is_empty() {
            true => Ok(()),
            false => self.keep_unique(values, &originals),
        }
    }

    fn keep_unique(&mut self, values: &mut [Value], originals: &[Value]) -> Result<(), AnonymisationError> {
        let last = UNIQUE_DRAWS + UNIQUE_NUMBERS;

        for attempt in 0..=last {
            let keys: Vec<Option<u64>> = self.uniques.iter().map(|unique| unique.key(values)).collect();
            let repeated: Vec<usize> = (0..self.uniques.len())
                .filter(|&unique| keys[unique].is_some_and(|key| self.uniques[unique].seen.contains(&key)))
                .collect();

            if repeated.is_empty() {
                for (unique, key) in self.uniques.iter_mut().zip(keys) {
                    unique.seen.extend(key);
                }

                return Ok(());
            }

            if attempt == last {
                return Err(self.unique_error(repeated[0]));
            }

            if attempt == self.draws {
                self.draws = SATURATED_DRAWS;
            }

            let numbering = attempt >= self.draws;
            let mut changed = false;

            for (position, &(index, rule)) in self.rules.iter().enumerate() {
                if !repeated.iter().any(|&unique| {
                    self.uniques[unique]
                        .positions
                        .iter()
                        .any(|(position, _)| *position == index)
                }) {
                    continue;
                }

                let Rule::Fake { max_length, .. } = rule else {
                    continue;
                };
                let drawn = rule.apply(originals[position].clone(), self.generator, self.salt);

                values[index] = match (numbering, drawn) {
                    (false, drawn) => drawn,
                    (true, Value::Text(text)) => {
                        self.number += 1;

                        match numbered(&text, self.number, *max_length) {
                            Some(text) => Value::Text(text),
                            None => continue,
                        }
                    }
                    // Only a text takes a number: other values are drawn until the attempts run out.
                    (true, drawn) => drawn,
                };
                changed = true;
            }

            if !changed {
                return Err(self.unique_error(repeated[0]));
            }
        }

        unreachable!("the last attempt returns")
    }

    fn unique_error(&self, unique: usize) -> AnonymisationError {
        AnonymisationError {
            table: self.table.clone(),
            column: Some(self.uniques[unique].names.join(", ")),
            reason: Reason::Unique,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_decimal_is_written_one_way_only() {
        for (text, key) in [
            ("1.50", "1.5"),
            ("01.5", "1.5"),
            ("+1.5", "1.5"),
            ("1.", "1"),
            ("10.000", "10"),
            (".25", "0.25"),
            ("-0.00", "0"),
            ("-007.10", "-7.1"),
        ] {
            assert_eq!(decimal_key(text).as_deref(), Some(key), "{text}");
        }

        assert_eq!(decimal_key(&1.5_f64.to_string()).as_deref(), Some("1.5"));
        assert_eq!(decimal_key(&3_f64.to_string()).as_deref(), Some("3"));

        for text in ["", ".", "-", "1e3", "1.2.3", "NaN", "abc"] {
            assert_eq!(decimal_key(text), None, "{text}");
        }
    }

    #[test]
    fn a_mask_keeps_the_format_and_the_characters_of_any_alphabet() {
        assert_eq!(mask("06-12-34-56-78", 2, '*', true), "06-**-**-**-**");
        assert_eq!(mask("Hélène", 2, '#', false), "Hé####");
        assert_eq!(mask("ab", 4, '*', false), "ab");
    }

    #[test]
    fn a_number_makes_a_fake_text_distinct_within_its_column() {
        assert_eq!(numbered("Dupont", 12, None).as_deref(), Some("Dupont12"));
        assert_eq!(
            numbered("jean@example.org", 3, None).as_deref(),
            Some("jean3@example.org")
        );
        assert_eq!(
            numbered("jean@example.org", 3, Some(16)).as_deref(),
            Some("jea3@example.org")
        );
        assert_eq!(numbered("jean@example.org", 3, Some(6)).as_deref(), Some("jean@3"));
        assert_eq!(numbered("Zoé", 7, Some(3)).as_deref(), Some("Zo7"));
        assert_eq!(numbered("ab", 1234, Some(3)), None);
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
