use laravel::db::AnyTransaction;

/// What the provider returned with each step of an answer waiting for the approval of the user, such as the thought
/// signatures of Gemini or the signed reasoning of Anthropic: the answer goes on with it once the user decides.
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .alter("conversation_messages", |table| {
            table.json("replay").nullable();
        })
        .await
}
