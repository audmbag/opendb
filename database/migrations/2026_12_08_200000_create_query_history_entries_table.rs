use laravel::db::AnyTransaction;

/// The scripts each user ran in the SQL editor of a project: what ran, from which file, and how it ended.
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("query_history_entries", |table| {
            table.ulid("id").primary();
            table.foreign_ulid("project_id").constrained().cascade_on_delete();
            table.foreign_id("user_id").constrained().cascade_on_delete();
            table.string("file").length(1024).nullable();
            table.text("sql");
            table.boolean("succeeded");
            table.integer("statements");
            table.big_integer("rows").nullable();
            table.big_integer("duration");
            table.text("error").nullable();
            table.timestamps();
            table.index(["project_id", "user_id", "id"]);
        })
        .await
}
