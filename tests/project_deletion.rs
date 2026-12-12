use app::models::{DriverConfig, Project, User};
use laravel::testing::prelude::*;

#[laravel::test]
async fn a_project_is_deleted_with_its_connection_once_its_name_is_typed(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let config = DriverConfig::factory().create().await?;
    let project = Project::query().find_or_fail(config.project_id).await?;

    app.delete(format!("/projects/{}", project.id))
        .acting_as(&user)
        .from("/")
        .json(json!({ "name": project.name }))
        .await
        .assert_redirect_to("/");

    assert!(Project::query().find(project.id).await?.is_none());
    assert_eq!(
        DriverConfig::query()
            .filter(DriverConfig::project_id.eq(project.id))
            .count()
            .await?,
        0
    );

    Ok(())
}

#[laravel::test]
async fn a_project_stays_until_its_name_is_typed_exactly(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;
    let project = Project::factory().create().await?;

    for name in [String::new(), project.name.to_uppercase() + "x"] {
        app.delete(format!("/projects/{}", project.id))
            .acting_as(&user)
            .from("/")
            .form([("name", name.as_str())])
            .await
            .assert_redirect_back_with_errors(&["name"]);
    }

    assert!(Project::query().find(project.id).await?.is_some());

    Ok(())
}

#[laravel::test]
async fn every_user_may_delete_a_recent_project_until_the_privileges_arrive(app: Application) -> laravel::Result<()> {
    let user = User::factory().root().create().await?;

    Project::factory().create().await?;

    app.get("/")
        .acting_as(&user)
        .await
        .assert_inertia()
        .load_deferred_props()
        .await
        .first("recentProjects", |project| project.equals("can_manage", true).etc());

    Ok(())
}
