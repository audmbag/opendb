use laravel::auth::{Authenticatable, RememberToken};
use laravel::hash::{self, PasswordHash};
use laravel::model::{Faker, IntoCreate, create, factory, model};
use laravel::prelude::Session;
use laravel::time::Timestamp;

#[model]
#[derive(Authenticatable)]
pub struct User {
    pub id: u64,
    #[auth(username)]
    pub name: String,
    #[serde(skip)]
    pub password: PasswordHash,
    pub is_root: bool,
    pub settings: Option<serde_json::Value>,
    #[serde(skip)]
    pub remember_token: Option<RememberToken>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl User {
    /// The account every installation starts with, invited to change its password after signing in.
    pub const DEFAULT_NAME: &str = "opendb";
    pub const DEFAULT_PASSWORD: &str = "opendb";

    /// Where the session keeps whether the account still has the default password.
    const DEFAULT_PASSWORD_KEY: &str = "account.default_password";

    pub async fn has_default_password(&self) -> bool {
        hash::check(Self::DEFAULT_PASSWORD, &self.password).await
    }

    /// Whether the account still has the default password. Checking a password costs a hash: it is done once per
    /// session, and again once the password changes.
    pub async fn uses_default_password(&self, session: &Session) -> bool {
        if let Some(used) = session.get::<bool>(Self::DEFAULT_PASSWORD_KEY) {
            return used;
        }

        let used = self.has_default_password().await;
        session.put(Self::DEFAULT_PASSWORD_KEY, used);

        used
    }

    /// The password changed: whether it is still the default one is checked again.
    pub fn forget_default_password(session: &Session) {
        session.forget(Self::DEFAULT_PASSWORD_KEY);
    }
}

#[factory(User)]
pub struct UserFactory;

impl UserFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<User> {
        create!(User {
            name: fake.unique().user_name(),
            password: "password",
            is_root: false,
        })
    }

    pub fn root(self) -> Self {
        self.state(|user, _| user.is_root(true))
    }
}
