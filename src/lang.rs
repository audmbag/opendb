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
    /// The language of the system, as the locale variables give it, or else as its settings do: Windows has no such
    /// variable, and macOS gives none to an app opened from the Finder. English when it is not one of opendb.
    pub fn of_system() -> Self {
        ["LC_ALL", "LC_MESSAGES", "LANG"]
            .into_iter()
            .filter_map(|variable| std::env::var(variable).ok())
            .find(|value| !value.is_empty())
            .map_or_else(Self::of_display, |value| Self::named(&value))
    }

    /// The language Windows shows its own windows in.
    #[cfg(windows)]
    fn of_display() -> Self {
        /// French, whatever its country, in the low ten bits of a language identifier.
        const FRENCH: u16 = 0x0c;

        #[link(name = "kernel32")]
        unsafe extern "system" {
            safe fn GetUserDefaultUILanguage() -> u16;
        }

        if GetUserDefaultUILanguage() & 0x3ff == FRENCH {
            Self::French
        } else {
            Self::English
        }
    }

    /// The first of the languages chosen in the settings of macOS.
    #[cfg(target_os = "macos")]
    fn of_display() -> Self {
        std::process::Command::new("/usr/bin/defaults")
            .args(["read", "-g", "AppleLanguages"])
            .output()
            .map_or(Self::English, |output| {
                Self::first_of(&String::from_utf8_lossy(&output.stdout))
            })
    }

    #[cfg(not(any(windows, target_os = "macos")))]
    fn of_display() -> Self {
        Self::English
    }

    /// The first language of a list as `defaults` prints it, one by line between parentheses: `"fr-FR",`.
    #[cfg(any(target_os = "macos", test))]
    fn first_of(languages: &str) -> Self {
        languages
            .lines()
            .map(|line| line.trim_matches(|character: char| !character.is_alphanumeric()))
            .find(|language| !language.is_empty())
            .map_or(Self::English, Self::named)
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

    /// A whole number grouped by thousands as the language writes it, like `128 000` in French.
    pub fn number(self, number: u64) -> String {
        let separator = match self {
            Self::English => ",",
            Self::French => "\u{202f}",
        };
        let digits = number.to_string();
        let mut grouped = String::new();

        for (index, digit) in digits.chars().enumerate() {
            if index > 0 && (digits.len() - index).is_multiple_of(3) {
                grouped.push_str(separator);
            }

            grouped.push(digit);
        }

        grouped
    }

    /// The form of the message for the count, like `trans_choice` of Laravel: its forms are separated by `|`, and one
    /// may name the counts it is for, as `{0}`, `[2,*]` or `[1,4]`; otherwise the first is the singular. `:count` is
    /// replaced by the count.
    pub fn choice(self, key: &str, count: u64, replacements: &[(&str, &str)]) -> String {
        let forms = self.message(key, &[]);
        let forms: Vec<&str> = forms.split('|').collect();
        let explicit = forms.iter().find_map(|form| {
            let (counts, text) = Self::counted_form(form)?;

            counts.contains(&count).then_some(text)
        });
        let form = explicit.unwrap_or_else(|| {
            let plain: Vec<&str> = forms
                .iter()
                .map(|form| Self::counted_form(form).map_or(*form, |(_, text)| text))
                .collect();
            let singular = match self {
                Self::French => count <= 1,
                Self::English => count == 1,
            };

            if singular || plain.len() == 1 {
                plain[0]
            } else {
                plain[1]
            }
        });
        let count = count.to_string();
        let mut message = form.trim().replace(":count", &count);

        for (name, value) in replacements {
            message = message.replace(&format!(":{name}"), value);
        }

        message
    }

    /// The counts a form like `{0} none` or `[2,*] many` is for, and its text.
    fn counted_form(form: &str) -> Option<(std::ops::RangeInclusive<u64>, &str)> {
        let form = form.trim_start();
        let (open, close) = match form.chars().next()? {
            '{' => ('{', '}'),
            '[' => ('[', ']'),
            _ => return None,
        };
        let end = form.find(close)?;
        let inside = &form[open.len_utf8()..end];
        let text = &form[end + close.len_utf8()..];
        let bound = |value: &str, unbounded: u64| match value.trim() {
            "*" => Some(unbounded),
            number => number.parse::<u64>().ok(),
        };
        let counts = match inside.split_once(',') {
            Some((from, to)) => bound(from, 0)?..=bound(to, u64::MAX)?,
            None => {
                let count = bound(inside, 0)?;

                count..=count
            }
        };

        Some((counts, text))
    }

    /// A message of the server in this language: a `{key, params}` translated, its parameters translated too when they
    /// are messages, or a text as it was written, like `translateMessage` of the pages.
    pub fn translate(self, message: &serde_json::Value) -> String {
        match message {
            serde_json::Value::String(text) if text.starts_with('{') => match serde_json::from_str(text) {
                Ok(parsed @ serde_json::Value::Object(_)) => self.translate(&parsed),
                _ => text.clone(),
            },
            serde_json::Value::String(text) => text.clone(),
            serde_json::Value::Array(parts) => parts
                .iter()
                .map(|part| self.translate(part))
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join(" "),
            serde_json::Value::Object(object) => {
                let Some(key) = object.get("key").and_then(serde_json::Value::as_str) else {
                    return String::new();
                };
                let params: Vec<(String, String)> = object
                    .get("params")
                    .and_then(serde_json::Value::as_object)
                    .map(|params| {
                        params
                            .iter()
                            .map(|(name, value)| {
                                let value = match value {
                                    serde_json::Value::String(text) => text.clone(),
                                    serde_json::Value::Object(_) => self.translate(value),
                                    other => other.to_string(),
                                };

                                (name.clone(), value)
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let params: Vec<(&str, &str)> = params
                    .iter()
                    .map(|(name, value)| (name.as_str(), value.as_str()))
                    .collect();

                self.message(key, &params)
            }
            _ => String::new(),
        }
    }

    /// A validation message, which the server gives as the key of its translation or as a JSON `{key, params}`, with
    /// the field named by the key the form gives, or else by `validation.attributes`, or else by its own name, like
    /// `translateError` of the pages.
    pub fn validation_message(self, field: &str, message: &str, attribute_key: Option<&str>) -> String {
        let attribute_key = attribute_key.map_or_else(|| format!("validation.attributes.{field}"), str::to_owned);
        let translated = self.message(&attribute_key, &[]);
        let attribute = if translated == attribute_key {
            field.to_owned()
        } else {
            translated
        };

        match serde_json::from_str::<serde_json::Value>(message) {
            Ok(serde_json::Value::Object(mut object))
                if object.get("key").is_some_and(serde_json::Value::is_string) =>
            {
                let params = object
                    .entry("params")
                    .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));

                if !params.is_object() {
                    *params = serde_json::Value::Object(serde_json::Map::new());
                }

                if let Some(params) = params.as_object_mut() {
                    params
                        .entry("attribute")
                        .or_insert_with(|| serde_json::Value::String(attribute.clone()));
                }

                self.translate(&serde_json::Value::Object(object))
            }
            _ => self.message(message, &[("attribute", &attribute)]),
        }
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
    fn the_language_of_a_mac_is_the_first_of_its_settings() {
        assert_eq!(
            Locale::first_of("(\n    \"fr-CD\",\n    \"en-US\"\n)\n"),
            Locale::French
        );
        assert_eq!(Locale::first_of("(\n    en,\n    \"fr-FR\"\n)\n"), Locale::English);
        assert_eq!(Locale::first_of(""), Locale::English);
    }

    #[test]
    fn the_placeholders_are_replaced() {
        assert_eq!(
            Locale::French.message("mcp.messages.revoked", &[("name", "Zed")]),
            "Le jeton « Zed » est révoqué."
        );
        assert_eq!(Locale::French.message("missing.key", &[]), "missing.key");
    }

    #[test]
    fn the_numbers_are_grouped_by_thousands() {
        assert_eq!(Locale::English.number(1_048_576), "1,048,576");
        assert_eq!(Locale::French.number(128_000), "128\u{202f}000");
        assert_eq!(Locale::French.number(512), "512");
    }

    #[test]
    fn the_form_is_chosen_by_the_count() {
        let question = |count| Locale::French.choice("users.questions.delete_role", count, &[("name", "Lecteurs")]);

        assert_eq!(question(0), "Supprimer le rôle « Lecteurs » ?");
        assert!(question(1).ends_with("Son utilisateur perdra ses privilèges."));
        assert!(question(3).ends_with("Ses 3 utilisateurs perdront ses privilèges."));
    }

    #[test]
    fn a_validation_message_names_its_field() {
        assert_eq!(
            Locale::French.validation_message("name", "validation.required", Some("attributes.username")),
            "Le champ nom d'utilisateur est obligatoire."
        );
        assert_eq!(
            Locale::French.validation_message(
                "name",
                r#"{"key":"validation.max.string","params":{"max":"50"}}"#,
                Some("attributes.username"),
            ),
            "Le texte de nom d'utilisateur ne peut contenir plus de 50 caractères."
        );
        assert_eq!(
            Locale::French.translate(&serde_json::json!({
                "key": "privileges.errors.invalid_level",
                "params": { "privilege": "CLONE", "level": { "key": "privileges.levels.table" } },
            })),
            format!(
                "Le privilège CLONE ne peut pas être accordé au niveau « {} ».",
                Locale::French.message("privileges.levels.table", &[])
            )
        );
    }
}
