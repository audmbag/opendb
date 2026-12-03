use laravel::auth::{Authenticatable, RememberToken};
use laravel::hash::{self, PasswordHash};
use laravel::model::{Faker, IntoCreate, create, factory, model};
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

    pub async fn has_default_password(&self) -> bool {
        hash::check(Self::DEFAULT_PASSWORD, &self.password).await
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
