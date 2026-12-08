use laravel::model::{create, model};
use laravel::time::Timestamp;

use crate::models::MailSetting;

/// An address a user allows the agent to send a mail to. Their own sender address is always allowed besides.
#[model]
pub struct MailRecipient {
    pub id: u64,
    #[serde(skip)]
    pub user_id: u64,
    pub email: String,
    pub name: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Why the list of the recipients refuses a change, as a key of lang/ with the address.
#[derive(Debug, PartialEq)]
pub enum RecipientError {
    Invalid(String),
    AlreadyAllowed(String),
    NotAllowed(String),
}

impl RecipientError {
    pub fn key(&self) -> &'static str {
        match self {
            Self::Invalid(_) => "mail.errors.invalid_address",
            Self::AlreadyAllowed(_) => "mail.errors.already_allowed",
            Self::NotAllowed(_) => "mail.errors.not_allowed",
        }
    }

    pub fn email(&self) -> &str {
        match self {
            Self::Invalid(email) | Self::AlreadyAllowed(email) | Self::NotAllowed(email) => email,
        }
    }
}

/// A change of the list that failed: refused, or not saved.
#[derive(Debug)]
pub enum RecipientFailure {
    Refused(RecipientError),
    Database(laravel::Error),
}

impl From<laravel::Error> for RecipientFailure {
    fn from(error: laravel::Error) -> Self {
        Self::Database(error)
    }
}

impl From<RecipientError> for RecipientFailure {
    fn from(error: RecipientError) -> Self {
        Self::Refused(error)
    }
}

/// Whether the address can receive a mail: a single address, without a display name.
pub fn is_valid_address(email: &str) -> bool {
    email.parse::<lettre::Address>().is_ok()
}

/// An address as the list keeps it: trimmed and in lowercase.
pub fn normalized(email: &str) -> String {
    email.trim().to_lowercase()
}

impl MailRecipient {
    pub async fn of_user(user_id: u64) -> laravel::Result<Vec<Self>> {
        Self::query()
            .filter(Self::user_id.eq(user_id))
            .order_by(Self::email)
            .get()
            .await
    }

    /// Whether the agent may already send a mail to the address: one of the list, or the sender address of the user.
    pub async fn is_allowed(user_id: u64, email: &str) -> laravel::Result<bool> {
        let email = normalized(email);
        let sender = MailSetting::of(user_id)
            .await?
            .map(|settings| normalized(&settings.from_address));

        Ok(sender.as_deref() == Some(email.as_str()) || Self::is_listed(user_id, &email).await?)
    }

    pub async fn is_listed(user_id: u64, email: &str) -> laravel::Result<bool> {
        Ok(Self::query()
            .filter(Self::user_id.eq(user_id))
            .filter(Self::email.eq(normalized(email)))
            .count()
            .await?
            > 0)
    }

    pub async fn add(user_id: u64, email: &str, name: Option<&str>) -> Result<Self, RecipientFailure> {
        let email = normalized(email);

        if !is_valid_address(&email) {
            return Err(RecipientError::Invalid(email).into());
        }

        if Self::is_allowed(user_id, &email).await? {
            return Err(RecipientError::AlreadyAllowed(email).into());
        }

        let name = name.map(str::trim).filter(|name| !name.is_empty()).map(str::to_owned);

        Ok(create!(MailRecipient { user_id, email, name }).await?)
    }

    pub async fn remove(user_id: u64, email: &str) -> Result<(), RecipientFailure> {
        let email = normalized(email);
        let removed = Self::query()
            .filter(Self::user_id.eq(user_id))
            .filter(Self::email.eq(email.as_str()))
            .delete()
            .await?;

        if removed == 0 {
            return Err(RecipientError::NotAllowed(email).into());
        }

        Ok(())
    }
}
