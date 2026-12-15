//! The settings of a project in the console, a section for each page of its settings: the answers are checked by the
//! input of the matching page, and only who may manage the project changes them.

use laravel::console::{Choice, Console, command};
use laravel::db::DatabaseManager;
use laravel::prelude::*;
use laravel::validation::{InvalidInput, Validate};
use serde_json::{Value, json};

use crate::console::account;
use crate::console::form::{self, Attributes};
use crate::console::menu;
use crate::http::handlers::archived_conversations::{self, ArchivedConversation};
use crate::http::handlers::driver_config::ConnectionInput;
use crate::http::handlers::project::{self, ProjectDeletion, ProjectInfo};
use crate::http::handlers::project_memory::{self, MemoryInput};
use crate::http::handlers::project_settings as settings_page;
use crate::lang::Locale;
use crate::models::{Conversation, Driver, DriverConfig, MemoryEntry, MemoryNote, Project, ProjectPolicy, User};
use crate::ssh::{SshAuth, Tunnels};

/// The names of the fields of the connection in the messages.
const CONNECTION_ATTRIBUTES: Attributes = &[];

/// Change the settings of a project: information, database, tables of the agent, memory, archives and deletion.
#[command("project:settings")]
pub async fn project_settings(
    /// The id or the name of the project; asked when it is not given.
    project: Option<String>,
    /// The username to log in with; the password is always asked.
    #[arg(long)]
    name: Option<String>,
    console: &mut Console,
) -> laravel::Result<u8> {
    let locale = Locale::of_system();
    let Some(user) = account::authenticate(console, name, locale).await? else {
        return Ok(1);
    };
    let Some(mut project) = account::choose_project(console, &user, project, locale).await? else {
        return Ok(1);
    };

    if !user.can(ProjectPolicy::update, &project).await? {
        console.error(locale.message("console.privileges.manage_denied", &[("project", &project.name)]));

        return Ok(1);
    }

    loop {
        let read_only = DriverConfig::query()
            .filter(DriverConfig::project_id.eq(project.id))
            .first()
            .await?
            .is_some_and(|config| config.read_only);
        let read_only_label = if read_only {
            "commands.disable_read_only"
        } else {
            "commands.enable_read_only"
        };
        let actions = [
            ("info", "projects.settings.nav.general"),
            ("connection", "projects.settings.nav.database"),
            ("read_only", read_only_label),
            ("agent_tables", "projects.settings.nav.agent_tables"),
            ("memory", "projects.settings.nav.memory"),
            ("archives", "projects.settings.nav.archives"),
            ("deletion", "projects.delete.title"),
        ]
        .map(|(action, label)| (action.to_owned(), locale.message(label, &[])))
        .to_vec();
        let label = locale.message("projects.settings.description", &[("project", &project.name)]);
        let chosen = menu::choose(console, locale, label, actions, "console.quit").await?;

        match chosen.as_str() {
            "info" => info(console, locale, &mut project).await?,
            "connection" => connection(console, locale, &project).await?,
            "read_only" => {
                settings_page::set_read_only(&project, !read_only).await?;

                let message = if read_only {
                    "projects.read_only.disabled"
                } else {
                    "projects.read_only.enabled"
                };

                console.success(locale.message(message, &[]));
            }
            "agent_tables" => agent_tables(console, locale, &project).await?,
            "memory" => memory(console, locale, &project).await?,
            "archives" => archives(console, locale, &project, &user).await?,
            "deletion" => {
                if delete(console, locale, &project).await? {
                    return Ok(0);
                }
            }
            _ => return Ok(0),
        }
    }
}

/// The name and the description of the project, and the working directory of its agent.
async fn info(console: &mut Console, locale: Locale, project: &mut Project) -> laravel::Result<()> {
    let name = console
        .ask(locale.message("projects.form.name", &[]))
        .default(project.name.clone())
        .required(true)
        .await?;
    let description = console
        .ask(locale.message("projects.form.description", &[]))
        .default(project.description.clone().unwrap_or_default())
        .required(true)
        .await?;
    menu::hint(
        console,
        &locale.message("projects.settings.general.path_description", &[]),
    );
    let path = console
        .ask(locale.message("console.project_settings.path", &[]))
        .default(project.path.clone())
        .required(true)
        .await?;
    let answers = json!({ "name": name, "description": description, "path": path });
    let Some(input) =
        form::validated::<ProjectInfo>(console, locale, ProjectInfo::declared_rules(), answers, &[]).await?
    else {
        return Ok(());
    };

    match settings_page::save_info(project, input).await {
        Ok(()) => console.success(locale.message("projects.messages.info_saved", &[])),
        Err(error) => form::report_refusal(console, locale, error, &[])?,
    }

    Ok(())
}

/// The connection to the database of the project, only saved once the database answers.
async fn connection(console: &mut Console, locale: Locale, project: &Project) -> laravel::Result<()> {
    let config = DriverConfig::query()
        .filter(DriverConfig::project_id.eq(project.id))
        .first()
        .await?;

    if let Some(config) = &config {
        show_connection(console, locale, config);
    }

    if !console
        .confirm(locale.message("projects.settings.database.change_title", &[]))
        .default(false)
        .await?
    {
        return Ok(());
    }

    console.warn(locale.message("projects.settings.database.change_message", &[]));

    let mut answers = ask_connection(console, locale, project, config.as_ref()).await?;
    let database = laravel::resolve::<DatabaseManager>().await?;
    let tunnels = laravel::resolve::<Tunnels>().await?;

    // A server met for the first time is trusted once its fingerprint is checked, then the connection is tried again.
    loop {
        let Some(input) = form::validated::<ConnectionInput>(
            console,
            locale,
            ConnectionInput::declared_rules(),
            answers.clone(),
            CONNECTION_ATTRIBUTES,
        )
        .await?
        else {
            return Ok(());
        };
        let saved = console
            .spin(
                locale.message("console.project_settings.connection.testing", &[]),
                async || {
                    Ok::<_, laravel::Error>(settings_page::save_connection(project, &input, &database, &tunnels).await)
                },
            )
            .await?;
        let error = match saved {
            Ok(()) => {
                console.success(locale.message("projects.settings.database.saved", &[]));

                return Ok(());
            }
            Err(error) => error,
        };
        let unknown_key = error.downcast_ref::<InvalidInput>().and_then(|errors| {
            let fingerprint = errors.errors().get("hostKey")?.first()?.clone();
            let server = errors.errors().get("hostKeyServer")?.first()?.clone();

            Some((server, fingerprint))
        });
        let Some((server, fingerprint)) = unknown_key else {
            return form::report_refusal(console, locale, error, CONNECTION_ATTRIBUTES);
        };

        console.note(
            locale.message("projects.form.ssh_trust_title", &[]),
            locale.message(
                "projects.form.ssh_trust_description",
                &[("server", &server), ("fingerprint", &fingerprint)],
            ),
        );

        if !console
            .confirm(locale.message("projects.form.ssh_trust", &[]))
            .default(false)
            .await?
        {
            return Ok(());
        }

        answers["ssh"]["trusted_key"] = json!(fingerprint);
    }
}

fn show_connection(console: &mut Console, locale: Locale, config: &DriverConfig) {
    let settings = config.settings();
    let unset = || "—".to_owned();

    console.table(
        [
            locale.message("projects.settings.database.connection", &[]),
            String::new(),
        ],
        [
            (
                "console.project_settings.connection.driver",
                settings.driver.name().to_owned(),
            ),
            ("projects.status.host", settings.host.clone().unwrap_or_else(unset)),
            ("projects.status.port", settings.port.clone().unwrap_or_else(unset)),
            (
                "projects.status.username",
                settings.username.clone().unwrap_or_else(unset),
            ),
            ("projects.status.database", settings.database.clone()),
            (
                "projects.form.use_ssh",
                settings.ssh.as_ref().map_or_else(unset, |ssh| ssh.host.clone()),
            ),
        ]
        .map(|(label, value)| [locale.message(label, &[]), value]),
    );
}

/// The answers of the connection form. Those of a database of the same driver start from the current connection, and a
/// secret left empty keeps the saved one.
async fn ask_connection(
    console: &mut Console,
    locale: Locale,
    project: &Project,
    config: Option<&DriverConfig>,
) -> laravel::Result<Value> {
    let saved = config.map(DriverConfig::settings);
    let driver = console
        .choice(
            locale.message("console.project_settings.connection.driver", &[]),
            [Driver::Mysql, Driver::Mariadb, Driver::Pgsql, Driver::Sqlite]
                .map(|driver| Choice::new(driver, driver.name())),
        )
        .default(saved.as_ref().map_or(Driver::Mysql, |saved| saved.driver))
        .await?;
    let current = saved.filter(|saved| saved.driver == driver);
    let text = |value: Option<&String>| value.cloned().unwrap_or_default();

    if driver == Driver::Sqlite {
        let database = console
            .ask(locale.message("console.project_settings.connection.sqlite_file", &[]))
            .default(text(current.as_ref().map(|current| &current.database)))
            .required(true)
            .await?;
        let create = console
            .confirm(locale.message("projects.form.create_database", &[]))
            .default(false)
            .await?;

        return Ok(json!({
            "driver_id": driver.id(),
            "database": database,
            "from_id": project.key(),
            "create_database_if_not_exists": create,
        }));
    }

    let host = console
        .ask(locale.message("projects.form.host", &[]))
        .placeholder(locale.message("projects.form.host_placeholder", &[]))
        .default(text(current.as_ref().and_then(|current| current.host.as_ref())))
        .required(true)
        .await?;
    let port = console
        .ask(locale.message("projects.form.port", &[]))
        .placeholder(locale.message("projects.form.port_placeholder", &[]))
        .default(text(current.as_ref().and_then(|current| current.port.as_ref())))
        .required(true)
        .await?;
    let username = console
        .ask(locale.message("projects.form.username", &[]))
        .placeholder(locale.message("projects.form.username_placeholder", &[]))
        .default(text(current.as_ref().and_then(|current| current.username.as_ref())))
        .required(true)
        .await?;

    if current.is_some() {
        menu::hint(
            console,
            &locale.message("console.project_settings.connection.keep_password", &[]),
        );
    }

    let password = console
        .password(locale.message("projects.form.password", &[]))
        .default("")
        .required(current.is_none())
        .await?;
    let database = console
        .ask(locale.message("projects.form.database", &[]))
        .placeholder(locale.message("projects.form.database_placeholder", &[]))
        .default(text(current.as_ref().map(|current| &current.database)))
        .required(true)
        .await?;
    let create = console
        .confirm(locale.message("projects.form.create_database", &[]))
        .default(false)
        .await?;
    let current_ssh = current.as_ref().and_then(|current| current.ssh.as_ref());
    let mut answers = json!({
        "driver_id": driver.id(),
        "host": host,
        "port": port,
        "username": username,
        "password": password,
        "database": database,
        "from_id": project.key(),
        "create_database_if_not_exists": create,
    });

    if !console
        .confirm(locale.message("projects.form.use_ssh", &[]))
        .default(current_ssh.is_some())
        .await?
    {
        return Ok(answers);
    }

    menu::hint(console, &locale.message("projects.form.ssh_database_host_hint", &[]));
    let ssh_host = console
        .ask(locale.message("console.project_settings.connection.ssh_host", &[]))
        .placeholder(locale.message("projects.form.ssh_host_placeholder", &[]))
        .default(current_ssh.map(|ssh| ssh.host.clone()).unwrap_or_default())
        .required(true)
        .await?;
    let ssh_port = console
        .ask(locale.message("console.project_settings.connection.ssh_port", &[]))
        .placeholder(locale.message("projects.form.ssh_port_placeholder", &[]))
        .default(current_ssh.and_then(|ssh| ssh.port).unwrap_or(22).to_string())
        .await?;
    let ssh_user = console
        .ask(locale.message("projects.form.ssh_user", &[]))
        .placeholder(locale.message("projects.form.ssh_user_placeholder", &[]))
        .default(current_ssh.map(|ssh| ssh.user.clone()).unwrap_or_default())
        .required(true)
        .await?;
    let auth = console
        .choice(
            locale.message("projects.form.ssh_auth", &[]),
            [SshAuth::Agent, SshAuth::Key, SshAuth::Password].map(|auth| {
                Choice::new(
                    auth,
                    locale.message(&format!("projects.form.ssh_auth_{}", menu::value_of(&auth)), &[]),
                )
            }),
        )
        .default(current_ssh.map_or(SshAuth::Agent, |ssh| ssh.auth))
        .await?;
    let mut ssh = json!({ "host": ssh_host, "port": ssh_port, "user": ssh_user, "auth": menu::value_of(&auth) });

    match auth {
        SshAuth::Agent => {}
        SshAuth::Key => {
            menu::hint(console, &locale.message("projects.form.ssh_id_file_description", &[]));
            ssh["id_file"] = json!(
                console
                    .ask(locale.message("projects.form.ssh_id_file", &[]))
                    .placeholder(locale.message("projects.form.ssh_id_file_placeholder", &[]))
                    .default(current_ssh.and_then(|ssh| ssh.id_file.clone()).unwrap_or_default())
                    .required(true)
                    .await?
            );
            ssh["passphrase"] = json!(
                console
                    .password(locale.message("projects.form.ssh_passphrase", &[]))
                    .default("")
                    .await?
            );
        }
        SshAuth::Password => {
            ssh["password"] = json!(
                console
                    .password(locale.message("projects.form.ssh_password", &[]))
                    .default("")
                    .await?
            );
        }
    }

    answers["ssh"] = ssh;

    Ok(answers)
}

/// The tables of the database the agent of the project may see.
async fn agent_tables(console: &mut Console, locale: Locale, project: &Project) -> laravel::Result<()> {
    let config = DriverConfig::query()
        .filter(DriverConfig::project_id.eq(project.id))
        .first_or_fail()
        .await?;
    let database = laravel::resolve::<DatabaseManager>().await?;
    let tunnels = laravel::resolve::<Tunnels>().await?;
    let tables = match config.tables_info(&database, &tunnels).await {
        Ok(tables) => tables,
        Err(error) => {
            console.error(locale.message("projects.messages.tables_unreadable", &[("error", &error.to_string())]));

            return Ok(());
        }
    };

    if tables.is_empty() {
        console.warn(locale.message("console.project_settings.no_tables", &[]));

        return Ok(());
    }

    let names: Vec<String> = tables.iter().map(|table| table.name.clone()).collect();
    let accessible: Vec<String> = tables
        .iter()
        .filter(|table| table.agent_access_enabled)
        .map(|table| table.name.clone())
        .collect();

    menu::hint(
        console,
        &locale.message("projects.settings.agent_tables.description", &[]),
    );
    let chosen = console
        .multiselect(
            locale.message("projects.settings.agent_tables.title", &[]),
            names.clone(),
        )
        .default(accessible)
        .searchable()
        .await?;
    let disabled: Vec<String> = names.into_iter().filter(|name| !chosen.contains(name)).collect();

    settings_page::save_agent_tables(project, disabled).await?;
    console.success(locale.message("projects.messages.agent_tables_saved", &[]));

    Ok(())
}

/// What the agent remembers about the project from one conversation to the next, listed before each choice.
async fn memory(console: &mut Console, locale: Locale, project: &Project) -> laravel::Result<()> {
    loop {
        let notes = MemoryEntry::notes(project.id).await?;

        if notes.is_empty() {
            console.warn(locale.message("projects.settings.memory.empty", &[]));
        } else {
            console.table(
                [
                    "#".to_owned(),
                    locale.message("console.project_settings.memory.date", &[]),
                    locale.message("console.project_settings.memory.note", &[]),
                ],
                notes.iter().enumerate().map(|(index, note)| {
                    let date = if note.date.is_empty() {
                        "—".to_owned()
                    } else {
                        note.date.clone()
                    };

                    [(index + 1).to_string(), date, note.note.clone()]
                }),
            );
        }

        let mut actions = vec![("add", "console.project_settings.memory.add")];

        if !notes.is_empty() {
            actions.extend([
                ("edit", "console.project_settings.memory.edit"),
                ("remove", "projects.settings.memory.remove_entry"),
                ("clear", "projects.settings.memory.clear_title"),
            ]);
        }

        let actions = actions
            .into_iter()
            .map(|(action, label)| (action.to_owned(), locale.message(label, &[])))
            .collect();
        let label = locale.message("projects.settings.memory.title", &[]);
        let chosen = menu::choose(console, locale, label, actions, "console.back").await?;
        let mut entries: Vec<Value> = notes
            .iter()
            .map(|note| json!({ "date": note.date, "note": note.note }))
            .collect();

        match chosen.as_str() {
            "add" => {
                let note = console
                    .ask(locale.message("console.project_settings.memory.note", &[]))
                    .placeholder(locale.message("projects.settings.memory.placeholder", &[]))
                    .required(true)
                    .await?;

                entries.push(json!({ "date": null, "note": note }));
            }
            "edit" => {
                let index = choose_entry(console, locale, &notes, "console.project_settings.memory.edit").await?;
                let note = console
                    .ask(locale.message("console.project_settings.memory.note", &[]))
                    .default(notes[index].note.clone())
                    .required(true)
                    .await?;

                // A changed entry takes the date of the day, as when the agent rewrites it.
                entries[index] = json!({ "date": null, "note": note });
            }
            "remove" => {
                let index = choose_entry(console, locale, &notes, "projects.settings.memory.remove_entry").await?;

                entries.remove(index);
            }
            "clear" => {
                menu::hint(
                    console,
                    &locale.message("projects.settings.memory.clear_description", &[]),
                );

                if !console
                    .confirm(locale.message("projects.settings.memory.clear_title", &[]))
                    .default(false)
                    .await?
                {
                    continue;
                }

                entries.clear();
            }
            _ => return Ok(()),
        }

        save_memory(console, locale, project, entries).await?;
    }
}

/// The index of the chosen entry, numbered from 1 like the table.
async fn choose_entry(
    console: &mut Console,
    locale: Locale,
    notes: &[MemoryNote],
    label: &str,
) -> laravel::Result<usize> {
    let choices: Vec<Choice<usize>> = notes
        .iter()
        .enumerate()
        .map(|(index, note)| {
            let mut text: String = note.note.chars().take(80).collect();

            if note.note.chars().count() > 80 {
                text.push('…');
            }

            Choice::new(index, format!("{}. {text}", index + 1))
        })
        .collect();

    Ok(console.choice(locale.message(label, &[]), choices).await?)
}

async fn save_memory(
    console: &mut Console,
    locale: Locale,
    project: &Project,
    entries: Vec<Value>,
) -> laravel::Result<()> {
    let Some(input) = form::validated::<MemoryInput>(
        console,
        locale,
        MemoryInput::declared_rules(),
        json!({ "entries": entries }),
        &[],
    )
    .await?
    else {
        return Ok(());
    };

    match project_memory::save(project, input).await {
        Ok(()) => console.success(locale.message("projects.messages.memory_saved", &[])),
        Err(error) => form::report_refusal(console, locale, error, &[])?,
    }

    Ok(())
}

/// The conversations of the project the user archived, which they can restore or delete for good.
async fn archives(console: &mut Console, locale: Locale, project: &Project, user: &User) -> laravel::Result<()> {
    loop {
        let archived = archived_conversations::archived_of(project, user).await?;

        if archived.is_empty() {
            console.warn(locale.message("conversations.no_archives", &[]));
        } else {
            console.table(
                ["title", "messages", "archived"]
                    .map(|column| locale.message(&format!("console.project_settings.archives.{column}"), &[])),
                archived.iter().map(|conversation| {
                    [
                        title_of(conversation),
                        conversation.messages_count.to_string(),
                        conversation.updated_at.format("%Y-%m-%d %H:%M"),
                    ]
                }),
            );
        }

        let actions = if archived.is_empty() {
            Vec::new()
        } else {
            [
                ("restore", "console.project_settings.archives.restore"),
                ("delete", "console.project_settings.archives.delete"),
                ("delete_all", "conversations.delete_all_title"),
            ]
            .map(|(action, label)| (action.to_owned(), locale.message(label, &[])))
            .to_vec()
        };
        let label = locale.message("projects.settings.nav.archives", &[]);
        let chosen = menu::choose(console, locale, label, actions, "console.back").await?;

        match chosen.as_str() {
            "restore" => {
                let mut conversation = choose_archive(
                    console,
                    locale,
                    project,
                    user,
                    &archived,
                    "console.project_settings.archives.restore",
                )
                .await?;
                let title = conversation.title.clone().unwrap_or_default();

                laravel::model::update!(conversation { is_archived: false }).await?;
                console.success(locale.message("console.project_settings.archives.restored", &[("title", &title)]));
            }
            "delete" => {
                let conversation = choose_archive(
                    console,
                    locale,
                    project,
                    user,
                    &archived,
                    "console.project_settings.archives.delete",
                )
                .await?;
                let title = conversation.title.clone().unwrap_or_default();

                menu::hint(
                    console,
                    &locale.message("conversations.delete_archived_description", &[("title", &title)]),
                );

                if console
                    .confirm(locale.message("console.project_settings.archives.delete", &[]))
                    .default(false)
                    .await?
                {
                    conversation.delete().await?;
                    console.success(locale.choice("conversations.notices.archives_deleted", 1, &[]));
                }
            }
            "delete_all" => {
                let count = archived.len() as u64;

                menu::hint(
                    console,
                    &locale.choice("conversations.delete_all_description", count, &[]),
                );

                if console
                    .confirm(locale.message("conversations.delete_all_title", &[]))
                    .default(false)
                    .await?
                {
                    let deleted = archived_conversations::delete_archives(project, user).await?;

                    console.success(locale.choice("conversations.notices.archives_deleted", deleted, &[]));
                }
            }
            _ => return Ok(()),
        }
    }
}

fn title_of(conversation: &ArchivedConversation) -> String {
    conversation.title.clone().unwrap_or_else(|| "—".to_owned())
}

/// The archive chosen among those of the user in the project, so that it is always theirs.
async fn choose_archive(
    console: &mut Console,
    locale: Locale,
    project: &Project,
    user: &User,
    archived: &[ArchivedConversation],
    label: &str,
) -> laravel::Result<Conversation> {
    let id = console
        .choice(
            locale.message(label, &[]),
            archived
                .iter()
                .map(|conversation| Choice::new(conversation.id.to_string(), title_of(conversation)))
                .collect::<Vec<_>>(),
        )
        .searchable()
        .await?;
    let id = id.parse().map_err(|_| laravel::abort(404))?;

    archived_conversations::archived(project, user, id).await
}

/// The deletion of the project, confirmed by typing its name; whether it is deleted.
async fn delete(console: &mut Console, locale: Locale, project: &Project) -> laravel::Result<bool> {
    console.warn(locale.message("projects.settings.danger_zone.delete_description", &[]));
    menu::hint(
        console,
        &locale.message("console.project_settings.type_name", &[("name", &project.name)]),
    );
    let name = console
        .ask(locale.message("projects.delete.name_label", &[]))
        .default("")
        .await?;
    let Some(input) = form::validated::<ProjectDeletion>(
        console,
        locale,
        ProjectDeletion::declared_rules(),
        json!({ "name": name }),
        &[],
    )
    .await?
    else {
        return Ok(false);
    };

    match project::delete_project(project.clone(), &input).await {
        Ok(()) => {
            console.success(locale.message("projects.deleted", &[("project", &project.name)]));

            Ok(true)
        }
        Err(error) => {
            form::report_refusal(console, locale, error, &[])?;

            Ok(false)
        }
    }
}
