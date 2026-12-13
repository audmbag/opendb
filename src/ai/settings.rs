//! How the agent behaves by default for a user: the mode and the effort a new conversation starts with, and the limits
//! of its work. They are kept in the `settings` of the user, a missing or invalid value falling back to its default.

use std::ops::RangeInclusive;

use laravel::prelude::Enum;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::ai::instructions::AccessMode;
use crate::ai::target::Effort;
use crate::exports::settings::ExportSettings;
use crate::models::User;

/// The steps the agent may take to answer a message, and the rows a query may give it.
pub const STEPS: RangeInclusive<usize> = 3..=50;
pub const ROWS: RangeInclusive<usize> = 10..=1000;

/// When the changes of structure asked by the assistant of the diagram run: once the user applies the draft drawn in
/// the diagram, at once for what only adds to the structure, or always at once.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "lowercase")]
pub enum SchemaApplyMode {
    #[default]
    Draft,
    Additions,
    Auto,
}

impl SchemaApplyMode {
    /// Whether changes wait for the user, `destructive` telling that some of them drop or change what exists.
    pub fn requires_approval(self, destructive: bool) -> bool {
        match self {
            Self::Draft => true,
            Self::Additions => destructive,
            Self::Auto => false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSettings {
    pub access_mode: AccessMode,
    pub effort: Effort,
    pub max_steps: usize,
    pub max_rows: usize,
    pub schema_apply_mode: SchemaApplyMode,
}

impl Default for AgentSettings {
    fn default() -> Self {
        Self {
            access_mode: AccessMode::ReadOnly,
            effort: Effort::Default,
            max_steps: 15,
            max_rows: 200,
            schema_apply_mode: SchemaApplyMode::Draft,
        }
    }
}

impl AgentSettings {
    /// The settings the user saved, each missing or invalid value replaced by its default.
    pub fn of(user: &User) -> Self {
        Self::read(user.settings.as_ref())
    }

    fn read(settings: Option<&Value>) -> Self {
        let defaults = Self::default();
        let saved = settings.map(|settings| &settings["agent"]);
        let value = |name: &str| saved.and_then(|agent| agent.get(name));

        Self {
            access_mode: decoded(value("accessMode")).unwrap_or(defaults.access_mode),
            effort: decoded(value("effort")).unwrap_or(defaults.effort),
            max_steps: within(value("maxSteps"), &STEPS).unwrap_or(defaults.max_steps),
            max_rows: within(value("maxRows"), &ROWS).unwrap_or(defaults.max_rows),
            schema_apply_mode: decoded(value("schemaApplyMode")).unwrap_or(defaults.schema_apply_mode),
        }
    }

    /// The settings of the user with these ones for the agent, the others kept as they are.
    pub fn saved_in(self, settings: Option<&Value>) -> Value {
        let mut settings = settings
            .filter(|settings| settings.is_object())
            .cloned()
            .unwrap_or_else(|| json!({}));

        settings["agent"] = json!(self);

        settings
    }
}

fn decoded<T: DeserializeOwned>(value: Option<&Value>) -> Option<T> {
    serde_json::from_value(value?.clone()).ok()
}

fn within(value: Option<&Value>, range: &RangeInclusive<usize>) -> Option<usize> {
    value?
        .as_u64()
        .and_then(|number| usize::try_from(number).ok())
        .filter(|number| range.contains(number))
}

/// The settings of the user as the page reads them, every value given.
pub fn shared(user: &User) -> Value {
    json!({ "agent": AgentSettings::of(user), "export": ExportSettings::of(user) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_missing_or_out_of_its_range_falls_back_to_its_default() {
        let settings = json!({
            "agent": { "accessMode": "read-write", "effort": "extreme", "maxSteps": 500, "maxRows": 50, "schemaApplyMode": "auto" },
        });

        assert_eq!(
            AgentSettings::read(Some(&settings)),
            AgentSettings {
                access_mode: AccessMode::ReadWrite,
                effort: Effort::Default,
                max_steps: 15,
                max_rows: 50,
                schema_apply_mode: SchemaApplyMode::Auto,
            }
        );
        assert_eq!(AgentSettings::read(None), AgentSettings::default());
    }

    #[test]
    fn saving_the_settings_of_the_agent_keeps_the_others() {
        let saved = AgentSettings::default().saved_in(Some(&json!({ "export": { "format": "csv" } })));

        assert_eq!(saved["export"]["format"], "csv");
        assert_eq!(saved["agent"]["maxRows"], 200);
    }
}
