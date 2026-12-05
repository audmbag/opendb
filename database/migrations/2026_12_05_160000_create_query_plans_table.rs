use laravel::db::AnyTransaction;

/// The execution plans the agent asked for, frozen as they were then, so that the page never computes them again and
/// the next plan of the same query in the conversation is compared to them.
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("query_plans", |table| {
            table.ulid("id").primary();
            table.foreign_uuid("conversation_id").nullable().constrained().cascade_on_delete();
            table.foreign_ulid("project_id").constrained().cascade_on_delete();
            table.string("fingerprint").length(64);
            table.json("payload");
            table.timestamps();
            table.index(["conversation_id", "fingerprint", "created_at"]);
        })
        .await
}
