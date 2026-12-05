//! The texts of a plan meant for the page: a message of opendb saved by its key, so that it follows the language chosen
//! in the settings whenever it is shown again, or a text the engine wrote itself, kept as it is.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::ai::tools::english;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Message {
    /// A message of opendb, translated by the page in the language of the reader.
    Translatable {
        key: String,
        #[serde(default)]
        params: BTreeMap<String, Param>,
    },
    /// A text of the engine, such as an operation opendb does not know.
    Text(String),
}

/// A parameter of a message: a number written by the reader in its language, or a text or another message.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Param {
    Number { number: Value, format: NumberFormat },
    Message(Box<Message>),
}

/// The ways a number parameter is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NumberFormat {
    Integer,
    /// An estimated count of rows (« ~1 234 »).
    Rows,
    /// A cost, with two decimals.
    Decimal,
    /// A share between 0 and 1, as a percentage.
    Percent,
    /// A signed change between 0 and 1 (« −72 % »).
    Change,
}

impl Message {
    pub fn key(key: &str) -> Self {
        Self::with(key, [])
    }

    pub fn with<const N: usize>(key: &str, params: [(&str, Param); N]) -> Self {
        Self::Translatable {
            key: key.to_owned(),
            params: params
                .into_iter()
                .map(|(name, param)| (name.to_owned(), param))
                .collect(),
        }
    }

    pub fn text(text: impl Into<String>) -> Self {
        Self::Text(text.into())
    }

    /// The key of a translatable message.
    pub fn translation_key(&self) -> Option<&str> {
        match self {
            Self::Translatable { key, .. } => Some(key),
            Self::Text(_) => None,
        }
    }

    /// The message in English, for the agent.
    pub fn english(&self) -> String {
        match self {
            Self::Text(text) => text.clone(),
            Self::Translatable { key, params } => {
                let params: Vec<(&str, String)> = params
                    .iter()
                    .map(|(name, param)| (name.as_str(), param.english()))
                    .collect();
                let replacements: Vec<(&str, &str)> =
                    params.iter().map(|(name, value)| (*name, value.as_str())).collect();

                english::message(key, &replacements)
            }
        }
    }
}

impl From<&str> for Message {
    fn from(text: &str) -> Self {
        Self::text(text)
    }
}

impl From<String> for Message {
    fn from(text: String) -> Self {
        Self::Text(text)
    }
}

impl Param {
    pub fn number(number: impl Into<f64>, format: NumberFormat) -> Self {
        let number = number.into();
        let number = if number.fract() == 0.0 && number.abs() < 9e15 {
            Value::from(number as i64)
        } else {
            Value::from(number)
        };

        Self::Number { number, format }
    }

    pub fn rows(rows: i64) -> Self {
        Self::number(rows as f64, NumberFormat::Rows)
    }

    pub fn decimal(number: f64) -> Self {
        Self::number(number, NumberFormat::Decimal)
    }

    pub fn text(text: impl Into<String>) -> Self {
        Self::Message(Box::new(Message::Text(text.into())))
    }

    pub fn message(message: Message) -> Self {
        Self::Message(Box::new(message))
    }

    fn english(&self) -> String {
        match self {
            Self::Number { number, format } => english_number(number.as_f64().unwrap_or(0.0), *format),
            Self::Message(message) => message.english(),
        }
    }
}

/// A number written in English: a comma between thousands, a decimal point.
pub fn english_number(number: f64, format: NumberFormat) -> String {
    match format {
        NumberFormat::Integer => grouped(number, 0),
        NumberFormat::Rows => format!("~{}", grouped(number, 0)),
        NumberFormat::Decimal => grouped(number, 2),
        NumberFormat::Percent => format!("{}%", grouped(number * 100.0, 0)),
        NumberFormat::Change => format!(
            "{}{}%",
            if number < 0.0 { '−' } else { '+' },
            grouped(number.abs() * 100.0, 0)
        ),
    }
}

/// A number rounded to the decimals, its thousands separated by commas, as PHP's number_format writes it.
pub fn grouped(number: f64, decimals: usize) -> String {
    let factor = 10_f64.powi(decimals as i32);
    let rounded = format!("{:.*}", decimals, (number.abs() * factor).round() / factor);
    let (whole, fraction) = rounded.split_once('.').unwrap_or((&rounded, ""));
    let mut digits = String::new();

    for (position, digit) in whole.chars().enumerate() {
        if position > 0 && (whole.len() - position) % 3 == 0 {
            digits.push(',');
        }

        digits.push(digit);
    }

    let sign = if number < 0.0 && rounded.chars().any(|digit| digit.is_ascii_digit() && digit != '0') {
        "-"
    } else {
        ""
    };

    if fraction.is_empty() {
        format!("{sign}{digits}")
    } else {
        format!("{sign}{digits}.{fraction}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_written_as_number_format_writes_them() {
        assert_eq!(grouped(60030.0, 0), "60,030");
        assert_eq!(grouped(6059.25, 2), "6,059.25");
        assert_eq!(grouped(999.5, 0), "1,000");
        assert_eq!(grouped(-1234567.0, 0), "-1,234,567");
        assert_eq!(english_number(0.283, NumberFormat::Percent), "28%");
        assert_eq!(english_number(-0.72, NumberFormat::Change), "−72%");
    }

    #[test]
    fn a_message_is_saved_with_its_key_and_read_back() {
        let message = Message::with("query_plan.output.one_row_per", [("key", Param::text("product_id"))]);
        let saved = serde_json::to_value(&message).unwrap();

        assert_eq!(
            saved,
            serde_json::json!({ "key": "query_plan.output.one_row_per", "params": { "key": "product_id" } })
        );
        assert_eq!(serde_json::from_value::<Message>(saved).unwrap(), message);
        assert_eq!(message.english(), "1 row per product_id");
        assert_eq!(
            serde_json::to_value(Param::rows(60030)).unwrap(),
            serde_json::json!({ "number": 60030, "format": "rows" })
        );
    }
}
