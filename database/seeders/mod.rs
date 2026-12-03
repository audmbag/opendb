use laravel::db::seeder;

use crate::models::User;

#[seeder(default, without_events)]
pub async fn database() -> laravel::Result<()> {
    User::factory().count(10).create().await?;

    Ok(())
}
