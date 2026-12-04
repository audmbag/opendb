//! The remapping of the keys: the primary key of a table gets new values, and the columns that reference it follow,
//! whether by a foreign key, by their name, such as `user_id`, or by the table the row names, as Laravel's polymorphic
//! relations do.
//!
//! The new values come from a secret permutation drawn for each cloning, so that nothing is kept in memory: a key
//! always gets the same new value, two keys never share one, and the order of the new values says nothing of the old.

use std::hash::{BuildHasher, Hasher, RandomState};

use laravel::str::Str;

use crate::cloning::copy::Value;
use crate::cloning::schema::{ColumnSchema, DatabaseSchema, Kind, TableSchema};

/// The classes of characters a text key keeps, each character taking another of its class: digits, the hexadecimal
/// letters, and the letters of Crockford's base 32, which ULIDs are written in. The letters keep their case.
const CLASSES: [&str; 5] = ["01234567", "89", "abcdef", "ghjkmnpqrstvwxyz", "ilou"];

/// The rounds of the Feistel network: enough to mix every bit of the key into each half.
const ROUNDS: u8 = 8;

/// What a remapped primary key holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyKind {
    Integer,
    Uuid,
    /// A text, such as a ULID, a code or a uuid written in a `char(36)`.
    Text,
}

/// The new values of a remapped primary key.
#[derive(Debug)]
pub enum KeyMap {
    /// The integers from 1 to the largest key of the source, onto the same range: the new keys fit the column and its
    /// sequence goes on after them. A value outside of the range, such as 0 or a negative key, stays as it is.
    Integer { largest: u64, permutation: Permutation },
    /// Any uuid onto a new version 4 uuid.
    Uuid(RandomState),
    /// A text that holds a uuid onto a new uuid written alike, any other text onto another of its length and classes.
    Text {
        uuids: RandomState,
        permutation: TextPermutation,
    },
}

impl KeyMap {
    /// The new values of the integer keys of a table, whose largest key is given; none if it has no row.
    pub fn integer(largest: Option<i64>) -> Option<Self> {
        let largest = u64::try_from(largest?).ok().filter(|largest| *largest > 0)?;

        Some(Self::Integer {
            largest,
            permutation: Permutation::new(largest),
        })
    }

    pub fn uuid() -> Self {
        Self::Uuid(RandomState::new())
    }

    pub fn text() -> Self {
        Self::Text {
            uuids: RandomState::new(),
            permutation: TextPermutation::new(),
        }
    }

    pub fn apply(&self, value: Value) -> Value {
        match (self, value) {
            (Self::Integer { largest, permutation }, Value::Int(key)) => match u64::try_from(key) {
                Ok(key) if (1..=*largest).contains(&key) => Value::Int((permutation.apply(key - 1) + 1) as i64),
                _ => Value::Int(key),
            },
            (Self::Integer { largest, permutation }, Value::Text(text)) => match text.trim().parse::<u64>() {
                Ok(key) if (1..=*largest).contains(&key) => Value::Text((permutation.apply(key - 1) + 1).to_string()),
                _ => Value::Text(text),
            },
            (Self::Uuid(keys), Value::Text(text)) => match uuid_hex(&text) {
                Some(hex) => Value::Text(format_uuid(&new_uuid(keys, hex.as_bytes()))),
                None => Value::Text(text),
            },
            (Self::Uuid(keys), Value::Bytes(bytes)) if bytes.len() == 16 => {
                Value::Bytes(new_uuid(keys, &bytes).to_vec())
            }
            (Self::Text { uuids, permutation }, Value::Text(text)) => Value::Text(match uuid_hex(&text) {
                Some(hex) => format_like(&text, &new_uuid(uuids, hex.as_bytes())),
                None => permutation.apply(&text),
            }),
            (_, value) => value,
        }
    }
}

/// A keyed permutation of the integers from 0 to `size - 1`: a balanced Feistel network on the fewest bits that hold
/// them, walked again on a value past the end until it falls inside.
#[derive(Debug)]
pub struct Permutation {
    size: u64,
    half: u32,
    keys: RandomState,
}

impl Permutation {
    pub fn new(size: u64) -> Self {
        let bits = (u64::BITS - size.saturating_sub(1).leading_zeros()).max(2);

        Self {
            size,
            half: bits.div_ceil(2),
            keys: RandomState::new(),
        }
    }

    pub fn apply(&self, index: u64) -> u64 {
        let mut value = self.encrypt(index);

        while value >= self.size {
            value = self.encrypt(value);
        }

        value
    }

    fn encrypt(&self, value: u64) -> u64 {
        let mask = (1_u64 << self.half) - 1;
        let (mut left, mut right) = (value >> self.half, value & mask);

        for round in 0..ROUNDS {
            let mut hasher = self.keys.build_hasher();

            hasher.write_u8(round);
            hasher.write_u64(right);
            (left, right) = (right, left ^ (hasher.finish() & mask));
        }

        (left << self.half) | right
    }
}

/// A keyed permutation of the texts of one length and one pattern of classes: each character takes another of its
/// class, shifted by a hash of those before it, then of those after it. Each step can be undone, one character after
/// the other: two texts never share a new one, and each new character depends on the whole text. A letter is shifted
/// as its lowercase is, so that two keys a collation takes as equal, or as different, stay so.
#[derive(Debug)]
pub struct TextPermutation {
    keys: RandomState,
}

impl TextPermutation {
    pub fn new() -> Self {
        Self {
            keys: RandomState::new(),
        }
    }

    pub fn apply(&self, text: &str) -> String {
        let forward = self.pass(text.chars(), 0);
        let backward = self.pass(forward.into_iter().rev(), 1);

        backward.into_iter().rev().collect()
    }

    fn pass(&self, characters: impl Iterator<Item = char>, round: u8) -> Vec<char> {
        let mut state = self.keys.build_hasher();

        state.write_u8(round);

        characters
            .map(|character| {
                let lower = character.to_ascii_lowercase();
                let shifted = CLASSES
                    .iter()
                    .find_map(|class| class.find(lower).map(|index| (class.as_bytes(), index)))
                    .map_or(character, |(class, index)| {
                        let shift = (state.finish() % class.len() as u64) as usize;
                        let new = class[(index + shift) % class.len()] as char;

                        match character.is_ascii_uppercase() {
                            true => new.to_ascii_uppercase(),
                            false => new,
                        }
                    });

                state.write_u32(lower as u32);
                shifted
            })
            .collect()
    }
}

impl Default for TextPermutation {
    fn default() -> Self {
        Self::new()
    }
}

/// The new uuid written as the old one: with its dashes or without, in its case.
fn format_like(old: &str, bytes: &[u8; 16]) -> String {
    let new = match old.contains('-') {
        true => format_uuid(bytes),
        false => bytes.iter().map(|byte| format!("{byte:02x}")).collect(),
    };

    match old.chars().any(|character| character.is_ascii_uppercase()) {
        true => new.to_uppercase(),
        false => new,
    }
}

/// The 32 lowercase hexadecimal digits of a uuid written as text, with or without its dashes.
fn uuid_hex(text: &str) -> Option<String> {
    let hex: String = text
        .trim()
        .chars()
        .filter(|character| *character != '-')
        .map(|character| character.to_ascii_lowercase())
        .collect();

    (hex.len() == 32 && hex.chars().all(|character| character.is_ascii_hexdigit())).then_some(hex)
}

/// A version 4 uuid drawn from the old one by the keyed hash of the cloning.
fn new_uuid(keys: &RandomState, old: &[u8]) -> [u8; 16] {
    let mut bytes = [0_u8; 16];

    for (half, chunk) in bytes.chunks_mut(8).enumerate() {
        let mut hasher = keys.build_hasher();

        hasher.write_u8(half as u8);
        hasher.write(old);
        chunk.copy_from_slice(&hasher.finish().to_be_bytes());
    }

    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    bytes
}

fn format_uuid(bytes: &[u8; 16]) -> String {
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();

    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// What a column takes the new values of, when the key it references is remapped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reference {
    /// A column of the primary key of a table, by a foreign key, or by the name of the column when the table has no
    /// foreign key on it: `user_id` references the key of `users`.
    Key { table: String, column: String },
    /// The key of the table its row names in another column, as Laravel's polymorphic relations do:
    /// `commentable_id` references the key of the table `commentable_type` names.
    Morph { type_column: String },
}

/// The key a column of a table references, if any.
pub fn reference(schema: &DatabaseSchema, table: &str, column: &str) -> Option<Reference> {
    let source = schema.table(table)?;

    if let Some(key) = source
        .foreign_keys
        .iter()
        .find(|key| key.columns.iter().any(|name| name == column))
    {
        let position = key.columns.iter().position(|name| name == column)?;
        let referenced_column = key.referenced_columns.get(position)?;
        let referenced = schema.table(&key.referenced_table)?;

        return referenced
            .primary_key
            .contains(referenced_column)
            .then(|| Reference::Key {
                table: referenced.name.clone(),
                column: referenced_column.clone(),
            });
    }

    let base = column.strip_suffix("_id")?;
    let type_column = format!("{base}_type");

    if source.column(&type_column).is_some() {
        return Some(Reference::Morph { type_column });
    }

    let referenced = table_named(schema, base)?;
    let [key] = referenced.primary_key.as_slice() else {
        return None;
    };

    // A key of its own table references nothing.
    if referenced.name == table && key == column {
        return None;
    }

    alike(source.column(column)?, referenced.column(key)?).then(|| Reference::Key {
        table: referenced.name.clone(),
        column: key.clone(),
    })
}

/// The table a polymorphic column names: by its name, or by the class of its model, `App\Models\BlogPost` naming
/// `blog_posts`.
pub fn morph_table<'a>(tables: impl Iterator<Item = &'a str> + Clone, named: &str) -> Option<&'a str> {
    let class = named.after_last("\\");
    let snake = class.snake();

    [named.to_owned(), class.to_owned(), snake.plural(), snake]
        .into_iter()
        .find_map(|candidate| tables.clone().find(|table| table.eq_ignore_ascii_case(&candidate)))
}

/// The table a name such as `user` or `category` points to: `user`, else `users`, `categories`.
fn table_named<'a>(schema: &'a DatabaseSchema, name: &str) -> Option<&'a TableSchema> {
    [name.to_owned(), name.plural()].into_iter().find_map(|candidate| {
        schema
            .tables
            .iter()
            .find(|table| table.name.eq_ignore_ascii_case(&candidate))
    })
}

/// Whether a column can hold the values of a key: integers both, or texts both, a uuid being one.
fn alike(column: &ColumnSchema, key: &ColumnSchema) -> bool {
    let textual = |kind: &Kind| matches!(kind, Kind::Char(_) | Kind::Varchar(_) | Kind::Text | Kind::Uuid);

    (column.kind.is_integer() && key.kind.is_integer()) || (textual(&column.kind) && textual(&key.kind))
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn a_permutation_gives_each_index_its_own_place_in_the_range() {
        for size in [1, 2, 3, 7, 16, 17, 1000] {
            let permutation = Permutation::new(size);
            let images: HashSet<u64> = (0..size).map(|index| permutation.apply(index)).collect();

            assert_eq!(images.len() as u64, size);
            assert!(images.iter().all(|image| *image < size));
        }
    }

    #[test]
    fn the_integer_keys_stay_in_their_range_and_the_others_are_kept() {
        let map = KeyMap::integer(Some(500)).unwrap();
        let keys: HashSet<i64> = (1..=500)
            .map(|key| match map.apply(Value::Int(key)) {
                Value::Int(key) => key,
                other => panic!("{other:?} is not an integer"),
            })
            .collect();

        assert_eq!(keys.len(), 500);
        assert!(keys.iter().all(|key| (1..=500).contains(key)));
        assert_ne!(keys.iter().copied().collect::<Vec<_>>(), (1..=500).collect::<Vec<_>>());
        assert_eq!(map.apply(Value::Int(0)), Value::Int(0));
        assert_eq!(map.apply(Value::Int(501)), Value::Int(501));
        assert_eq!(map.apply(Value::Null), Value::Null);
        assert_eq!(map.apply(Value::Int(42)), map.apply(Value::Int(42)));
        assert_eq!(
            map.apply(Value::Text("42".into())),
            Value::Text(match map.apply(Value::Int(42)) {
                Value::Int(key) => key.to_string(),
                _ => unreachable!(),
            })
        );
        assert!(KeyMap::integer(None).is_none());
        assert!(KeyMap::integer(Some(0)).is_none());
    }

    #[test]
    fn a_uuid_becomes_another_version_4_uuid_the_same_each_time() {
        let map = KeyMap::uuid();
        let old = "0B6A3E52-9F1C-4C3E-8E0A-5D2F7A1B9C4D";
        let Value::Text(new) = map.apply(Value::Text(old.into())) else {
            panic!("a uuid stays text");
        };

        assert_eq!(new.len(), 36);
        assert_eq!(&new[14..15], "4");
        assert!(matches!(&new[19..20], "8" | "9" | "a" | "b"));
        assert_ne!(new, old.to_lowercase());
        assert_eq!(map.apply(Value::Text(old.to_lowercase())), Value::Text(new.clone()));
        assert_ne!(
            map.apply(Value::Text("0b6a3e52-9f1c-4c3e-8e0a-5d2f7a1b9c4e".into())),
            Value::Text(new)
        );
        assert_eq!(map.apply(Value::Text("abc".into())), Value::Text("abc".into()));
    }

    #[test]
    fn a_text_key_becomes_another_of_its_length_and_classes() {
        let permutation = TextPermutation::new();
        let letters: Vec<char> = ('a'..='z').collect();
        let texts: HashSet<String> = letters
            .iter()
            .flat_map(|first| letters.iter().map(move |second| format!("{first}{second}")))
            .map(|text| permutation.apply(&text))
            .collect();

        // Every text of two letters has its own new one.
        assert_eq!(texts.len(), 26 * 26);

        let ulid = "01KBN6T3QZ8XW2YV5R4M7P9HJD";
        let new = permutation.apply(ulid);

        assert_ne!(new, ulid);
        assert_eq!(new.len(), 26);
        assert!(
            new.chars()
                .all(|character| "0123456789ABCDEFGHJKMNPQRSTVWXYZ".contains(character))
        );
        assert!(new.starts_with(|first: char| ('0'..='7').contains(&first)));
        assert_eq!(permutation.apply(ulid), new);
        assert_eq!(permutation.apply(&ulid.to_lowercase()), new.to_lowercase());
        assert_eq!(permutation.apply("FR-75"), permutation.apply("fr-75").to_uppercase());
        assert_eq!(&permutation.apply("FR-75")[2..3], "-");
    }

    #[test]
    fn a_text_that_holds_a_uuid_gets_a_uuid_written_alike() {
        let map = KeyMap::text();
        let Value::Text(new) = map.apply(Value::Text("0B6A3E52-9F1C-4C3E-8E0A-5D2F7A1B9C4D".into())) else {
            panic!("a text stays text");
        };

        assert_eq!(new.len(), 36);
        assert_eq!(new, new.to_uppercase());
        assert_eq!(&new[14..15], "4");

        let Value::Text(bare) = map.apply(Value::Text("0b6a3e529f1c4c3e8e0a5d2f7a1b9c4d".into())) else {
            panic!("a text stays text");
        };

        assert_eq!(bare, new.replace('-', "").to_lowercase());
    }

    #[test]
    fn a_polymorphic_type_names_its_table() {
        let tables = ["blog_posts", "users", "categories"];

        assert_eq!(
            morph_table(tables.iter().copied(), "App\\Models\\BlogPost"),
            Some("blog_posts")
        );
        assert_eq!(morph_table(tables.iter().copied(), "user"), Some("users"));
        assert_eq!(morph_table(tables.iter().copied(), "category"), Some("categories"));
        assert_eq!(morph_table(tables.iter().copied(), "App\\Models\\Tag"), None);
    }
}
