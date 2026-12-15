//! The privileges of the users and the roles managed from the terminal, like GRANT, REVOKE and SHOW GRANTS in MySQL:
//! what is not given as an option is asked, and the input of the page checks the answers.

use laravel::console::{Choice, Console, command};
use laravel::prelude::*;
use laravel::str::Ulid;
use laravel::validation::Validate;
use serde_json::json;

use crate::console::account::{self, choose_account, choose_role};
use crate::console::form::{self, Attributes};
use crate::http::handlers::grants::{self, GrantInput};
use crate::lang::Locale;
use crate::models::{DriverConfig, Project, User, UserPolicy};
use crate::privileges::{self, Grantee, Privilege, PrivilegeLevel, PrivilegeSet, TableAccess};
use crate::ssh::Tunnels;
use crate::tables::{Browser, Schemas};

/// The names of the fields in the messages, as the page of the privileges gives them.
const ATTRIBUTES: Attributes = &[
    ("privileges", "users.fields.privileges"),
    ("table", "users.fields.table"),
];

/// Show the privileges of a user or a role as GRANT statements, like SHOW GRANTS in MySQL.
#[command("privilege:show")]
pub async fn show(
    /// The name of the user, or of the role with --role; your own privileges when it is not given.
    grantee: Option<String>,
    /// Show the privileges of a role instead of a user.
    #[arg(long)]
    role: bool,
    /// The username to log in with; the password is always asked.
    #[arg(long)]
    name: Option<String>,
    console: &mut Console,
) -> laravel::Result<u8> {
    let locale = Locale::of_system();
    let Some(actor) = account::authenticate(console, name, locale).await? else {
        return Ok(1);
    };
    let asks_for_others = role || grantee.as_ref().is_some_and(|grantee| *grantee != actor.name);

    // Like SHOW GRANTS FOR in MySQL, the privileges of someone else are only shown to who manages the accounts.
    if asks_for_others && !actor.can(UserPolicy::view_any, ()).await? {
        console.error(locale.message("users.errors.denied", &[]));

        return Ok(1);
    }

    let grantee = match (role, grantee) {
        (true, given) => choose_role(console, given, locale).await?.map(Grantee::Role),
        (false, None) => Some(Grantee::User(actor)),
        (false, given) => choose_account(console, given, locale).await?.map(Grantee::User),
    };
    let Some(grantee) = grantee else {
        return Ok(1);
    };

    show_grants(console, &grantee).await?;

    Ok(0)
}

/// Grant privileges to a user or a role, like GRANT in MySQL.
#[command("privilege:grant")]
pub async fn grant(
    /// The name of the user, or of the role with --role; asked when it is not given.
    grantee: Option<String>,
    /// Grant the privileges to a role instead of a user.
    #[arg(long)]
    role: bool,
    /// A privilege, like select or send-mail, or all; asked when none is given.
    #[arg(long)]
    privilege: Vec<String>,
    /// The id or the name of the project; on the whole instance without it.
    #[arg(long)]
    project: Option<String>,
    /// A table of the project; on the whole project without it.
    #[arg(long)]
    table: Option<String>,
    /// Let the grantee grant these privileges too.
    #[arg(long)]
    with_grant_option: bool,
    /// The username to log in with; the password is always asked.
    #[arg(long)]
    name: Option<String>,
    console: &mut Console,
) -> laravel::Result<u8> {
    let change = Change {
        grantee,
        role,
        privileges: privilege,
        project,
        table,
        grant_option: with_grant_option,
        grants: true,
    };

    change.run(console, name).await
}

/// Revoke privileges from a user or a role, like REVOKE in MySQL.
#[command("privilege:revoke")]
pub async fn revoke(
    /// The name of the user, or of the role with --role; asked when it is not given.
    grantee: Option<String>,
    /// Revoke the privileges of a role instead of a user.
    #[arg(long)]
    role: bool,
    /// A privilege, like select or send-mail, or all; asked when none is given.
    #[arg(long)]
    privilege: Vec<String>,
    /// The id or the name of the project; on the whole instance without it.
    #[arg(long)]
    project: Option<String>,
    /// A table of the project; on the whole project without it.
    #[arg(long)]
    table: Option<String>,
    /// Only take back the right to grant these privileges.
    #[arg(long)]
    grant_option: bool,
    /// The username to log in with; the password is always asked.
    #[arg(long)]
    name: Option<String>,
    console: &mut Console,
) -> laravel::Result<u8> {
    let change = Change {
        grantee,
        role,
        privileges: privilege,
        project,
        table,
        grant_option,
        grants: false,
    };

    change.run(console, name).await
}

/// A grant or a revocation, as the options describe it.
struct Change {
    grantee: Option<String>,
    role: bool,
    privileges: Vec<String>,
    project: Option<String>,
    table: Option<String>,
    grant_option: bool,
    grants: bool,
}

impl Change {
    async fn run(self, console: &mut Console, name: Option<String>) -> laravel::Result<u8> {
        let locale = Locale::of_system();
        let Some(actor) = account::authenticate(console, name, locale).await? else {
            return Ok(1);
        };
        let grantee = if self.role {
            choose_role(console, self.grantee.clone(), locale)
                .await?
                .map(Grantee::Role)
        } else {
            choose_account(console, self.grantee.clone(), locale)
                .await?
                .map(Grantee::User)
        };
        let Some(grantee) = grantee else {
            return Ok(1);
        };
        let Some((project, table)) = self.level(console, &actor, locale).await? else {
            return Ok(1);
        };
        let level = PrivilegeLevel::of(project.as_ref().map(|_| ""), table.as_deref());
        let Some(privileges) = self.privileges(console, level, locale).await? else {
            return Ok(1);
        };
        let answers = json!({
            "grantee_type": grantee.grantee_type().value(),
            "grantee_id": grantee.id(),
            "privileges": privileges.iter().map(|privilege| privilege.value()).collect::<Vec<_>>(),
            "project_id": project.as_ref().map(Project::key),
            "table": table,
            "grant_option": self.grant_option,
        });
        let Some(input) =
            form::validated::<GrantInput>(console, locale, GrantInput::declared_rules(), answers, ATTRIBUTES).await?
        else {
            return Ok(1);
        };

        if let Err(error) = grants::apply(&actor, &input, self.grants).await {
            form::report_refusal(console, locale, error, ATTRIBUTES)?;

            return Ok(1);
        }

        let message = if self.grants {
            "users.messages.granted"
        } else {
            "users.messages.revoked"
        };

        console.success(locale.message(message, &[]));
        show_grants(console, &grantee).await?;

        Ok(0)
    }

    /// The project and the table of the options, or else asked; None once the reason they cannot be used is reported.
    async fn level(
        &self,
        console: &mut Console,
        actor: &User,
        locale: Locale,
    ) -> laravel::Result<Option<(Option<Project>, Option<String>)>> {
        match (&self.project, &self.table) {
            (None, Some(_)) => {
                console.error(locale.message("privileges.errors.table_without_project", &[]));

                Ok(None)
            }
            (None, None) if !self.privileges.is_empty() => Ok(Some((None, None))),
            (None, None) => ask_level(console, actor, locale).await,
            (Some(given), table) => {
                let project = match given.parse::<Ulid>() {
                    Ok(id) => Project::find(id).await?,
                    Err(_) => None,
                };
                let project = match project {
                    Some(project) => Some(project),
                    None => {
                        Project::query()
                            .filter(Project::name.eq(given.as_str()))
                            .first()
                            .await?
                    }
                };

                match project {
                    Some(project) => Ok(Some((Some(project), table.clone()))),
                    None => {
                        console.error(locale.message("console.project_not_found", &[("project", given)]));

                        Ok(None)
                    }
                }
            }
        }
    }

    /// The privileges of the options, `all` standing for every privilege of the level, or else chosen among them; None
    /// once an unknown name is reported.
    async fn privileges(
        &self,
        console: &mut Console,
        level: PrivilegeLevel,
        locale: Locale,
    ) -> laravel::Result<Option<Vec<Privilege>>> {
        if self.privileges.is_empty() {
            let choices: Vec<Choice<String>> = Privilege::for_level(level)
                .map(|privilege| {
                    let label = locale.message(&format!("privileges.names.{}", privilege.value()), &[]);

                    Choice::new(
                        privilege.value().to_owned(),
                        format!("{} · {label}", privilege.keyword()),
                    )
                })
                .collect();
            let chosen = console
                .multiselect(locale.message("users.fields.privileges", &[]), choices)
                .required(true)
                .await?;

            return Ok(Some(
                chosen.iter().filter_map(|value| Privilege::named(value)).collect(),
            ));
        }

        let mut privileges = Vec::new();

        for name in self.privileges.iter().flat_map(|names| names.split(',')) {
            let name = name.trim();

            if ["all", "all privileges"].contains(&name.to_lowercase().as_str()) {
                privileges.extend(Privilege::for_level(level));

                continue;
            }

            match Privilege::from_keyword(name) {
                Some(privilege) => privileges.push(privilege),
                None => {
                    let known: Vec<&str> = Privilege::ALL.iter().map(|privilege| privilege.value()).collect();

                    console.error(locale.message(
                        "users.errors.unknown_privilege",
                        &[("name", name), ("privileges", &known.join(", "))],
                    ));

                    return Ok(None);
                }
            }
        }

        privileges.sort();
        privileges.dedup();

        Ok(Some(privileges))
    }
}

/// The level chosen, then the project among those the user may open, then the table among those of the project.
async fn ask_level(
    console: &mut Console,
    actor: &User,
    locale: Locale,
) -> laravel::Result<Option<(Option<Project>, Option<String>)>> {
    let level = console
        .choice(
            locale.message("users.fields.level", &[]),
            PrivilegeLevel::ALL.map(|level| Choice::new(level, locale.message(level.label_key(), &[]))),
        )
        .await?;

    if level == PrivilegeLevel::Global {
        return Ok(Some((None, None)));
    }

    let privileges = PrivilegeSet::of(actor).await?;
    let projects = Project::query()
        .filter(Project::is_not_draft())
        .scope(|query| Project::accessible_by(query, &privileges))
        .order_by(Project::name)
        .get()
        .await?;

    if projects.is_empty() {
        console.error(locale.message("console.no_project", &[]));

        return Ok(None);
    }

    let chosen = console
        .choice(
            locale.message("console.project", &[]),
            projects
                .iter()
                .map(|project| Choice::new(project.key(), project.name.clone()))
                .collect::<Vec<_>>(),
        )
        .searchable()
        .await?;
    let Some(project) = projects.into_iter().find(|project| project.key() == chosen) else {
        return Ok(None);
    };

    if level == PrivilegeLevel::Project {
        return Ok(Some((Some(project), None)));
    }

    let tables = tables_of(actor, &project).await?;
    let question = locale.message("users.fields.table", &[]);
    // Without its database, the table is typed, as the page lets it be.
    let table = if tables.is_empty() {
        console.ask(question).required(true).await?
    } else {
        console.choice(question, tables).searchable().await?
    };

    Ok(Some((Some(project), Some(table))))
}

/// The tables of the project the user may see, none when its database cannot be reached.
async fn tables_of(actor: &User, project: &Project) -> laravel::Result<Vec<String>> {
    let Some(config) = DriverConfig::query()
        .filter(DriverConfig::project_id.eq(project.id))
        .first()
        .await?
    else {
        return Ok(Vec::new());
    };
    let tunnels = laravel::resolve::<Tunnels>().await?;
    let schemas = laravel::resolve::<Schemas>().await?;
    let access = TableAccess::of(actor, &project.key()).await?;

    Ok(
        match Browser::open_as(&config, access, &tunnels, &schemas, false).await {
            Ok(browser) => {
                let tables = browser.visible_tables().map(|table| table.name.clone()).collect();

                browser.close().await;

                tables
            }
            Err(_) => Vec::new(),
        },
    )
}

/// The privileges of the grantee, each on its line, as SHOW GRANTS writes them.
async fn show_grants(console: &mut Console, grantee: &Grantee) -> laravel::Result<()> {
    for statement in privileges::show_grants(grantee, None).await? {
        console.line(statement);
    }

    Ok(())
}
