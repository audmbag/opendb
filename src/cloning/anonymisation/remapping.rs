//! The remapping of the keys: the primary key of a table gets new values, and the foreign keys that reference it follow.
//!
//! The new values come from a secret permutation drawn for each cloning, so that nothing is kept in memory: a key
//! always gets the same new value, two keys never share one, and the order of the new values says nothing of the old.

use std::hash::{BuildHasher, Hasher, RandomState};

use crate::cloning::copy::Value;
use crate::cloning::schema::DatabaseSchema;

/// The rounds of the Feistel network: enough to mix every bit of the key into each half.
const ROUNDS: u8 = 8;

/// What a remapped primary key holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyKind {
    Integer,
    Uuid,
}

/// The new values of a remapped primary key.
#[derive(Debug)]
pub enum KeyMap {
    /// The integers from 1 to the largest key of the source, onto the same range: the new keys fit the column and its
    /// sequence goes on after them. A value outside of the range, such as 0 or a negative key, stays as it is.
    Integer { largest: u64, permutation: Permutation },
    /// Any uuid onto a new version 4 uuid.
    Uuid(RandomState),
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

/// The primary key a column of a table references, when it is the whole primary key of the referenced table: the
/// only key a remapping renews.
pub fn referenced_key<'a>(schema: &'a DatabaseSchema, table: &str, column: &str) -> Option<(&'a str, &'a str)> {
    schema.table(table)?.foreign_keys.iter().find_map(|key| {
        let position = key.columns.iter().position(|name| name == column)?;
        let referenced_column = key.referenced_columns.get(position)?;
        let referenced = schema.table(&key.referenced_table)?;

        (referenced.primary_key.len() == 1 && &referenced.primary_key[0] == referenced_column)
            .then_some((referenced.name.as_str(), referenced_column.as_str()))
    })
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
}
