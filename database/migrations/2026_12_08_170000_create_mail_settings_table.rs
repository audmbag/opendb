use laravel::db::AnyTransaction;

/// The SMTP server each user sends the mails of the agent through, its address and its credentials encrypted.
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("mail_settings", |table| {
            table.id();
            table.foreign_id("user_id").unique().constrained().cascade_on_delete();
            table.text("host");
            table.integer("port");
            table.string("encryption").length(10).nullable();
            table.text("username").nullable();
            table.text("password").nullable();
            table.string("from_address");
            table.string("from_name").nullable();
            table.timestamps();
        })
        .await
}
