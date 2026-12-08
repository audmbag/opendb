//! The format and the compression the agent exports with when the user asks for none, kept in the `settings` of the
//! user, a missing or invalid value falling back to its default.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::exports::{Compression, ExportFormat};
use crate::models::User;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportSettings {
    pub format: ExportFormat,
    pub compression: Compression,
}

impl ExportSettings {
    pub fn of(user: &User) -> Self {
        Self::read(user.settings.as_ref())
    }

    fn read(settings: Option<&Value>) -> Self {
        let saved = settings.map(|settings| &settings["export"]);
        let text = |name: &str| saved.and_then(|export| export.get(name)?.as_str());
        let defaults = Self::default();

        Self {
            format: text("format").and_then(ExportFormat::named).unwrap_or(defaults.format),
            compression: text("compression")
                .and_then(Compression::named)
                .unwrap_or(defaults.compression),
        }
    }

    /// The settings of the user with these ones for the exports, the others kept as they are.
    pub fn saved_in(self, settings: Option<&Value>) -> Value {
        let mut settings = settings
            .filter(|settings| settings.is_object())
            .cloned()
            .unwrap_or_else(|| json!({}));

        settings["export"] = json!(self);

        settings
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_or_unknown_value_falls_back_to_its_default() {
        let settings = json!({ "export": { "format": "csv", "compression": "rar" } });

        assert_eq!(
            ExportSettings::read(Some(&settings)),
            ExportSettings {
                format: ExportFormat::Csv,
                compression: Compression::Zip,
            }
        );
        assert_eq!(ExportSettings::read(None), ExportSettings::default());
    }

    #[test]
    fn saving_the_settings_of_the_exports_keeps_the_others() {
        let saved = ExportSettings::default().saved_in(Some(&json!({ "agent": { "maxRows": 50 } })));

        assert_eq!(saved["agent"]["maxRows"], 50);
        assert_eq!(saved["export"], json!({ "format": "sql", "compression": "zip" }));
    }
}
