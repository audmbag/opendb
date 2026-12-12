//! The parameters of a query written by the agent, `:name` or `?` in its text and their values in `bindings`. A model
//! does not always send them as the object the tools ask for: what can be understood is read, and the rest is refused
//! with a message the model can correct itself from.

use std::collections::HashMap;

use serde_json::{Map, Value};

const INVALID_BINDINGS: &str = "`bindings` must be a JSON object holding the parameters of the query (e.g. {\"id\": 1}), \
or an empty object {} when the query has no parameter. Call the tool again with a valid object.";

/// A placeholder of the query: where it stands in the text, and the name it gives its value.
#[derive(Clone, Debug)]
struct Placeholder {
    start: usize,
    end: usize,
    name: Option<String>,
}

/// A query with its values in the order of its placeholders, which each engine writes its own way.
#[derive(Clone, Debug)]
pub struct BoundQuery {
    sql: String,
    placeholders: Vec<Placeholder>,
    pub values: Vec<Value>,
}

impl BoundQuery {
    /// Read the placeholders of the query and give each one its value: by name for `:name`, in order for `?`.
    pub fn new(sql: &str, bindings: Option<&Value>) -> Result<Self, String> {
        let sql = sql.trim().trim_end_matches([';', ' ', '\t', '\r', '\n']).to_owned();
        let placeholders = placeholders(&sql);
        let values = values(&placeholders, bindings)?;

        Ok(Self {
            sql,
            placeholders,
            values,
        })
    }

    /// The query, each placeholder written by the given function from its position, from 1.
    pub fn sql_with(&self, placeholder: impl Fn(usize) -> String) -> String {
        let mut sql = String::with_capacity(self.sql.len());
        let mut copied = 0;

        for (index, found) in self.placeholders.iter().enumerate() {
            sql.push_str(&self.sql[copied..found.start]);
            sql.push_str(&placeholder(index + 1));
            copied = found.end;
        }

        sql.push_str(&self.sql[copied..]);

        sql
    }

    /// A statement the user wrote, whose `:name` parameters take the values given by name, NULL for none. A `?` is no
    /// parameter: it is an operator of PostgreSQL, and the user names their parameters.
    ///
    /// # Errors
    ///
    /// The names of the parameters without a value, in the order they first appear.
    pub fn named(sql: &str, bindings: &HashMap<String, Option<String>>) -> Result<Self, Vec<String>> {
        let sql = sql.trim().trim_end_matches([';', ' ', '\t', '\r', '\n']).to_owned();
        let placeholders: Vec<Placeholder> = placeholders(&sql)
            .into_iter()
            .filter(|placeholder| placeholder.name.is_some())
            .collect();
        let mut missing: Vec<String> = Vec::new();
        let mut values = Vec::with_capacity(placeholders.len());

        for name in placeholders.iter().filter_map(|placeholder| placeholder.name.as_ref()) {
            match bindings.get(name) {
                Some(value) => values.push(value.clone().map_or(Value::Null, Value::String)),
                None if !missing.contains(name) => missing.push(name.clone()),
                None => {}
            }
        }

        if !missing.is_empty() {
            return Err(missing);
        }

        Ok(Self {
            sql,
            placeholders,
            values,
        })
    }

    /// The query written between two texts, such as a subquery, with the same values: its placeholders move along, and
    /// nothing of the texts is ever read as one.
    pub fn within(&self, before: &str, after: &str) -> Self {
        Self {
            sql: format!("{before}{}{after}", self.sql),
            placeholders: self
                .placeholders
                .iter()
                .map(|placeholder| Placeholder {
                    start: placeholder.start + before.len(),
                    end: placeholder.end + before.len(),
                    name: placeholder.name.clone(),
                })
                .collect(),
            values: self.values.clone(),
        }
    }

    /// The query as the agent wrote it, without its final semicolon.
    pub fn text(&self) -> &str {
        &self.sql
    }
}

/// The names of the `:name` parameters of a statement, without their colon, in the order they first appear.
pub fn parameter_names(sql: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();

    for name in placeholders(sql).into_iter().filter_map(|placeholder| placeholder.name) {
        if !names.contains(&name) {
            names.push(name);
        }
    }

    names
}

/// The values of the placeholders, in their order.
fn values(placeholders: &[Placeholder], bindings: Option<&Value>) -> Result<Vec<Value>, String> {
    let bindings = match bindings {
        None | Some(Value::Null) => Value::Object(Map::new()),
        Some(Value::String(text)) if text.trim().is_empty() => Value::Object(Map::new()),
        Some(Value::String(text)) => serde_json::from_str(text).map_err(|_| INVALID_BINDINGS.to_owned())?,
        Some(bindings) => bindings.clone(),
    };

    let mut ordered: Vec<Value> = match &bindings {
        Value::Object(values) => values.values().cloned().collect(),
        Value::Array(values) => values.clone(),
        _ => return Err(INVALID_BINDINGS.to_owned()),
    }
    .into_iter()
    .rev()
    .collect();

    placeholders
        .iter()
        .map(|placeholder| match &placeholder.name {
            Some(name) => bindings
                .get(name)
                .or_else(|| bindings.get(format!(":{name}")))
                .cloned()
                .ok_or_else(|| {
                    format!("The parameter `:{name}` of the query has no value in `bindings`. Call the tool again with it.")
                }),
            None => ordered.pop().ok_or_else(|| {
                "The query has more `?` placeholders than values in `bindings`. Call the tool again with a value for each one."
                    .to_owned()
            }),
        })
        .collect()
}

/// The `:name` and `?` placeholders of the query, outside its text values, quoted names, comments and dollar-quoted
/// bodies, without the casts of PostgreSQL (`::int`) or the assignments of MySQL (`:=`).
fn placeholders(sql: &str) -> Vec<Placeholder> {
    let bytes = sql.as_bytes();
    let mut found = Vec::new();
    let mut index = 0;

    while index < bytes.len() {
        match bytes[index] {
            quote @ (b'\'' | b'"' | b'`') => index = closing_quote(bytes, index, quote),
            b'-' if bytes.get(index + 1) == Some(&b'-') => {
                index = sql[index..].find('\n').map_or(bytes.len(), |end| index + end);
            }
            b'/' if bytes.get(index + 1) == Some(&b'*') => {
                index = sql[index + 2..]
                    .find("*/")
                    .map_or(bytes.len(), |end| index + 2 + end + 2);
            }
            b'$' => {
                let tag_length = sql[index + 1..]
                    .find(|character: char| !(character.is_ascii_alphabetic() || character == '_'))
                    .filter(|length| bytes.get(index + 1 + length) == Some(&b'$'));

                index = match tag_length {
                    Some(length) => {
                        let tag = &sql[index..index + length + 2];

                        sql[index + tag.len()..]
                            .find(tag)
                            .map_or(bytes.len(), |end| index + tag.len() + end + tag.len())
                    }
                    None => index + 1,
                };
            }
            b'?' => {
                found.push(Placeholder {
                    start: index,
                    end: index + 1,
                    name: None,
                });
                index += 1;
            }
            b':' => {
                let after_word = index > 0
                    && (bytes[index - 1] == b':'
                        || bytes[index - 1].is_ascii_alphanumeric()
                        || bytes[index - 1] == b'_');
                let name_length = sql[index + 1..]
                    .find(|character: char| !(character.is_ascii_alphanumeric() || character == '_'))
                    .unwrap_or(bytes.len() - index - 1);
                let starts_name = bytes
                    .get(index + 1)
                    .is_some_and(|first| first.is_ascii_alphabetic() || *first == b'_');

                if !after_word && starts_name {
                    found.push(Placeholder {
                        start: index,
                        end: index + 1 + name_length,
                        name: Some(sql[index + 1..index + 1 + name_length].to_owned()),
                    });
                    index += 1 + name_length;
                } else {
                    index += 1;
                }
            }
            _ => index += 1,
        }
    }

    found
}

/// The index after the quote closing the one at the given index, a doubled quote, or one after a backslash, being part
/// of the value.
fn closing_quote(bytes: &[u8], index: usize, quote: u8) -> usize {
    let mut position = index + 1;

    while position < bytes.len() {
        if bytes[position] == b'\\' && quote != b'`' {
            position += 2;
        } else if bytes[position] == quote {
            if bytes.get(position + 1) != Some(&quote) {
                return position + 1;
            }

            position += 2;
        } else {
            position += 1;
        }
    }

    bytes.len()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn named_placeholders_take_their_value_by_name() {
        let query = BoundQuery::new(
            "SELECT * FROM orders WHERE status = :status AND total > :min AND note = ':ignored' OR code = :status;",
            Some(&json!({ "min": 10, "status": "paid" })),
        )
        .unwrap();

        assert_eq!(query.values, [json!("paid"), json!(10), json!("paid")]);
        assert_eq!(
            query.sql_with(|position| format!("${position}")),
            "SELECT * FROM orders WHERE status = $1 AND total > $2 AND note = ':ignored' OR code = $3"
        );
    }

    #[test]
    fn question_marks_take_the_values_in_their_order() {
        let query = BoundQuery::new("SELECT * FROM users WHERE id = ? OR id = ?", Some(&json!([1, 2]))).unwrap();

        assert_eq!(query.values, [json!(1), json!(2)]);
        assert_eq!(
            query.sql_with(|_| "?".to_owned()),
            "SELECT * FROM users WHERE id = ? OR id = ?"
        );
    }

    #[test]
    fn comments_casts_assignments_and_dollar_quotes_hold_no_placeholder() {
        let query = BoundQuery::new(
            "SELECT $$ :a ? $$, @x := 1, '{}'::jsonb /* :b */ -- :c ?\nFROM t",
            Some(&json!("")),
        )
        .unwrap();

        assert!(query.values.is_empty());
    }

    #[test]
    fn bindings_the_model_cannot_send_are_explained() {
        assert!(BoundQuery::new("SELECT :id", Some(&json!(42))).is_err_and(|error| error.contains("JSON object")));
        assert!(
            BoundQuery::new("SELECT :id", Some(&json!("{\"id\": 4}"))).is_ok_and(|query| query.values == [json!(4)])
        );
        assert!(BoundQuery::new("SELECT :id", None).is_err_and(|error| error.contains("`:id`")));
        assert!(BoundQuery::new("SELECT ?", Some(&json!({}))).is_err_and(|error| error.contains("more `?`")));
    }
}
