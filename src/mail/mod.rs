//! The mails the agent prepares and the user sends through their own SMTP server: only to the allowed recipients, with
//! only files of their exports folder attached.

pub mod attachments;

use std::path::PathBuf;
use std::time::Duration;

use laravel::str::Uuid;
use lettre::message::header::ContentType;
use lettre::message::{Attachment, Mailbox, MultiPart};
use lettre::transport::smtp::authentication::Credentials;
use lettre::transport::smtp::client::{Tls, TlsParameters};
use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::ai::tools::english::message;
use crate::exports::Destination;
use crate::models::{MailEncryption, MailRecipient, MailSetting, is_valid_address, normalized};

/// The most recipients a mail may have.
pub const MAX_RECIPIENTS: usize = 10;

/// How many hours the mail the user submitted waits for the call to be approved.
pub const SUBMISSION_HOURS: i64 = 1;

/// How long the SMTP server may take to answer.
const TIMEOUT: Duration = Duration::from_secs(10);

/// A mail written by the agent, or by the user in its form, before its recipients and its attachments are checked.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct OutgoingMail {
    pub to: Vec<String>,
    pub subject: String,
    pub body: String,
    /// The paths of the attachments, relative to the working folder of the project.
    #[serde(default)]
    pub attachments: Vec<String>,
}

impl OutgoingMail {
    /// The mail of these values, the recipients in lowercase and the line breaks real ones.
    pub fn from_value(values: &Value) -> Self {
        let list = |name: &str| -> Vec<String> {
            match &values[name] {
                Value::Array(items) => items
                    .iter()
                    .map(|item| item.as_str().map_or_else(|| item.to_string(), str::to_owned))
                    .collect(),
                Value::String(item) => vec![item.clone()],
                _ => Vec::new(),
            }
        };

        Self {
            to: list("to").iter().map(|email| normalized(email)).collect(),
            subject: values["subject"].as_str().unwrap_or_default().trim().to_owned(),
            body: with_real_line_breaks(values["body"].as_str().unwrap_or_default()),
            attachments: list("attachments"),
        }
    }
}

/// The key of the mail submitted for a call: the conversation names it too, since a provider may number its calls the
/// same way in every answer.
pub fn submission_key(conversation_id: Uuid, tool_call_id: &str) -> String {
    format!("mail-submission:{conversation_id}:{tool_call_id}")
}

/// What the user changed in the form, compared to the mail the agent proposed, told to the agent.
pub fn changes(proposal: &OutgoingMail, sent: &OutgoingMail) -> Vec<String> {
    let mut changes = Vec::new();
    let same_recipients = proposal.to.iter().all(|email| sent.to.contains(email))
        && sent.to.iter().all(|email| proposal.to.contains(email));

    if !same_recipients {
        let proposed = if proposal.to.is_empty() {
            "none".to_owned()
        } else {
            proposal.to.join(", ")
        };

        changes.push(format!(
            "- recipients: you had proposed {proposed}, the mail was sent to {}",
            sent.to.join(", ")
        ));
    }

    if proposal.subject != sent.subject {
        changes.push(format!(
            "- subject: you had proposed \"{}\", the sent subject is \"{}\"",
            proposal.subject, sent.subject
        ));
    }

    if proposal.body.trim() != sent.body.trim() {
        changes.push("- message: the user rewrote the body of the mail".to_owned());
    }

    let removed: Vec<&str> = proposal
        .attachments
        .iter()
        .filter(|path| !sent.attachments.contains(path))
        .map(String::as_str)
        .collect();

    if !removed.is_empty() {
        changes.push(format!("- attachments not sent: {}", removed.join(", ")));
    }

    changes
}

/// The text with real line breaks in place of the literal `\n` (and `\r\n`) a model sometimes writes.
pub fn with_real_line_breaks(text: &str) -> String {
    text.replace("\\r\\n", "\n").replace("\\n", "\n")
}

/// Why a mail is refused or not sent, with the field of its form at fault: a key of lang/ and its parameters, read by
/// the model in English and by the page in the language of the user.
#[derive(Debug, PartialEq)]
pub struct MailError {
    pub field: &'static str,
    key: &'static str,
    params: Vec<(&'static str, String)>,
}

impl MailError {
    pub(crate) fn new(field: &'static str, key: &'static str, params: &[(&'static str, String)]) -> Self {
        Self {
            field,
            key,
            params: params.to_vec(),
        }
    }

    fn missing_settings() -> Self {
        Self::new("settings", "mail.errors.missing_settings", &[])
    }

    fn recipients(key: &'static str, params: &[(&'static str, String)]) -> Self {
        Self::new("to", key, params)
    }

    pub fn english(&self) -> String {
        let params: Vec<(&str, &str)> = self
            .params
            .iter()
            .map(|(name, value)| (*name, value.as_str()))
            .collect();

        message(self.key, &params)
    }

    /// The `{key, params}` the page translates.
    pub fn translatable(&self) -> String {
        let params: Map<String, Value> = self
            .params
            .iter()
            .map(|(name, value)| ((*name).to_owned(), Value::String(value.clone())))
            .collect();

        json!({ "key": self.key, "params": params }).to_string()
    }
}

impl From<laravel::Error> for MailError {
    fn from(error: laravel::Error) -> Self {
        Self::new("settings", "mail.errors.send_failed", &[("error", error.to_string())])
    }
}

/// An SMTP server, and the credentials signing in to it.
#[derive(Clone, Debug, Default)]
pub struct SmtpServer {
    pub host: String,
    pub port: u16,
    pub encryption: Option<MailEncryption>,
    pub username: Option<String>,
    pub password: Option<String>,
}

impl From<&MailSetting> for SmtpServer {
    fn from(settings: &MailSetting) -> Self {
        Self {
            host: settings.host.to_string(),
            port: u16::try_from(settings.port).unwrap_or_default(),
            encryption: settings.encryption,
            username: settings.username.as_deref().cloned(),
            password: settings.secret().map(str::to_owned),
        }
    }
}

/// A mail as it was sent: its recipients, and the names of its attachments.
#[derive(Debug, PartialEq)]
pub struct Sent {
    pub to: Vec<String>,
    pub attachments: Vec<String>,
}

/// The mail checked, as it would be sent: its recipients normalized, each attachment once.
pub async fn validate(user_id: u64, mail: OutgoingMail, exports: &Destination) -> Result<OutgoingMail, MailError> {
    let (_, to, _) = checked(user_id, &mail, exports).await?;
    let mut attachments: Vec<String> = Vec::new();

    for path in mail.attachments {
        if !attachments.contains(&path) {
            attachments.push(path);
        }
    }

    Ok(OutgoingMail {
        to,
        attachments,
        ..mail
    })
}

/// Send the mail through the SMTP server of the user, once it is checked again.
pub async fn send(user_id: u64, mail: &OutgoingMail, exports: &Destination) -> Result<Sent, MailError> {
    let (settings, to, files) = checked(user_id, mail, exports).await?;
    let failed = |error: String| MailError::new("send", "mail.errors.send_failed", &[("error", error)]);
    let message = compose(&settings, &to, mail, &files).await.map_err(failed)?;

    transport(&SmtpServer::from(&settings))
        .map_err(|error| failed(error.to_string()))?
        .send(message)
        .await
        .map_err(|error| failed(error.to_string()))?;

    Ok(Sent {
        to,
        attachments: files
            .iter()
            .filter_map(|file| Some(file.file_name()?.to_string_lossy().into_owned()))
            .collect(),
    })
}

/// Connect to the SMTP server, signing in, then leave without sending anything.
pub async fn test_connection(server: &SmtpServer) -> Result<(), String> {
    let connected = transport(server)
        .map_err(|error| error.to_string())?
        .test_connection()
        .await
        .map_err(|error| error.to_string())?;

    if connected {
        Ok(())
    } else {
        Err("The SMTP server closed the connection.".to_owned())
    }
}

/// The settings of the user, the recipients of the mail and the files of its attachments, once each is allowed.
async fn checked(
    user_id: u64,
    mail: &OutgoingMail,
    exports: &Destination,
) -> Result<(MailSetting, Vec<String>, Vec<PathBuf>), MailError> {
    let settings = MailSetting::of(user_id)
        .await?
        .ok_or_else(MailError::missing_settings)?;
    let to = allowed_recipients(user_id, &settings, &mail.to).await?;
    let files = attachments::resolve(exports, &mail.attachments).await?;

    Ok((settings, to, files))
}

/// The recipients, in lowercase and each once, if all of them are allowed.
async fn allowed_recipients(user_id: u64, settings: &MailSetting, to: &[String]) -> Result<Vec<String>, MailError> {
    let mut recipients: Vec<String> = Vec::new();

    for email in to
        .iter()
        .map(|email| normalized(email))
        .filter(|email| !email.is_empty())
    {
        if !recipients.contains(&email) {
            recipients.push(email);
        }
    }

    if recipients.is_empty() {
        return Err(MailError::recipients("mail.errors.no_recipient", &[]));
    }

    if recipients.len() > MAX_RECIPIENTS {
        return Err(MailError::recipients(
            "mail.errors.too_many_recipients",
            &[("max", MAX_RECIPIENTS.to_string())],
        ));
    }

    let invalid: Vec<&str> = recipients
        .iter()
        .filter(|email| !is_valid_address(email))
        .map(String::as_str)
        .collect();

    if !invalid.is_empty() {
        return Err(MailError::recipients(
            "mail.errors.invalid_addresses",
            &[("addresses", invalid.join(", "))],
        ));
    }

    let mut allowed: Vec<String> = MailRecipient::of_user(user_id)
        .await?
        .into_iter()
        .map(|recipient| normalized(&recipient.email))
        .collect();
    allowed.push(normalized(&settings.from_address));

    let refused: Vec<&str> = recipients
        .iter()
        .filter(|email| !allowed.contains(email))
        .map(String::as_str)
        .collect();

    if !refused.is_empty() {
        return Err(MailError::recipients(
            "mail.errors.recipients_refused",
            &[("recipients", refused.join(", "))],
        ));
    }

    Ok(recipients)
}

/// The mail as the SMTP server receives it: its body in plain text, and each file attached.
async fn compose(
    settings: &MailSetting,
    to: &[String],
    mail: &OutgoingMail,
    files: &[PathBuf],
) -> Result<Message, String> {
    let sender = Mailbox::new(
        settings.from_name.clone().filter(|name| !name.trim().is_empty()),
        settings
            .from_address
            .parse()
            .map_err(|error: lettre::address::AddressError| error.to_string())?,
    );
    let mut builder = Message::builder().from(sender).subject(&mail.subject);

    for email in to {
        builder = builder.to(Mailbox::new(
            None,
            email
                .parse()
                .map_err(|error: lettre::address::AddressError| error.to_string())?,
        ));
    }

    let body = MultiPart::alternative_plain_html(mail.body.clone(), html(&mail.body));

    if files.is_empty() {
        return builder.multipart(body).map_err(|error| error.to_string());
    }

    let mut parts = MultiPart::mixed().multipart(body);

    for file in files {
        let contents = tokio::fs::read(file).await.map_err(|error| error.to_string())?;
        let name = file
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let content_type = ContentType::parse(attachments::content_type(&name)).unwrap_or(ContentType::TEXT_PLAIN);

        parts = parts.singlepart(Attachment::new(name).body(contents, content_type));
    }

    builder.multipart(parts).map_err(|error| error.to_string())
}

/// The body as HTML, for the clients that show it: its text escaped, each line break kept.
fn html(body: &str) -> String {
    let mut escaped = String::with_capacity(body.len() + 128);

    for character in body.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#039;"),
            '\n' => escaped.push_str("<br />\n"),
            '\r' => {}
            other => escaped.push(other),
        }
    }

    format!("<div style=\"font-family: sans-serif; font-size: 14px; line-height: 1.5;\">\n{escaped}\n</div>\n")
}

/// The SMTP client of the server. STARTTLS is required when chosen, so that the password never goes in clear.
fn transport(server: &SmtpServer) -> Result<AsyncSmtpTransport<Tokio1Executor>, lettre::transport::smtp::Error> {
    let host = server.host.as_str();
    let tls = match server.encryption {
        Some(MailEncryption::Ssl) => Tls::Wrapper(TlsParameters::new(host.to_owned())?),
        Some(MailEncryption::Tls) => Tls::Required(TlsParameters::new(host.to_owned())?),
        None => Tls::None,
    };
    let mut builder = AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(host)
        .port(server.port)
        .tls(tls)
        .timeout(Some(TIMEOUT));

    if let Some(username) = server.username.as_deref().filter(|username| !username.is_empty()) {
        builder = builder.credentials(Credentials::new(
            username.to_owned(),
            server.password.clone().unwrap_or_default(),
        ));
    }

    Ok(builder.build())
}
