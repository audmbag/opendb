//! Why a provider ended an answer, told to the user in the words of opendb.

use genai::Error;
use laravel::http::client::reqwest;
use serde_json::{Value, json};

/// The longest message of a provider shown to the user.
const MAX_PROVIDER_MESSAGE: usize = 300;

/// The message explaining the failure, a `{key, params}` the page translates. None for any other failure, which stays
/// masked: its message may hold details the user must not read.
pub fn message(error: &Error) -> Option<Value> {
    let error = innermost(error);

    if let Some((status, body)) = failed_status(error) {
        return match status {
            429 => Some(json!({ "key": "chat.stream_errors.rate_limited" })),
            402 => Some(json!({ "key": "chat.stream_errors.insufficient_credits" })),
            503 | 529 => Some(json!({ "key": "chat.stream_errors.overloaded" })),
            _ => provider_message(body).map(provider),
        };
    }

    match error {
        Error::ChatResponse { body, .. } => Some(provider(
            provider_message(&body.to_string()).unwrap_or_else(|| truncate(&body.to_string())),
        )),
        _ if is_unreachable(error) => Some(json!({ "key": "chat.stream_errors.connection" })),
        Error::WebStream { .. } | Error::StreamParse { .. } => Some(json!({ "key": "chat.stream_errors.interrupted" })),
        _ => None,
    }
}

fn provider(message: String) -> Value {
    json!({ "key": "chat.stream_errors.provider", "params": { "message": message } })
}

/// A stream fails with the error of its first request boxed inside.
fn innermost(error: &Error) -> &Error {
    match error {
        Error::WebStream { error: inner, .. } => inner.downcast_ref::<Error>().map_or(error, innermost),
        _ => error,
    }
}

/// The status the provider answered with and the body explaining it.
fn failed_status(error: &Error) -> Option<(u16, &str)> {
    match error {
        Error::HttpError { status, body, .. } | Error::StreamResponseNotSse { status, body, .. } => {
            Some((status.as_u16(), body))
        }
        Error::WebModelCall { webc_error, .. } | Error::WebAdapterCall { webc_error, .. } => match webc_error {
            genai::webc::Error::ResponseFailedStatus { status, body, .. } => Some((status.as_u16(), body)),
            _ => None,
        },
        _ => None,
    }
}

/// Whether the provider could not be reached at all, its address being wrong or the network down.
fn is_unreachable(error: &Error) -> bool {
    let mut source: Option<&(dyn std::error::Error + 'static)> = match error {
        Error::WebStream { error, .. } => Some(error.as_ref()),
        Error::WebModelCall { webc_error, .. } | Error::WebAdapterCall { webc_error, .. } => Some(webc_error),
        _ => None,
    };

    while let Some(error) = source {
        if let Some(reqwest) = error.downcast_ref::<reqwest::Error>() {
            return reqwest.is_connect() || reqwest.is_timeout();
        }

        source = error.source();
    }

    false
}

/// The message of an error body, as the APIs of the providers write it.
fn provider_message(body: &str) -> Option<String> {
    let value: Value = serde_json::from_str(body).ok()?;
    let value = match &value {
        Value::Array(items) => items.first()?,
        value => value,
    };

    ["/error/message", "/message", "/error", "/detail"]
        .iter()
        .find_map(|pointer| value.pointer(pointer)?.as_str())
        .filter(|message| !message.trim().is_empty())
        .map(truncate)
}

fn truncate(message: &str) -> String {
    let message = message.trim();

    match message.char_indices().nth(MAX_PROVIDER_MESSAGE) {
        Some((end, _)) => format!("{}…", &message[..end]),
        None => message.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_message_of_the_provider_is_read_from_its_error_body() {
        assert_eq!(
            provider_message(r#"{"error":{"message":"model 'nope' not found"}}"#).as_deref(),
            Some("model 'nope' not found")
        );
        assert_eq!(
            provider_message(r#"[{"error":{"code":400,"message":"API key not valid"}}]"#).as_deref(),
            Some("API key not valid")
        );
        assert_eq!(
            provider_message(r#"{"error":"model not found"}"#).as_deref(),
            Some("model not found")
        );
        assert_eq!(provider_message("<html>Bad gateway</html>"), None);
    }
}
