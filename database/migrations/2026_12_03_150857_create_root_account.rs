use laravel::db::AnyTransaction;
use laravel::model::create;

use crate::models::User;

pub async fn migrate(_tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    create!(User {
        name: User::DEFAULT_NAME,
        password: User::DEFAULT_PASSWORD,
        is_root: true,
    })
    .await?;

    Ok(())
}
