use laravel::crypt::Encrypted;
use laravel::model::model;
use laravel::prelude::*;
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// How the connection to the SMTP server is encrypted: STARTTLS once connected, or TLS from the start.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "lowercase")]
pub enum MailEncryption {
    Tls,
    Ssl,
}

/// The SMTP server a user sends the mails of the agent through. The host and the credentials are encrypted and never
/// given to the page or the model.
#[model]
pub struct MailSetting {
    pub id: u64,
    #[serde(skip)]
    pub user_id: u64,
    #[serde(skip)]
    pub host: Encrypted<String>,
    pub port: i32,
    pub encryption: Option<MailEncryption>,
    #[serde(skip)]
    pub username: Option<Encrypted<String>>,
    #[serde(skip)]
    pub password: Option<Encrypted<String>>,
    pub from_address: String,
    pub from_name: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl MailSetting {
    pub async fn of(user_id: u64) -> laravel::Result<Option<Self>> {
        Self::query().filter(Self::user_id.eq(user_id)).first().await
    }

    /// The password of the SMTP server, decrypted.
    pub fn secret(&self) -> Option<&str> {
        self.password.as_deref().map(String::as_str)
    }

    /// The settings as the page shows them: the password only says whether there is one.
    pub fn data(&self) -> Value {
        json!({
            "id": self.id,
            "host": self.host.as_str(),
            "port": self.port,
            "encryption": self.encryption,
            "username": self.username.as_deref(),
            "has_password": self.secret().is_some_and(|password| !password.is_empty()),
            "from_address": self.from_address,
            "from_name": self.from_name,
        })
    }
}
