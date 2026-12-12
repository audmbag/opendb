//! The SQL editor of a project: the .sql files of its tabs and their folders, the snippets of the completion, and the
//! review of a statement by the agent. Its runs go through the console ([`crate::query_console`]).

pub mod files;
pub mod review;
pub mod snippets;

use std::collections::HashMap;
use std::sync::LazyLock;

static FRENCH: LazyLock<HashMap<String, String>> =
    LazyLock::new(|| serde_json::from_str(include_str!("../../lang/fr.json")).unwrap_or_default());
static ENGLISH: LazyLock<HashMap<String, String>> =
    LazyLock::new(|| serde_json::from_str(include_str!("../../lang/en.json")).unwrap_or_default());

/// The word naming a new file or folder of the editor, in the language of the page: `sans-titre`, `untitled`…
pub fn untitled(locale: Option<&str>, folder: bool) -> String {
    let key = if folder {
        "sql_editor.untitled_folder"
    } else {
        "sql_editor.untitled_file"
    };
    let translations = match locale.map(|locale| locale.get(..2).unwrap_or(locale)) {
        Some("fr") => &*FRENCH,
        _ => &*ENGLISH,
    };

    translations
        .get(key)
        .cloned()
        .unwrap_or_else(|| if folder { "new-folder" } else { "untitled" }.to_owned())
}
