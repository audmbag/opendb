//! The messages the tools give the agent, read from the English translations of the interface: the agent reads English
//! whatever the language of the user, as its instructions are written in it.

use std::collections::HashMap;
use std::sync::LazyLock;

static MESSAGES: LazyLock<HashMap<String, String>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../lang/en.json")).expect("lang/en.json holds the English translations")
});

/// The English message of the key, its `:name` placeholders replaced by the given values. A missing key is given as is.
pub fn message(key: &str, replacements: &[(&str, &str)]) -> String {
    let mut message = MESSAGES.get(key).cloned().unwrap_or_else(|| key.to_owned());

    for (name, value) in replacements {
        message = message.replace(&format!(":{name}"), value);
    }

    message
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_placeholders_are_replaced() {
        assert_eq!(
            message("database.guards.keyword", &[("keyword", "DROP")]),
            "Query rejected: the DROP keyword is not allowed in this read-only tool."
        );
        assert_eq!(message("missing.key", &[]), "missing.key");
    }
}
