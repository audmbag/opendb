use laravel::model::{FoundOrCreated, create};

use crate::lang::Locale;
use crate::models::AccessRole;
use crate::privileges::{GrantError, Grantee, Privilege, PrivilegeLevel, grant};

/// The roles opendb is installed with, on the whole instance, that an administrator may change or delete afterwards.
/// They are named in the language of the system they are installed on, as the console speaks it.
pub struct DefaultRoles;

impl DefaultRoles {
    /// Create the roles that do not exist yet, with their privileges.
    pub async fn install() -> laravel::Result<()> {
        let locale = Locale::of_system();

        for (key, privileges, grant_option) in Self::definitions() {
            let name = locale.message(&format!("privileges.roles.{key}.name"), &[]);
            let description = locale.message(&format!("privileges.roles.{key}.description"), &[]);
            let found = AccessRole::first_or_create(
                AccessRole::name.eq(name.as_str()),
                create!(AccessRole {
                    description: Some(description),
                    ..
                }),
            )
            .found_or_created()
            .await?;

            if let FoundOrCreated::Created(role) = found {
                match grant(None, &Grantee::Role(role), &privileges, None, None, grant_option).await {
                    Err(GrantError::Database(error)) => return Err(error),
                    Err(refused) => {
                        unreachable!("the default roles hold privileges of the whole instance: {refused:?}")
                    }
                    Ok(()) => {}
                }
            }
        }

        Ok(())
    }

    fn definitions() -> [(&'static str, Vec<Privilege>, bool); 3] {
        [
            ("admin", Privilege::for_level(PrivilegeLevel::Global).collect(), true),
            (
                "developer",
                vec![
                    Privilege::Select,
                    Privilege::Insert,
                    Privilege::Update,
                    Privilege::Delete,
                    Privilege::Create,
                    Privilege::Alter,
                    Privilege::Drop,
                    Privilege::Index,
                    Privilege::Export,
                    Privilege::Import,
                    Privilege::CreateProject,
                ],
                false,
            ),
            ("analyst", vec![Privilege::Select, Privilege::Export], false),
        ]
    }
}
