use laravel::db::{self, AnyTransaction, col, values};

use crate::privileges::{DefaultRoles, GranteeType, Privilege, PrivilegeLevel};

/// The roles, the roles of each user and the privileges of the users and the roles, after those of MySQL. The roles
/// opendb is installed with are created, and the projects made before keep every right for their owner, as the new
/// ones get it, unless the owner is the root, who holds them all anyway.
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("roles", |table| {
            table.id();
            table.string("name").length(60).unique();
            table.string("description").length(255).nullable();
            table.timestamps();
        })
        .await?;

    tx.schema()
        .create("role_user", |table| {
            table.foreign_id("role_id").constrained().cascade_on_delete();
            table.foreign_id("user_id").constrained().cascade_on_delete();
            table.unique(["role_id", "user_id"]);
        })
        .await?;

    // A grantee is a user or a role, told apart by its type: its id has no foreign key, and its privileges are deleted
    // with it.
    tx.schema()
        .create("grants", |table| {
            table.id();
            table.string("grantee_type").length(10);
            table.big_integer("grantee_id");
            table.string("privilege").length(30);
            table.foreign_ulid("project_id").nullable().constrained().cascade_on_delete();
            table.string("table_name").nullable();
            table.boolean("grant_option").default(false);
            table.timestamps();
            table.index(["grantee_type", "grantee_id"]);
        })
        .await?;

    DefaultRoles::install().await?;

    let owned: Vec<(String, u64)> = db::table("projects")
        .select([col("id"), col("user_id")])
        .filter(col("user_id").is_in(db::table("users").select([col("id")]).filter(col("is_root").eq(false))))
        .get::<(String, u64)>()
        .await?;
    let now = laravel::now();

    for (project_id, user_id) in owned {
        let rows: Vec<_> = Privilege::for_level(PrivilegeLevel::Project)
            .map(|privilege| {
                values! {
                    grantee_type: GranteeType::User.value(),
                    grantee_id: user_id,
                    privilege: privilege.value(),
                    project_id: project_id.as_str(),
                    grant_option: true,
                    created_at: now.clone(),
                    updated_at: now.clone(),
                }
            })
            .collect();

        db::table("grants").insert(rows).await?;
    }

    Ok(())
}
