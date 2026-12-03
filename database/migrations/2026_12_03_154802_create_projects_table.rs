use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("projects", |table| {
            table.ulid("id").primary();
            table.string("name").length(60).unique();
            table.string("description").length(255).nullable();
            table.string("path").length(255);
            table.string("status").length(25).default("draft");
            table.foreign_id("user_id").constrained().cascade_on_delete();
            table.timestamps();
        })
        .await
}
