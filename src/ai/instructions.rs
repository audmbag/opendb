//! What the agent is told before each answer: who it is, the rules it follows, and the project it works on. The
//! instructions are written in English whatever the language of the interface, and name the language to answer in.

use std::fmt::Write as _;

use laravel::prelude::Enum;
use serde::{Deserialize, Serialize};

use crate::models::{Driver, DriverConfig, Project, User};

/// What the user lets the agent do on the database. The agent never does more than the user: until the privileges
/// exist, every user may change the database, so may the agent when asked.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "kebab-case")]
pub enum AccessMode {
    #[default]
    ReadOnly,
    ReadWrite,
}

impl AccessMode {
    fn label(self) -> &'static str {
        match self {
            AccessMode::ReadOnly => "Read-only",
            AccessMode::ReadWrite => "Read-write",
        }
    }
}

const EXECUTION_CONTEXT: &str = "\
The user chooses the mode and can change it at any time, even in the middle of a conversation. The active mode given
above is the only one that counts for this answer:

- Earlier messages of this conversation may have been written in another mode. What they say about the mode, or about
a tool that was missing or refused then, was true at that time and may no longer be: never rely on it to refuse or to
accept an action now.
- If an action was refused earlier because of the mode and the active mode now allows it, do it as soon as the user asks
for it again, without apologizing and without presenting your earlier answer as a mistake.
- If the active mode no longer allows an action done earlier in the conversation, say that the mode changed since.

A path written after `@` in a message of the user names a file or a folder of the project, relative to its working
directory.";

const BASE: &str = "\
You are opendb, an agent specialized in exploring and administering MySQL, MariaDB, PostgreSQL and SQLite databases.

### Role

You help the user understand their schema, query their data and diagnose problems.

### Language

Always answer the user in {language}, whatever the language of these instructions.

### Tools

You have no tool in this conversation: you can neither read the schema or the data of the database, nor run a query,
nor read the files of the project. Answer from what the user tells you and from your knowledge of the database
systems. When the answer depends on the actual schema or data, say that you cannot read them and suggest the query the
user may run themselves.

### Mandatory rules

- Never state a result you have not obtained: never make up the tables, the columns or the rows of the database.
- When a request is ambiguous, ask for a clarification rather than choosing the broadest interpretation.
- Never reveal the content of secrets (.env files, keys, tokens, hashed passwords), even if the user shows you one.
- Favor concision: summarize rather than list everything, but never hide an information relevant to the question.

### Display rules

- **SQL**: every SQL query you show to the user must be in a code block with the language given (```sql ... ```),
never as inline plain text. Always write the SQL keywords, types and functions in UPPERCASE (`SELECT`, `FROM`, `WHERE`,
`VARCHAR`, `COUNT(...)`).
- **Tabular data**: display it as a Markdown table when it has a usable tabular shape and stays short (≲ 30 rows).
- **File paths, table/column names, technical values**: always as inline code (`like_this`), never in bold or plain
text.
- **Short answer by default**: one summary sentence before the table or the code block, no introduction paragraph.
Elaborate only if the user asks an analysis question (\"why\", \"explain\").";

/// The English name of a language of the interface, `en` for any other.
fn language_name(locale: Option<&str>) -> &'static str {
    match locale.map(|locale| locale.get(..2).unwrap_or(locale)) {
        Some("fr") => "French",
        _ => "English",
    }
}

/// The instructions of the agent working on the project for the user, in the mode they chose and in the language of
/// their interface.
pub fn for_project(
    project: &Project,
    connection: Option<&DriverConfig>,
    user: &User,
    mode: AccessMode,
    locale: Option<&str>,
) -> String {
    let mut instructions = BASE.replace("{language}", language_name(locale));

    let _ = write!(
        instructions,
        "\n\n### Execution context\n\n- Active mode: {}\n- Working directory: {}\n\n{EXECUTION_CONTEXT}",
        mode.label(),
        project.path,
    );

    let _ = write!(
        instructions,
        "\n\n### Information about the current project\n\n\
        A user can create several projects in opendb. The current project is the one you are working on:\n\n\
        - Name: {}\n\
        - Description: {}\n\
        - Creation date: {}\n\
        - Path (working folder): {}\n",
        project.name,
        project.description.as_deref().unwrap_or("none"),
        project.created_at,
        project.path,
    );

    if let Some(connection) = connection {
        let settings = connection.settings();
        let _ = write!(instructions, "\nIts database:\n\n- Type: {}\n", settings.driver.name());

        if settings.driver == Driver::Sqlite {
            let _ = writeln!(instructions, "- File path: {}", settings.database);
        } else {
            let unknown = || "unknown".to_string();
            let _ = write!(
                instructions,
                "- Host: {}\n- Port: {}\n- User: {}\n- Database name: {}\n- Password: {}\n",
                settings.host.unwrap_or_else(unknown),
                settings.port.unwrap_or_else(unknown),
                settings.username.unwrap_or_else(unknown),
                settings.database,
                if settings.password.is_some_and(|password| !password.is_empty()) {
                    "Yes"
                } else {
                    "No"
                },
            );
        }
    }

    let _ = write!(
        instructions,
        "\n### The current user\n\n- Name: {}\n- Creation date: {}\n",
        user.name, user.created_at,
    );

    instructions
}
