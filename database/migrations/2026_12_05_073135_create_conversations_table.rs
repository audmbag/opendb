use laravel::db::AnyTransaction;

/// The conversations of each user with the agent of a project. A conversation has no title until the model writes one.
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("conversations", |table| {
            table.uuid("id").primary();
            table.foreign_id("user_id").constrained().cascade_on_delete();
            table.foreign_ulid("project_id").constrained().cascade_on_delete();
            table.string("title").nullable();
            table.boolean("is_archived").default(false);
            table.timestamps();
            table.index(["user_id", "project_id", "created_at"]);
        })
        .await
}
