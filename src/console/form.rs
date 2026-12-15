//! The answers of a command checked like the page checks its form, with the rules of the same input, so that the
//! console accepts exactly what the interface accepts; the refusals are written in the language of the console.

use laravel::console::Console;
use laravel::hash::MAX_PASSWORD_BYTES;
use laravel::validation::{InvalidInput, Rules, ValidationError};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use crate::lang::Locale;

/// The names the form gives its fields in its messages, by field, like the `ATTRIBUTES` of a page.
pub type Attributes<'a> = &'a [(&'a str, &'a str)];

/// The input of the answers once the rules accept them, or None once the refused answers are reported. The answers are
/// trimmed and an empty one becomes null, as the requests of the pages are, but for the passwords, kept as typed.
pub async fn validated<T: DeserializeOwned>(
    console: &mut Console,
    locale: Locale,
    rules: Rules,
    answers: Value,
    attributes: Attributes<'_>,
) -> laravel::Result<Option<T>> {
    let answers = match normalized(answers) {
        Value::Object(answers) => answers,
        _ => Map::new(),
    };
    let too_long = passwords_too_long(&answers);

    if !too_long.is_empty() {
        report_invalid(console, locale, &too_long, attributes);

        return Ok(None);
    }

    match rules.validate(&answers).await {
        Ok(()) => serde_json::from_value(Value::Object(answers))
            .map(Some)
            .map_err(|error| laravel::Error::msg(error.to_string())),
        Err(ValidationError::Invalid(errors)) => {
            report_invalid(console, locale, &errors, attributes);

            Ok(None)
        }
        Err(ValidationError::Failed(error)) => Err(error),
    }
}

/// Report what the page would have refused: the errors of its fields, or the privileges it lacks. Any other error is
/// given back, for the console to fail with it.
pub fn report_refusal(
    console: &mut Console,
    locale: Locale,
    error: laravel::Error,
    attributes: Attributes<'_>,
) -> laravel::Result<()> {
    if let Some(errors) = error.downcast_ref::<InvalidInput>() {
        report_invalid(console, locale, errors, attributes);

        return Ok(());
    }

    if error.status() == laravel::http::StatusCode::FORBIDDEN {
        console.error(locale.message("users.errors.denied", &[]));

        return Ok(());
    }

    Err(error)
}

/// Each message of the refused fields, on its line.
pub fn report_invalid(console: &mut Console, locale: Locale, errors: &InvalidInput, attributes: Attributes<'_>) {
    for (field, messages) in errors.errors() {
        let attribute = attributes.iter().find(|(name, _)| *name == field).map(|(_, key)| *key);

        for message in messages {
            console.error(locale.validation_message(field, message, attribute));
        }
    }
}

/// A password longer than what can be hashed, which the pages refuse before their rules.
fn passwords_too_long(answers: &Map<String, Value>) -> InvalidInput {
    let mut errors = InvalidInput::new();

    for (field, value) in answers {
        if field.contains("password")
            && !field.ends_with("_confirmation")
            && value
                .as_str()
                .is_some_and(|password| password.len() > MAX_PASSWORD_BYTES)
        {
            errors.add(field.clone(), "validation.password_bytes");
        }
    }

    errors
}

fn normalized(answer: Value) -> Value {
    match answer {
        Value::String(text) if text.trim().is_empty() => Value::Null,
        Value::String(text) => Value::String(text.trim().to_owned()),
        Value::Array(items) => Value::Array(items.into_iter().map(normalized).collect()),
        Value::Object(fields) => Value::Object(
            fields
                .into_iter()
                .map(|(name, value)| {
                    let value = if name.contains("password") {
                        value
                    } else {
                        normalized(value)
                    };

                    (name, value)
                })
                .collect(),
        ),
        other => other,
    }
}
