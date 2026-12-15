//! The menus of the settings in the console, like the pages of the settings window: an action is chosen, run, and the
//! actions are offered again until the user goes back.

use laravel::console::{Choice, Console, escape_markup};
use serde::Serialize;

use crate::lang::Locale;

/// The action that leaves a menu.
pub const BACK: &str = "back";

/// The action chosen among the given ones, each a value and its label, or [`BACK`].
pub async fn choose(
    console: &mut Console,
    locale: Locale,
    label: String,
    actions: Vec<(String, String)>,
    back_key: &str,
) -> laravel::Result<String> {
    let mut choices: Vec<Choice<String>> = actions
        .into_iter()
        .map(|(value, label)| Choice::new(value, label))
        .collect();

    choices.push(Choice::new(BACK.to_owned(), locale.message(back_key, &[])));

    Ok(console.choice(label, choices).await?)
}

/// A line under a question, which tells what the answer is for.
pub fn hint(console: &mut Console, text: &str) {
    console.markup(format!("<fg=gray>{}</>", escape_markup(text)));
}

/// The value of a case of an enum, as the pages send it.
pub fn value_of<T: Serialize>(case: &T) -> String {
    serde_json::to_value(case)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// The cases of an enum as the options of a choice, labelled with their translation in the group.
pub fn enum_choices<T>(cases: &[T], group: &str, locale: Locale) -> Vec<Choice<T>>
where
    T: Serialize + Clone + Eq + Send + 'static,
{
    cases
        .iter()
        .map(|case| {
            Choice::new(
                case.clone(),
                locale.message(&format!("{group}.{}", value_of(case)), &[]),
            )
        })
        .collect()
}

/// A number typed as a JSON number, for the rules to compare it as the page sends it; anything else as it was typed,
/// for the rules to refuse it.
pub fn number(answer: &str) -> serde_json::Value {
    answer.trim().parse::<u64>().map_or_else(
        |_| serde_json::Value::String(answer.to_owned()),
        serde_json::Value::from,
    )
}
