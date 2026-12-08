use laravel::db::AnyTransaction;

/// The addresses each user allows the agent to send a mail to, besides their own.
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("mail_recipients", |table| {
            table.id();
            table.foreign_id("user_id").constrained().cascade_on_delete();
            table.string("email");
            table.string("name").nullable();
            table.timestamps();
            table.unique(["user_id", "email"]);
        })
        .await
}
