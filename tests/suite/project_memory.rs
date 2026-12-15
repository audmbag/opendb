use app::ai::instructions::{self, AccessMode};
use app::ai::tools::Toolbox;
use app::models::{MemoryEntry, Project, User};
use app::ssh::Tunnels;
use app::tables::Schemas;
use laravel::testing::prelude::*;
use serde_json::Value;

async fn toolbox(project: &Project, mode: AccessMode) -> laravel::Result<Toolbox> {
    Ok(Toolbox::new(
        mode,
        None,
        laravel::resolve::<Tunnels>().await?.into(),
        laravel::resolve::<Schemas>().await?.into(),
    )
    .in_project(project.id))
}

async fn notes(project: &Project) -> laravel::Result<Vec<String>> {
    Ok(MemoryEntry::notes(project.id)
        .await?
        .into_iter()
        .map(|entry| entry.note)
        .collect())
}

#[laravel::test]
async fn the_agent_adds_replaces_and_removes_the_entries_of_the_memory(_app: Application) -> laravel::Result<()> {
    let project = Project::factory().create().await?;
    let mut tools = toolbox(&project, AccessMode::ReadOnly).await?;

    let added = tools
        .call(
            "UpdateProjectMemory",
            &json!({ "action": "add", "note": "Les montants de  orders sont en centimes." }),
        )
        .await;
    assert_eq!(added, "Project memory updated (`add`).");
    tools
        .call(
            "UpdateProjectMemory",
            &json!({ "action": "add", "note": "Toujours exporter en CSV." }),
        )
        .await;
    assert_eq!(
        notes(&project).await?,
        ["Les montants de orders sont en centimes.", "Toujours exporter en CSV."]
    );

    tools
        .call(
            "UpdateProjectMemory",
            &json!({ "action": "replace", "match": "csv", "note": "Toujours exporter en SQL." }),
        )
        .await;
    let several = tools
        .call("UpdateProjectMemory", &json!({ "action": "remove", "match": "o" }))
        .await;
    assert!(several.starts_with("Several memory entries contain \"o\""), "{several}");
    let none = tools
        .call(
            "UpdateProjectMemory",
            &json!({ "action": "remove", "match": "factures" }),
        )
        .await;
    assert_eq!(none, "No memory entry contains \"factures\".");
    let missing = tools
        .call("UpdateProjectMemory", &json!({ "action": "replace", "note": "x" }))
        .await;
    assert_eq!(missing, "The `match` parameter is required for the `replace` action.");
    tools
        .call(
            "UpdateProjectMemory",
            &json!({ "action": "remove", "match": "centimes" }),
        )
        .await;

    assert_eq!(notes(&project).await?, ["Toujours exporter en SQL."]);

    let content = MemoryEntry::content(project.id).await?;
    let user = User::factory().root().create().await?;
    let told = instructions::for_project(&project, None, &user, AccessMode::ReadOnly, None, &content);
    assert!(
        told.ends_with(&format!("#### Current content of the memory\n\n{content}\n")),
        "{told}"
    );
    assert!(content.ends_with("] Toujours exporter en SQL."));

    Ok(())
}

#[laravel::test]
async fn a_full_memory_refuses_a_new_entry(_app: Application) -> laravel::Result<()> {
    let project = Project::factory().create().await?;
    let notes: Vec<(Option<String>, String)> = (0..MemoryEntry::MAX_ENTRIES)
        .map(|index| (None, format!("Fait {index}")))
        .collect();
    MemoryEntry::sync(project.id, &notes).await.ok();
    let mut tools = toolbox(&project, AccessMode::ReadWrite).await?;

    let refused = tools
        .call("UpdateProjectMemory", &json!({ "action": "add", "note": "Un de trop" }))
        .await;

    assert!(refused.starts_with("The memory is full (100 entries)"), "{refused}");
    assert_eq!(
        MemoryEntry::of_project(project.id).await?.len(),
        MemoryEntry::MAX_ENTRIES
    );

    Ok(())
}

#[laravel::test]
async fn the_user_edits_the_memory_in_the_settings(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let project = Project::factory().create().await?;
    MemoryEntry::sync(project.id, &[(None, "Ancienne note".to_owned())])
        .await
        .ok();
    let url = format!("/projects/{}/settings/memory", project.id);

    app.get(&url)
        .acting_as(&user)
        .await
        .assert_ok()
        .assert_json_path("max", 100)
        .assert_json_path("data.0.note", "Ancienne note");

    app.put(&url)
        .acting_as(&user)
        .json(json!({ "entries": [
            { "date": "2026-01-15", "note": "Les montants sont en centimes." },
            { "date": null, "note": "  Répondre   en français. " },
        ] }))
        .await
        .assert_ok()
        .assert_json_path("message", "projects.messages.memory_saved")
        .assert_json_path("data.0.date", "2026-01-15")
        .assert_json_path("data.1.note", "Répondre en français.")
        .assert_json_path("data.1.date", laravel::now().format("%Y-%m-%d").to_string());

    app.put(&url)
        .acting_as(&user)
        .json(json!({ "entries": [{ "date": "15/01/2026", "note": "" }] }))
        .await
        .assert_invalid(&["entries.0.note", "entries.0.date"]);
    let too_many: Vec<Value> = (0..101)
        .map(|index| json!({ "note": format!("Fait {index}") }))
        .collect();
    app.put(&url)
        .acting_as(&user)
        .json(json!({ "entries": too_many }))
        .await
        .assert_invalid(&["entries"]);

    assert_eq!(
        notes(&project).await?,
        ["Les montants sont en centimes.", "Répondre en français."]
    );

    app.put(&url)
        .acting_as(&user)
        .json(json!({ "entries": [] }))
        .await
        .assert_ok()
        .assert_json_count_at("data", 0);

    Ok(())
}
