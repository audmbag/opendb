use laravel::db::AnyTransaction;

/// The messages of the conversations, each one with its parts as the chat shows them, in the order they were written.
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("conversation_messages", |table| {
            table.id();
            table.foreign_uuid("conversation_id").constrained().cascade_on_delete();
            table.string("role").length(25);
            table.json("parts");
            table.string("status").length(25).default("completed");
            table.string("provider").nullable();
            table.string("model").nullable();
            table.json("usage").nullable();
            table.timestamps();
        })
        .await
}
