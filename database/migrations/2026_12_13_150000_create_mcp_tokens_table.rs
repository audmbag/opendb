use laravel::db::AnyTransaction;

/// The tokens external agents reach the database of a project with, through the MCP server: only their hash is kept.
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("mcp_tokens", |table| {
            table.string("id").length(40).primary();
            table.foreign_id("user_id").constrained().cascade_on_delete();
            table.foreign_ulid("project_id").constrained().cascade_on_delete();
            table.string("name").length(120);
            table.string("token_hash").length(64).unique();
            table.timestamp("last_used_at").nullable();
            table.timestamps();
        })
        .await
}
