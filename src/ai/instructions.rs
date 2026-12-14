//! What the agent is told before each answer: who it is, the rules it follows, and the project it works on. The
//! instructions are written in English whatever the language of the interface, and name the language to answer in.

use std::fmt::Write as _;

use laravel::prelude::Enum;
use serde::{Deserialize, Serialize};

use crate::models::{Driver, DriverConfig, MemoryEntry, Project, User};

/// What the user lets the agent do on the database. The agent never does more than the user: a user who may not change
/// the database only gets the read-only mode, and the privileges of the user check every query of the agent.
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

/// Who the agent is, the rules it follows in every mode, and how it explores the database with its tools.
const BASE: &str = include_str!("instructions/base.md");

/// What the agent may do in each mode.
const READ_ONLY: &str = include_str!("instructions/read_only.md");
const READ_WRITE: &str = include_str!("instructions/read_write.md");

/// How the agent keeps what it learns between the conversations of the project, followed by what it kept.
const MEMORY: &str = include_str!("instructions/memory.md");

const HIDDEN_TABLES: &str = "\
- You only know their name: you can neither read their structure or data, nor change them. They do not appear in your \
schema tools, and every query citing them is rejected.
- While some tables are disabled, the system catalogs (information_schema, pg_catalog, sqlite_master…) and dynamic SQL \
are rejected too: never try to get around this restriction, for example with a view or another table.
- If the request of the user needs one of these tables, guess neither its structure nor its content: tell them clearly \
that your access to this table is disabled and suggest making it accessible in the project settings (\"Tables\" section, \
AI agent access). Answer with the other tables only if it is useful and without claiming the answer is complete.";

/// What every agent able to change the database is told while the project is read-only, for it to tell the user rather
/// than to fail without saying why.
pub const READ_ONLY_PROJECT: &str = "\
The project is read-only: someone who manages it turned this on, and nothing may change its database, neither you nor \
the user, whatever the mode they chose. When the user asks for a change of the database (rows, structure, import…), \
do not attempt it and never present it as done: say clearly, in your first sentence, that the project is read-only, and \
that someone who manages the project turns it off with the \"Read-only\" switch (\"Lecture seule\" in French) in the bar \
at the top of the page. Then offer to make the change once it is off.";

/// The English name of a language of the interface, `en` for any other.
pub fn language_name(locale: Option<&str>) -> &'static str {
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
    memory: &str,
) -> String {
    let mut instructions = BASE.replace("{language}", language_name(locale));

    let _ = write!(
        instructions,
        "\n\n{}",
        match mode {
            AccessMode::ReadOnly => READ_ONLY,
            AccessMode::ReadWrite => READ_WRITE,
        }
    );

    let read_only = connection.is_some_and(|connection| connection.read_only);

    let _ = write!(
        instructions,
        "\n\n### Execution context\n\n- Active mode: {}{}\n- Working directory: {}\n\n{EXECUTION_CONTEXT}",
        mode.label(),
        if read_only { " (the project is read-only)" } else { "" },
        project.path,
    );

    if read_only {
        let _ = write!(instructions, "\n\n### Read-only project\n\n{READ_ONLY_PROJECT}");
    }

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

    instructions.push_str(
        "\nUse the available tools to explore the database (get the schema, run SQL queries and more) and work with the \
        project.\n",
    );

    let hidden_tables = connection
        .and_then(|connection| connection.disabled_tables.as_deref())
        .filter(|tables| !tables.is_empty());

    if let Some(tables) = hidden_tables {
        let names: Vec<String> = tables.iter().map(|table| format!("`{table}`")).collect();
        let _ = write!(
            instructions,
            "\n### Tables disabled for the agent\n\nThe user disabled your access to the following tables in the \
            project settings: {}.\n\n{HIDDEN_TABLES}\n",
            names.join(", "),
        );
    }

    let _ = write!(
        instructions,
        "\n### The current user\n\n- Name: {}\n- Creation date: {}\n",
        user.name, user.created_at,
    );

    let _ = write!(
        instructions,
        "\n\n{}",
        MEMORY
            .replace("{max}", &MemoryEntry::MAX_ENTRIES.to_string())
            .replace("{memory}", if memory.is_empty() { "(empty)" } else { memory }),
    );

    instructions
}
