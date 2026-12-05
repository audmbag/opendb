use laravel::db::AnyTransaction;
use laravel::model::create;

use crate::models::{Lab, Provider};

/// The AI providers opendb knows, each one waiting for its key. A provider the user adds speaks the OpenAI API.
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("providers", |table| {
            table.string("id").length(25).primary();
            table.string("label").length(25).unique();
            table.text("api_key").nullable();
            table.string("api_url").nullable();
            table.json("models").nullable();
            table.boolean("custom_openai_compatible").default(false);
            table.timestamps();
        })
        .await?;

    for lab in Lab::ALL {
        create!(Provider {
            id: lab.id(),
            label: lab.label(),
            api_url: lab.local_url(),
        })
        .await?;
    }

    Ok(())
}
