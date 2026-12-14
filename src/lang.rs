//! The translations of `lang/{locale}.json` for what the server writes itself, Laravel Rust having no localization
//! yet: the agent reads English, as its instructions are written in it, and the console speaks the language of the
//! system, like opendb.

use std::collections::HashMap;
use std::sync::LazyLock;

static ENGLISH: LazyLock<HashMap<String, String>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../lang/en.json")).expect("lang/en.json holds the English translations")
});

static FRENCH: LazyLock<HashMap<String, String>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../lang/fr.json")).expect("lang/fr.json holds the French translations")
});

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Locale {
    #[default]
    English,
    French,
}

impl Locale {
    /// The language of the system, as the locale variables give it, English when it is not one of opendb.
    pub fn of_system() -> Self {
        ["LC_ALL", "LC_MESSAGES", "LANG"]
            .into_iter()
            .filter_map(|variable| std::env::var(variable).ok())
            .find(|value| !value.is_empty())
            .map_or(Self::English, |value| Self::named(&value))
    }

    /// The language of a locale such as `fr_BE.UTF-8`.
    fn named(locale: &str) -> Self {
        if locale.to_lowercase().starts_with("fr") {
            Self::French
        } else {
            Self::English
        }
    }

    /// The message of the key, its `:name` placeholders replaced by the given values. A key missing in the language is
    /// given in English, and as is when English misses it too.
    pub fn message(self, key: &str, replacements: &[(&str, &str)]) -> String {
        let translations = match self {
            Self::English => &ENGLISH,
            Self::French => &FRENCH,
        };
        let mut message = translations
            .get(key)
            .or_else(|| ENGLISH.get(key))
            .cloned()
            .unwrap_or_else(|| key.to_owned());

        for (name, value) in replacements {
            message = message.replace(&format!(":{name}"), value);
        }

        message
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_language_is_read_from_the_locale() {
        assert_eq!(Locale::named("fr_BE.UTF-8"), Locale::French);
        assert_eq!(Locale::named("en_US.UTF-8"), Locale::English);
        assert_eq!(Locale::named("C"), Locale::English);
    }

    #[test]
    fn the_placeholders_are_replaced() {
        assert_eq!(
            Locale::French.message("mcp.messages.revoked", &[("name", "Zed")]),
            "Le jeton « Zed » est révoqué."
        );
        assert_eq!(Locale::French.message("missing.key", &[]), "missing.key");
    }
}
