use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("driver_configs", |table| {
            table.id();
            table.string("driver_id").length(25);
            table.foreign_ulid("project_id").constrained().cascade_on_delete();
            table.text("host").nullable();
            table.string("port").nullable();
            table.text("database").nullable();
            table.text("username").nullable();
            table.text("password").nullable();
            table.text("ssh").nullable();
            table.text("disabled_tables").nullable();
            table.boolean("read_only").default(false);
        })
        .await
}
