use laravel::db::AnyTransaction;

/// What the agent remembers about each project between its conversations, one fact per entry, in the order written.
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("memory_entries", |table| {
            table.id();
            table.foreign_ulid("project_id").constrained().cascade_on_delete();
            table.text("note");
            table.string("written_on").length(10);
            table.timestamps();
        })
        .await
}
