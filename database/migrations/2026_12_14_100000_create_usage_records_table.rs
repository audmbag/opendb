use laravel::db::AnyTransaction;

/// Every call made to a model, by any agent of opendb: who answered, for which feature, the tokens it used and how long
/// it took, summed in the usage settings.
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("usage_records", |table| {
            table.id();
            table.string("provider").length(64);
            table.string("model");
            table.string("feature").length(32);
            table.string("invocation_id").length(36).nullable();
            table.big_integer("input_tokens").unsigned().default(0);
            table.big_integer("output_tokens").unsigned().default(0);
            table.big_integer("cache_read_input_tokens").unsigned().default(0);
            table.big_integer("cache_write_input_tokens").unsigned().default(0);
            table.big_integer("reasoning_tokens").unsigned().default(0);
            table.integer("duration").unsigned().nullable();
            table.boolean("failed").default(false);
            table.timestamp("created_at").index();

            table.index(["provider", "model"]);
        })
        .await
}
