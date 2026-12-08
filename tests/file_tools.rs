use std::fs;
use std::path::PathBuf;

use app::ai::instructions::AccessMode;
use app::ai::tools::Toolbox;
use app::ssh::Tunnels;
use app::tables::Schemas;
use laravel::testing::prelude::*;
use serde_json::Value;

/// A working folder holding a file, a folder, the workspace of the user 1 and the one of the user 2, removed at the end.
struct Folder(PathBuf);

impl Folder {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("opendb-files-{}", laravel::str::ulid()));
        fs::create_dir_all(root.join("docs")).unwrap();
        fs::create_dir_all(root.join(".opendb/users/1")).unwrap();
        fs::create_dir_all(root.join(".opendb/users/2")).unwrap();
        fs::write(root.join("notes.md"), "# Ventes\n").unwrap();
        fs::write(root.join("docs/schema.sql"), "CREATE TABLE t (id int);").unwrap();
        fs::write(root.join(".opendb/users/1/mine.csv"), "a,b").unwrap();
        fs::write(root.join(".opendb/users/2/theirs.csv"), "secret").unwrap();

        Self(root)
    }

    fn path(&self) -> String {
        self.0.to_string_lossy().into_owned()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

async fn toolbox(folder: &Folder, mode: AccessMode) -> laravel::Result<Toolbox> {
    Ok(Toolbox::new(
        mode,
        None,
        laravel::resolve::<Tunnels>().await?.into(),
        laravel::resolve::<Schemas>().await?.into(),
    )
    .with_files(&folder.path(), 1))
}

#[laravel::test]
async fn the_agent_lists_and_reads_the_files_of_the_working_folder(_app: Application) -> laravel::Result<()> {
    let folder = Folder::new();
    let mut tools = toolbox(&folder, AccessMode::ReadOnly).await?;

    let root: Value = serde_json::from_str(
        &tools
            .call("ListFiles", &json!({ "path": "", "recursive": false }))
            .await,
    )?;
    assert_eq!(root["files"], json!(["notes.md"]));
    assert_eq!(root["directories"], json!([".opendb", "docs"]));

    let all: Value = serde_json::from_str(
        &tools
            .call("ListFiles", &json!({ "path": ".opendb", "recursive": true }))
            .await,
    )?;
    assert_eq!(all["files"], json!([".opendb/users/1/mine.csv"]));

    assert_eq!(
        tools.call("ReadFile", &json!({ "path": "./notes.md" })).await,
        "# Ventes\n"
    );
    assert_eq!(
        tools
            .call("ReadFile", &json!({ "path": ".opendb/users/1/mine.csv" }))
            .await,
        "a,b"
    );
    assert_eq!(
        tools
            .call("ReadFile", &json!({ "path": ".opendb/users/2/theirs.csv" }))
            .await,
        "This file belongs to the workspace of another user."
    );
    assert_eq!(
        tools
            .call("FileExists", &json!({ "path": ".opendb/users/2/theirs.csv" }))
            .await,
        "File [.opendb/users/2/theirs.csv] does not exist."
    );
    let other = Folder::new();
    let name = other.0.file_name().unwrap().to_string_lossy().into_owned();
    assert_eq!(
        tools
            .call("ReadFile", &json!({ "path": format!("../{name}/notes.md") }))
            .await,
        format!("[../{name}/notes.md] leaves the working folder: give a path relative to it, without `..`.")
    );

    fs::write(folder.0.join("image.png"), [0x89, 0x50, 0x4e, 0x47, 0xff, 0xfe]).unwrap();
    assert_eq!(
        tools.call("ReadFile", &json!({ "path": "image.png" })).await,
        "File [image.png] appears to be binary and cannot be read as text."
    );
    let metadata: Value = serde_json::from_str(&tools.call("GetFileMetadata", &json!({ "path": "notes.md" })).await)?;
    assert_eq!(metadata["size"], 9);

    // The tools changing the files are only given in the read-write mode.
    assert_eq!(
        tools
            .call("WriteFile", &json!({ "path": "new.txt", "contents": "x" }))
            .await,
        "There is no `WriteFile` tool. Call one of the tools you were given."
    );

    Ok(())
}

#[cfg(unix)]
#[laravel::test]
async fn a_link_leaving_the_working_folder_is_not_followed(_app: Application) -> laravel::Result<()> {
    let folder = Folder::new();
    let outside = Folder::new();
    std::os::unix::fs::symlink(outside.0.join("notes.md"), folder.0.join("link.md")).unwrap();
    let mut tools = toolbox(&folder, AccessMode::ReadOnly).await?;

    assert_ne!(
        tools.call("ReadFile", &json!({ "path": "link.md" })).await,
        "# Ventes\n"
    );

    Ok(())
}

#[laravel::test]
async fn the_agent_writes_copies_and_deletes_files_once_approved(_app: Application) -> laravel::Result<()> {
    let folder = Folder::new();
    let mut tools = toolbox(&folder, AccessMode::ReadWrite).await?;

    assert_eq!(
        tools
            .call(
                "WriteFile",
                &json!({ "path": "exports/report.csv", "contents": "id\n1\n" })
            )
            .await,
        "Wrote 5 bytes to [exports/report.csv]."
    );
    assert_eq!(
        fs::read_to_string(folder.0.join("exports/report.csv")).unwrap(),
        "id\n1\n"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Like any file of the project, others may read it: the disk writes its own files for the owner only.
        let mode = fs::metadata(folder.0.join("exports/report.csv"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o644);
    }
    assert_eq!(
        tools
            .call("CopyFile", &json!({ "from": "notes.md", "to": "docs/notes.md" }))
            .await,
        "Copied [notes.md] to [docs/notes.md]."
    );
    assert_eq!(
        tools
            .call(
                "WriteFile",
                &json!({ "path": ".opendb/users/2/theirs.csv", "contents": "mine" })
            )
            .await,
        "This file belongs to the workspace of another user."
    );
    assert_eq!(
        fs::read_to_string(folder.0.join(".opendb/users/2/theirs.csv")).unwrap(),
        "secret"
    );

    // Deleting a file asks the user first; reading or writing one doesn't.
    let reason: Value = serde_json::from_str(
        &tools
            .approval("DeleteFile", &json!({ "path": "notes.md" }))
            .await
            .unwrap_or_default(),
    )?;
    assert_eq!(reason["key"], "ai.approvals.delete_file");
    assert_eq!(reason["params"]["directory"], folder.path());
    assert_eq!(
        tools
            .approval("WriteFile", &json!({ "path": "a", "contents": "b" }))
            .await,
        None
    );

    assert_eq!(
        tools.call("DeleteFile", &json!({ "path": "notes.md" })).await,
        "Deleted [notes.md]."
    );
    assert!(!folder.0.join("notes.md").exists());
    assert_eq!(
        tools.call("DeleteFile", &json!({ "path": "notes.md" })).await,
        "File [notes.md] does not exist."
    );

    Ok(())
}
