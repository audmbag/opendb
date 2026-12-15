//! The global settings of the user in the console, a section for each page of the settings window: the answers are
//! checked by the input of the matching page.

use laravel::console::{Choice, Console, command};
use laravel::hash::{self, Password, PasswordHash};
use laravel::model::update;
use laravel::prelude::*;
use laravel::validation::{Field, Rule, RuleError, Validate, ValidationRule};
use serde_json::json;

use crate::ai::instructions::AccessMode;
use crate::ai::settings::{AgentSettings, ROWS, STEPS, SchemaApplyMode};
use crate::ai::target::Effort;
use crate::console::account;
use crate::console::form::{self, Attributes};
use crate::console::menu::{self, BACK};
use crate::exports::settings::ExportSettings;
use crate::exports::{Compression, ExportFormat};
use crate::http::handlers::mail_recipients::MailRecipientInput;
use crate::http::handlers::mail_settings::{self, MailSettingInput};
use crate::http::handlers::providers::{self, Connection};
use crate::http::handlers::settings::{self as settings_page, Account, AgentInput, ExportInput};
use crate::lang::Locale;
use crate::mail::{self, SmtpServer};
use crate::models::{
    Lab, MailEncryption, MailRecipient, MailSetting, Provider, ProviderPolicy, RecipientFailure, User,
};

/// The encryption of a server that has none, among the choices of the encryptions.
const NO_ENCRYPTION: &str = "none";

/// Change the global settings: agent, exports, account, AI providers and mail, and show the application.
#[command("settings")]
pub async fn settings(
    /// The username to log in with; the password is always asked.
    #[arg(long)]
    name: Option<String>,
    console: &mut Console,
) -> laravel::Result<u8> {
    let locale = Locale::of_system();
    let Some(mut user) = account::authenticate(console, name, locale).await? else {
        return Ok(1);
    };
    let manages_providers = user.can(ProviderPolicy::manage, ()).await?;
    let sections = [
        ("agent", "settings.nav.agent"),
        ("export", "settings.nav.exports"),
        ("account", "settings.nav.account"),
        ("providers", "settings.nav.models"),
        ("mail", "settings.nav.mail"),
        ("about", "settings.nav.about"),
    ];

    loop {
        let actions = sections
            .iter()
            .filter(|(section, _)| *section != "providers" || manages_providers)
            .map(|(section, label)| ((*section).to_owned(), locale.message(label, &[])))
            .collect();
        let chosen = menu::choose(
            console,
            locale,
            locale.message("settings.title", &[]),
            actions,
            "console.quit",
        )
        .await?;

        match chosen.as_str() {
            "agent" => agent(console, locale, &mut user).await?,
            "export" => export(console, locale, &mut user).await?,
            "account" => account_section(console, locale, &mut user).await?,
            "providers" => providers_section(console, locale).await?,
            "mail" => mail_section(console, locale, &user).await?,
            "about" => about(console, locale),
            _ => return Ok(0),
        }
    }
}

/// How the agent behaves by default in every new conversation.
async fn agent(console: &mut Console, locale: Locale, user: &mut User) -> laravel::Result<()> {
    let current = AgentSettings::of(user);

    menu::hint(console, &locale.message("settings.agent.access_mode_description", &[]));
    let access_mode = console
        .choice(
            locale.message("settings.agent.access_mode", &[]),
            menu::enum_choices(
                &[AccessMode::ReadOnly, AccessMode::ReadWrite],
                "ai.access_modes",
                locale,
            ),
        )
        .default(current.access_mode)
        .await?;
    menu::hint(console, &locale.message("settings.agent.effort_description", &[]));
    let effort = console
        .choice(
            locale.message("settings.agent.effort", &[]),
            menu::enum_choices(&[Effort::Default, Effort::High], "ai.efforts", locale),
        )
        .default(current.effort)
        .await?;
    menu::hint(
        console,
        &locale.message("settings.agent.schema_apply_mode_description", &[]),
    );
    let schema_apply_mode = console
        .choice(
            locale.message("settings.agent.schema_apply_mode", &[]),
            menu::enum_choices(
                &[
                    SchemaApplyMode::Draft,
                    SchemaApplyMode::Additions,
                    SchemaApplyMode::Auto,
                ],
                "erd.assistant.mode",
                locale,
            ),
        )
        .default(current.schema_apply_mode)
        .await?;
    let limits = |range: &std::ops::RangeInclusive<usize>| [range.start().to_string(), range.end().to_string()];
    let [min_steps, max_steps] = limits(&STEPS);
    let [min_rows, max_rows] = limits(&ROWS);

    menu::hint(
        console,
        &locale.message(
            "settings.agent.max_steps_description",
            &[("min", &min_steps), ("max", &max_steps)],
        ),
    );
    let steps = console
        .ask(locale.message("settings.agent.max_steps", &[]))
        .default(current.max_steps.to_string())
        .required(true)
        .await?;
    menu::hint(
        console,
        &locale.message(
            "settings.agent.max_rows_description",
            &[("min", &min_rows), ("max", &max_rows)],
        ),
    );
    let rows = console
        .ask(locale.message("settings.agent.max_rows", &[]))
        .default(current.max_rows.to_string())
        .required(true)
        .await?;
    let answers = json!({
        "accessMode": menu::value_of(&access_mode),
        "effort": menu::value_of(&effort),
        "schemaApplyMode": menu::value_of(&schema_apply_mode),
        "maxSteps": menu::number(&steps),
        "maxRows": menu::number(&rows),
    });
    let attributes: Attributes = &[("maxSteps", "attributes.max_steps"), ("maxRows", "attributes.max_rows")];

    if let Some(input) =
        form::validated::<AgentInput>(console, locale, AgentInput::declared_rules(), answers, attributes).await?
    {
        settings_page::save_agent(user, input).await?;
        console.success(locale.message("settings.messages.agent_saved", &[]));
    }

    Ok(())
}

/// The format and the compression offered by default for every export.
async fn export(console: &mut Console, locale: Locale, user: &mut User) -> laravel::Result<()> {
    let current = ExportSettings::of(user);

    menu::hint(console, &locale.message("settings.export.format_description", &[]));
    let format = console
        .choice(
            locale.message("settings.export.format", &[]),
            menu::enum_choices(&ExportFormat::ALL, "exports.formats", locale),
        )
        .default(current.format)
        .await?;
    menu::hint(console, &locale.message("settings.export.compression_description", &[]));
    let compression = console
        .choice(
            locale.message("settings.export.compression", &[]),
            menu::enum_choices(
                &[Compression::Zip, Compression::Tar, Compression::Gzip, Compression::None],
                "exports.compressions",
                locale,
            ),
        )
        .default(current.compression)
        .await?;
    let answers = json!({ "format": menu::value_of(&format), "compression": menu::value_of(&compression) });

    if let Some(input) =
        form::validated::<ExportInput>(console, locale, ExportInput::declared_rules(), answers, &[]).await?
    {
        settings_page::save_export(user, input).await?;
        console.success(locale.message("settings.messages.export_saved", &[]));
    }

    Ok(())
}

/// The name the user logs in with and their password, which only changes once the current one is confirmed.
async fn account_section(console: &mut Console, locale: Locale, user: &mut User) -> laravel::Result<()> {
    let name = console
        .ask(locale.message("settings.account.username", &[]))
        .default(user.name.clone())
        .required(true)
        .await?;
    let mut answers = json!({ "name": name });

    if console
        .confirm(locale.message("console.settings.account.change_password", &[]))
        .default(false)
        .await?
    {
        for (field, label) in [
            ("current_password", "settings.account.current_password"),
            ("password", "settings.account.new_password"),
            ("password_confirmation", "settings.account.password_confirmation"),
        ] {
            answers[field] = json!(console.password(locale.message(label, &[])).required(true).await?);
        }
    }

    let rules = Account::rules_for(user, Rule::custom(CurrentPassword(user.password.clone())));
    let attributes: Attributes = &[
        ("name", "attributes.username"),
        ("current_password", "attributes.current_password"),
        ("password", "attributes.new_password"),
    ];
    let Some(account) = form::validated::<Account>(console, locale, rules, answers, attributes).await? else {
        return Ok(());
    };

    if account.name != user.name {
        update!(user { name: account.name }).await?;
    }

    if let Some(password) = account.password {
        update!(user { password }).await?;
    }

    console.success(locale.message("settings.messages.account_saved", &[]));

    Ok(())
}

/// The current password of the account logged in to the console, which has no session for the rule of the page to
/// read.
struct CurrentPassword(PasswordHash);

impl ValidationRule for CurrentPassword {
    async fn validate(&self, field: &Field<'_>) -> Result<(), RuleError> {
        let typed = field.value.and_then(|value| value.as_str()).unwrap_or_default();

        if hash::check(&Password::from(typed), &self.0).await {
            Ok(())
        } else {
            Err(field.reject("validation.current_password"))
        }
    }
}

/// The AI providers the user connects with their key, and the models of each one offered in the chat.
async fn providers_section(console: &mut Console, locale: Locale) -> laravel::Result<()> {
    loop {
        let mut providers = Provider::query().get().await?;

        providers.sort_by_key(Provider::rank);

        let actions = providers
            .iter()
            .map(|provider| (provider.id.clone(), describe(provider, locale)))
            .collect();
        let chosen = menu::choose(
            console,
            locale,
            locale.message("settings.models.providers", &[]),
            actions,
            "console.back",
        )
        .await?;

        if chosen == BACK {
            return Ok(());
        }

        manage_provider(console, locale, &chosen).await?;
    }
}

/// The provider in the list: connected or not, and how many of its models are offered in the chat.
fn describe(provider: &Provider, locale: Locale) -> String {
    if !provider.is_connected() {
        return locale.message(
            "console.settings.providers.disconnected",
            &[("provider", &provider.label)],
        );
    }

    let active = provider.listed_models().iter().filter(|model| model.active).count() as u64;

    locale.choice(
        "console.settings.providers.connected",
        active,
        &[("provider", &provider.label)],
    )
}

/// The actions on a provider, until the user goes back or it is removed.
async fn manage_provider(console: &mut Console, locale: Locale, id: &str) -> laravel::Result<()> {
    loop {
        let Some(mut provider) = Provider::find(id.to_owned()).await? else {
            return Ok(());
        };
        let mut actions = Vec::new();

        if provider.is_connected() {
            actions.push(("models", "console.settings.providers.choose_models"));

            if provider.lab().is_some() {
                actions.push(("connect", "console.settings.providers.change_key"));
            }

            actions.push(("disconnect", "console.settings.providers.disconnect"));
        } else {
            actions.push(("connect", "console.settings.providers.connect"));
        }

        let actions = actions
            .into_iter()
            .map(|(action, label)| (action.to_owned(), locale.message(label, &[])))
            .collect();
        let chosen = menu::choose(console, locale, provider.label.clone(), actions, "console.back").await?;

        match chosen.as_str() {
            "models" => choose_models(console, locale, &mut provider).await?,
            "connect" => connect(console, locale, provider).await?,
            "disconnect" => disconnect(console, locale, provider).await?,
            _ => return Ok(()),
        }
    }
}

/// The key is checked by listing the models of the provider, which are saved with it.
async fn connect(console: &mut Console, locale: Locale, mut provider: Provider) -> laravel::Result<()> {
    let Some(lab) = provider.lab() else {
        return Ok(());
    };
    let label = provider.label.clone();
    let hint = if lab.requires_api_key() {
        "settings.providers.api_key_description"
    } else {
        "settings.providers.api_key_optional_description"
    };

    menu::hint(console, &locale.message(hint, &[("provider", &label)]));
    let api_key = console
        .password(locale.message("settings.providers.provider_api_key", &[("provider", &label)]))
        .required(lab.requires_api_key())
        .await?;
    menu::hint(console, &locale.message("console.settings.providers.api_url_hint", &[]));
    let api_url = console
        .ask(locale.message("settings.providers.api_url", &[]))
        .default(provider.api_url.clone().unwrap_or_default())
        .required(lab == Lab::Ollama)
        .await?;
    let attributes: Attributes = &[("api_key", "attributes.api_key"), ("api_url", "attributes.api_url")];
    let answers = json!({ "api_key": api_key, "api_url": api_url });
    let Some(input) =
        form::validated::<Connection>(console, locale, Connection::declared_rules(), answers, attributes).await?
    else {
        return Ok(());
    };
    let connected = console
        .spin(
            locale.message("console.settings.providers.connecting", &[]),
            async || Ok::<_, laravel::Error>(providers::connect_provider(&mut provider, input).await),
        )
        .await?;

    match connected {
        Ok(()) => console.success(locale.message("settings.providers.messages.connected", &[("provider", &label)])),
        Err(error) => form::report_refusal(console, locale, error, attributes)?,
    }

    Ok(())
}

async fn disconnect(console: &mut Console, locale: Locale, provider: Provider) -> laravel::Result<()> {
    let label = provider.label.clone();

    if !console
        .confirm(locale.message("settings.models.disconnect_provider", &[("provider", &label)]))
        .default(false)
        .await?
    {
        return Ok(());
    }

    providers::disconnect_provider(provider).await?;
    console.success(locale.message("settings.providers.messages.disconnected", &[("provider", &label)]));

    Ok(())
}

/// The models offered in the chat, checked among those the provider lists.
async fn choose_models(console: &mut Console, locale: Locale, provider: &mut Provider) -> laravel::Result<()> {
    let models = provider.listed_models().to_vec();
    let active: Vec<String> = models
        .iter()
        .filter(|model| model.active)
        .map(|model| model.id.clone())
        .collect();
    let chosen = console
        .multiselect(
            locale.message("settings.providers.models", &[]),
            models
                .iter()
                .map(|model| Choice::new(model.id.clone(), model.label.clone()))
                .collect::<Vec<_>>(),
        )
        .default(active)
        .searchable()
        .await?;

    providers::activate_models(provider, &chosen).await?;
    console.success(locale.choice("console.settings.providers.models_saved", chosen.len() as u64, &[]));

    Ok(())
}

/// The SMTP server the agent sends mails through, and the only addresses it may send them to.
async fn mail_section(console: &mut Console, locale: Locale, user: &User) -> laravel::Result<()> {
    loop {
        let saved = MailSetting::of(user.id).await?;

        show_server(console, locale, saved.as_ref());

        let mut actions = vec![("configure", "console.settings.mail.configure")];

        if saved.is_some() {
            actions.push(("test", "settings.mail.test_connection"));
        }

        actions.push(("recipients", "settings.mail.recipients"));

        let actions = actions
            .into_iter()
            .map(|(action, label)| (action.to_owned(), locale.message(label, &[])))
            .collect();
        let chosen = menu::choose(
            console,
            locale,
            locale.message("settings.nav.mail", &[]),
            actions,
            "console.back",
        )
        .await?;

        match (chosen.as_str(), &saved) {
            ("configure", _) => configure_mail(console, locale, user, saved.as_ref()).await?,
            ("test", Some(saved)) => test_mail(console, locale, saved).await?,
            ("recipients", _) => recipients(console, locale, user).await?,
            _ => return Ok(()),
        }
    }
}

fn show_server(console: &mut Console, locale: Locale, saved: Option<&MailSetting>) {
    let Some(setting) = saved else {
        console.warn(locale.message("console.settings.mail.not_configured", &[]));

        return;
    };
    let unset = || "—".to_owned();
    let encryption = setting.encryption.map_or_else(
        || locale.message("settings.mail.no_encryption", &[]),
        |encryption| menu::value_of(&encryption).to_uppercase(),
    );
    let has_password = setting.secret().is_some_and(|password| !password.is_empty());

    console.table(
        [locale.message("settings.mail.smtp_server", &[]), String::new()],
        [
            ("settings.mail.host", setting.host.as_str().to_owned()),
            ("settings.mail.port", setting.port.to_string()),
            ("settings.mail.encryption", encryption),
            (
                "settings.mail.username",
                setting
                    .username
                    .as_deref()
                    .map_or_else(unset, |username| username.to_string()),
            ),
            (
                "settings.mail.password",
                if has_password {
                    "••••••••".to_owned()
                } else {
                    unset()
                },
            ),
            ("settings.mail.from_address", setting.from_address.clone()),
            (
                "settings.mail.from_name",
                setting.from_name.clone().unwrap_or_else(unset),
            ),
        ]
        .map(|(label, value)| [locale.message(label, &[]), value]),
    );
}

/// An empty password keeps the one already saved.
async fn configure_mail(
    console: &mut Console,
    locale: Locale,
    user: &User,
    saved: Option<&MailSetting>,
) -> laravel::Result<()> {
    let encryptions = std::iter::once(Choice::new(
        NO_ENCRYPTION.to_owned(),
        locale.message("settings.mail.no_encryption", &[]),
    ))
    .chain([MailEncryption::Tls, MailEncryption::Ssl].map(|encryption| {
        let value = menu::value_of(&encryption);

        Choice::new(value.clone(), value.to_uppercase())
    }))
    .collect::<Vec<_>>();
    let encryption = console
        .choice(locale.message("settings.mail.encryption", &[]), encryptions)
        .default(
            saved
                .and_then(|setting| setting.encryption)
                .map_or_else(|| NO_ENCRYPTION.to_owned(), |encryption| menu::value_of(&encryption)),
        )
        .await?;
    let text = |value: Option<&str>| value.unwrap_or_default().to_owned();
    let host = console
        .ask(locale.message("settings.mail.host", &[]))
        .default(text(saved.map(|setting| setting.host.as_str())))
        .required(true)
        .await?;
    let port = console
        .ask(locale.message("settings.mail.port", &[]))
        .default(saved.map_or(587, |setting| setting.port).to_string())
        .required(true)
        .await?;
    let username = console
        .ask(locale.message("settings.mail.username", &[]))
        .default(text(
            saved.and_then(|setting| setting.username.as_deref().map(String::as_str)),
        ))
        .await?;

    if saved
        .and_then(MailSetting::secret)
        .is_some_and(|password| !password.is_empty())
    {
        menu::hint(console, &locale.message("console.settings.mail.keep_password", &[]));
    }

    let password = console
        .password(locale.message("settings.mail.password", &[]))
        .default("")
        .await?;
    let from_address = console
        .ask(locale.message("settings.mail.from_address", &[]))
        .placeholder(locale.message("settings.mail.from_address_placeholder", &[]))
        .default(text(saved.map(|setting| setting.from_address.as_str())))
        .required(true)
        .await?;
    let from_name = console
        .ask(locale.message("settings.mail.from_name", &[]))
        .default(text(saved.and_then(|setting| setting.from_name.as_deref())))
        .await?;
    let answers = json!({
        "host": host,
        "port": menu::number(&port),
        "encryption": (encryption != NO_ENCRYPTION).then_some(encryption),
        "username": username,
        "password": password,
        "from_address": from_address,
        "from_name": from_name,
    });
    let Some(input) =
        form::validated::<MailSettingInput>(console, locale, MailSettingInput::declared_rules(), answers, &[]).await?
    else {
        return Ok(());
    };

    mail_settings::save(user, &input).await?;
    console.success(locale.message("mail.messages.smtp_saved", &[]));

    Ok(())
}

async fn test_mail(console: &mut Console, locale: Locale, saved: &MailSetting) -> laravel::Result<()> {
    let server = SmtpServer::from(saved);
    let tested = console
        .spin(locale.message("console.settings.mail.testing", &[]), async || {
            Ok::<_, laravel::Error>(mail::test_connection(&server).await)
        })
        .await?;

    match tested {
        Ok(()) => console.success(locale.message("mail.messages.smtp_connected", &[])),
        Err(error) => console.error(locale.translate(&serde_json::Value::String(error))),
    }

    Ok(())
}

/// The only addresses the agent may send a mail to, listed before each choice.
async fn recipients(console: &mut Console, locale: Locale, user: &User) -> laravel::Result<()> {
    loop {
        let listed = MailRecipient::of_user(user.id).await?;

        if listed.is_empty() {
            console.warn(locale.message("settings.mail.no_recipients", &[]));
        } else {
            console.table(
                ["console.settings.mail.email", "console.settings.mail.name"].map(|label| locale.message(label, &[])),
                listed.iter().map(|recipient| {
                    [
                        recipient.email.clone(),
                        recipient.name.clone().unwrap_or_else(|| "—".to_owned()),
                    ]
                }),
            );
        }

        let mut actions = vec![(
            "add".to_owned(),
            locale.message("console.settings.mail.add_recipient", &[]),
        )];

        if !listed.is_empty() {
            actions.push((
                "remove".to_owned(),
                locale.message("console.settings.mail.remove_recipient", &[]),
            ));
        }

        let chosen = menu::choose(
            console,
            locale,
            locale.message("settings.mail.recipients", &[]),
            actions,
            "console.back",
        )
        .await?;

        match chosen.as_str() {
            "add" => add_recipient(console, locale, user).await?,
            "remove" => remove_recipient(console, locale, user, listed).await?,
            _ => return Ok(()),
        }
    }
}

async fn add_recipient(console: &mut Console, locale: Locale, user: &User) -> laravel::Result<()> {
    let email = console
        .ask(locale.message("console.settings.mail.email", &[]))
        .placeholder(locale.message("settings.mail.recipient_email_placeholder", &[]))
        .required(true)
        .await?;
    let name = console
        .ask(locale.message("console.settings.mail.name", &[]))
        .placeholder(locale.message("settings.mail.recipient_name_placeholder", &[]))
        .await?;
    let answers = json!({ "email": email, "name": name });
    let Some(input) =
        form::validated::<MailRecipientInput>(console, locale, MailRecipientInput::declared_rules(), answers, &[])
            .await?
    else {
        return Ok(());
    };

    match MailRecipient::add(user.id, &input.email, input.name.as_deref()).await {
        Ok(recipient) => {
            console.success(locale.message("console.settings.mail.recipient_added", &[("email", &recipient.email)]))
        }
        Err(RecipientFailure::Refused(error)) => {
            console.error(locale.message(error.key(), &[("email", error.email())]))
        }
        Err(RecipientFailure::Database(error)) => return Err(error),
    }

    Ok(())
}

async fn remove_recipient(
    console: &mut Console,
    locale: Locale,
    user: &User,
    listed: Vec<MailRecipient>,
) -> laravel::Result<()> {
    menu::hint(
        console,
        &locale.message("settings.mail.remove_recipient_description", &[]),
    );
    let email = console
        .choice(
            locale.message("console.settings.mail.remove_recipient", &[]),
            listed.into_iter().map(|recipient| recipient.email).collect::<Vec<_>>(),
        )
        .await?;

    match MailRecipient::remove(user.id, &email).await {
        Ok(()) => console.success(locale.message("console.settings.mail.recipient_removed", &[("email", &email)])),
        Err(RecipientFailure::Refused(error)) => {
            console.error(locale.message(error.key(), &[("email", error.email())]))
        }
        Err(RecipientFailure::Database(error)) => return Err(error),
    }

    Ok(())
}

/// The application and where it keeps its data.
fn about(console: &mut Console, locale: Locale) {
    let application = settings_page::application_info();

    console.table(
        [format!("{} {}", application.name, application.version), String::new()],
        [
            [
                locale.message("settings.about.environment", &[]),
                application.environment,
            ],
            ["Rust".to_owned(), application.rust_version.to_owned()],
            ["Laravel Rust".to_owned(), application.laravel_version.to_owned()],
            [
                locale.message("settings.about.system", &[]),
                application.operating_system,
            ],
            [
                locale.message("settings.about.data_directory", &[]),
                application.data_directory,
            ],
            [locale.message("settings.about.logs", &[]), application.log_directory],
        ],
    );
}
