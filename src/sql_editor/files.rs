//! The .sql files of the tabs of the editor and the folders holding them, in the `.opendb/users/{id}/sql` folder of the
//! project directory: each user who reaches the project has their own. A file or a folder is named by its path in that
//! folder, its segments separated by `/` whatever the system: `rapports/ventes.sql`. Their content never leaves the disk:
//! the version of a file is the fingerprint of its content, which reveals a change made outside the editor.

use std::cmp::Ordering;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;
use sha2::{Digest, Sha256};

/// A file: letters, digits, `_`, `-`, spaces and dots, ending with `.sql`.
static FILE_PATTERN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[\p{L}\p{N}_\- ][\p{L}\p{N}_\- .]{0,115}\.sql$").expect("the pattern is valid"));

/// A folder: no dot first, which would hide it, nor a dot or a space last, which Windows removes from the name.
static FOLDER_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[\p{L}\p{N}_\-](?:[\p{L}\p{N}_\- .]{0,118}[\p{L}\p{N}_\-])?$").expect("the pattern is valid")
});

/// The levels of the tree, the file included: the explorer reads them all at once.
pub const MAX_DEPTH: usize = 12;

/// Why a file or a folder of the editor could not be read or written, with the status describing it. The message is
/// a `{key, params}` the page translates.
#[derive(Debug, PartialEq, Eq)]
pub struct FileError {
    pub status: u16,
    pub key: &'static str,
    pub params: Vec<(&'static str, String)>,
}

impl FileError {
    fn new(status: u16, key: &'static str, params: Vec<(&'static str, String)>) -> Self {
        Self { status, key, params }
    }

    pub fn not_found(name: &str) -> Self {
        Self::new(404, "sql_editor.errors.missing", vec![("name", name.to_owned())])
    }

    pub fn invalid_name() -> Self {
        Self::new(422, "sql_editor.errors.invalid_name", Vec::new())
    }

    pub fn reserved_name(name: &str) -> Self {
        Self::new(422, "sql_editor.errors.reserved_name", vec![("name", name.to_owned())])
    }

    pub fn already_exists(name: &str) -> Self {
        Self::new(422, "sql_editor.errors.exists", vec![("name", name.to_owned())])
    }

    pub fn folder_not_found(name: &str) -> Self {
        Self::new(404, "sql_editor.errors.folder_missing", vec![("name", name.to_owned())])
    }

    pub fn invalid_folder_name() -> Self {
        Self::new(422, "sql_editor.errors.invalid_folder_name", Vec::new())
    }

    pub fn folder_already_exists(name: &str) -> Self {
        Self::new(422, "sql_editor.errors.folder_exists", vec![("name", name.to_owned())])
    }

    pub fn folder_into_itself(name: &str) -> Self {
        Self::new(
            422,
            "sql_editor.errors.folder_into_itself",
            vec![("name", name.to_owned())],
        )
    }

    pub fn changed_on_disk(name: &str) -> Self {
        Self::new(409, "sql_editor.errors.changed", vec![("name", name.to_owned())])
    }

    pub fn unwritable_directory(directory: &Path) -> Self {
        Self::new(
            422,
            "sql_editor.errors.directory",
            vec![("directory", directory.display().to_string())],
        )
    }

    /// The message as the page translates it.
    pub fn message(&self) -> String {
        let params: serde_json::Map<String, serde_json::Value> = self
            .params
            .iter()
            .map(|(name, value)| ((*name).to_owned(), serde_json::Value::String(value.clone())))
            .collect();

        serde_json::json!({ "key": self.key, "params": params }).to_string()
    }
}

/// A folder or a file of the explorer, named by its path in the folder of the editor.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Node {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub children: Option<Vec<Node>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SqlFile {
    pub name: String,
    pub sql: String,
    pub version: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct WrittenFile {
    pub name: String,
    pub version: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Folder {
    pub name: String,
}

/// The working folder of a user in a project: `.opendb/users/{id}` in the project directory.
#[derive(Clone, Debug)]
pub struct Workspace {
    project: PathBuf,
    user_id: u64,
}

impl Workspace {
    pub fn new(project_path: &str, user_id: u64) -> Self {
        Self {
            project: PathBuf::from(project_path.trim_end_matches(['/', '\\'])),
            user_id,
        }
    }

    /// A file or a folder of the workspace, from its path relative to it.
    pub fn path(&self, relative: &str) -> PathBuf {
        let mut path = self
            .project
            .join(".opendb")
            .join("users")
            .join(self.user_id.to_string());

        for segment in relative.split('/').filter(|segment| !segment.is_empty()) {
            path.push(segment);
        }

        path
    }

    pub fn project_path(&self) -> &Path {
        &self.project
    }
}

/// The files of the editor of a user in a project.
pub struct SqlFiles {
    workspace: Workspace,
}

impl SqlFiles {
    pub fn new(workspace: Workspace) -> Self {
        Self { workspace }
    }

    pub fn directory(&self) -> PathBuf {
        self.workspace.path("sql")
    }

    /// The tree of the folders and files of the editor, without their content: only the folders are read. What the
    /// editor could not open, such as a name with a special character, is left out.
    pub async fn tree(&self) -> Vec<Node> {
        nodes(self.directory(), String::new(), 1).await
    }

    pub async fn read(&self, name: &str) -> Result<SqlFile, FileError> {
        let path = self.existing_file(name).await?;
        let sql = tokio::fs::read_to_string(&path)
            .await
            .map_err(|_| FileError::not_found(name))?;

        Ok(SqlFile {
            name: name.to_owned(),
            version: version(&sql),
            sql,
        })
    }

    /// A new file in the given folder, empty or holding the given query, named after the first free number:
    /// `sans-titre-1.sql`, `sans-titre-2.sql`… in the language of the interface.
    pub async fn create(&self, sql: &str, folder: Option<&str>, word: &str) -> Result<SqlFile, FileError> {
        let name = self.free_name(folder, word, ".sql").await?;
        let path = self.path(&name);

        tokio::fs::write(&path, sql)
            .await
            .map_err(|_| FileError::unwritable_directory(path.parent().unwrap_or(&path)))?;

        Ok(SqlFile {
            name,
            sql: sql.to_owned(),
            version: version(sql),
        })
    }

    /// A new folder in the given folder, named after the first free number: `nouveau-dossier-1`…
    pub async fn create_folder(&self, parent: Option<&str>, word: &str) -> Result<Folder, FileError> {
        let name = self.free_name(parent, word, "").await?;
        let path = self.path(&name);

        tokio::fs::create_dir_all(&path)
            .await
            .map_err(|_| FileError::unwritable_directory(&path))?;

        Ok(Folder { name })
    }

    /// Write the content of the tab. With the version the editor read, refuse to overwrite a file changed since.
    pub async fn write(&self, name: &str, sql: &str, expected_version: Option<&str>) -> Result<WrittenFile, FileError> {
        let path = self.existing_file(name).await?;

        if let Some(expected) = expected_version {
            let current = tokio::fs::read_to_string(&path)
                .await
                .map_err(|_| FileError::not_found(name))?;

            if version(&current) != expected {
                return Err(FileError::changed_on_disk(name));
            }
        }

        tokio::fs::write(&path, sql)
            .await
            .map_err(|_| FileError::unwritable_directory(path.parent().unwrap_or(&path)))?;

        Ok(WrittenFile {
            name: name.to_owned(),
            version: version(sql),
        })
    }

    /// Rename the file, or move it when the new path is in another folder.
    pub async fn rename(&self, name: &str, new_name: &str) -> Result<WrittenFile, FileError> {
        let path = self.existing_file(name).await?;

        if !is_valid_name(new_name) {
            return Err(FileError::invalid_name());
        }

        if let Some(reserved) = reserved_segment(new_name) {
            return Err(FileError::reserved_name(reserved));
        }

        self.move_to(&path, name, new_name, false).await?;

        let sql = tokio::fs::read_to_string(self.path(new_name))
            .await
            .map_err(|_| FileError::not_found(new_name))?;

        Ok(WrittenFile {
            name: new_name.to_owned(),
            version: version(&sql),
        })
    }

    /// Rename the folder with everything it holds, or move it into another folder.
    pub async fn rename_folder(&self, name: &str, new_name: &str) -> Result<Folder, FileError> {
        let path = self.existing_folder(name).await?;

        if !is_valid_folder(new_name) {
            return Err(FileError::invalid_folder_name());
        }

        if let Some(reserved) = reserved_segment(new_name) {
            return Err(FileError::reserved_name(reserved));
        }

        if new_name
            .to_lowercase()
            .starts_with(&format!("{}/", name.to_lowercase()))
        {
            return Err(FileError::folder_into_itself(name));
        }

        self.move_to(&path, name, new_name, true).await?;

        Ok(Folder {
            name: new_name.to_owned(),
        })
    }

    pub async fn delete(&self, name: &str) -> Result<(), FileError> {
        let path = self.existing_file(name).await?;

        tokio::fs::remove_file(&path)
            .await
            .map_err(|_| FileError::unwritable_directory(path.parent().unwrap_or(&path)))
    }

    /// Delete the folder with everything it holds.
    pub async fn delete_folder(&self, name: &str) -> Result<(), FileError> {
        let path = self.existing_folder(name).await?;

        tokio::fs::remove_dir_all(&path)
            .await
            .map_err(|_| FileError::unwritable_directory(&path))
    }

    fn path(&self, name: &str) -> PathBuf {
        let mut path = self.directory();

        for segment in name.split('/') {
            path.push(segment);
        }

        path
    }

    async fn existing_file(&self, name: &str) -> Result<PathBuf, FileError> {
        if !is_valid_name(name) {
            return Err(FileError::invalid_name());
        }

        let path = self.path(name);

        match tokio::fs::metadata(&path).await {
            Ok(metadata) if metadata.is_file() => Ok(path),
            _ => Err(FileError::not_found(name)),
        }
    }

    async fn existing_folder(&self, name: &str) -> Result<PathBuf, FileError> {
        if !is_valid_folder(name) {
            return Err(FileError::invalid_folder_name());
        }

        let path = self.path(name);

        match tokio::fs::metadata(&path).await {
            Ok(metadata) if metadata.is_dir() => Ok(path),
            _ => Err(FileError::folder_not_found(name)),
        }
    }

    /// The first `{word}-{number}{suffix}` free in the folder, which is made when it doesn't exist yet.
    async fn free_name(&self, folder: Option<&str>, word: &str, suffix: &str) -> Result<String, FileError> {
        let folder = folder
            .map(|folder| folder.trim_matches('/'))
            .filter(|folder| !folder.is_empty());

        if let Some(folder) = folder
            && !is_valid_folder(folder)
        {
            return Err(FileError::invalid_folder_name());
        }

        self.ensure_directory(folder).await?;

        let prefix = folder.map_or_else(String::new, |folder| format!("{folder}/"));
        let mut number = 1;

        while tokio::fs::try_exists(self.path(&format!("{prefix}{word}-{number}{suffix}")))
            .await
            .unwrap_or(false)
        {
            number += 1;
        }

        Ok(format!("{prefix}{word}-{number}{suffix}"))
    }

    /// Move a file or a folder to another path, making the folder receiving it when needed.
    async fn move_to(&self, from: &Path, name: &str, new_name: &str, folder: bool) -> Result<(), FileError> {
        if new_name == name {
            return Ok(());
        }

        // A mere difference of case names the same path on a file system that ignores case.
        if !new_name.eq_ignore_ascii_case(name) && tokio::fs::try_exists(self.path(new_name)).await.unwrap_or(false) {
            return Err(if folder {
                FileError::folder_already_exists(new_name)
            } else {
                FileError::already_exists(new_name)
            });
        }

        self.ensure_directory(new_name.rsplit_once('/').map(|(parent, _)| parent))
            .await?;

        let target = self.path(new_name);

        tokio::fs::rename(from, &target)
            .await
            .map_err(|_| FileError::unwritable_directory(target.parent().unwrap_or(&target)))
    }

    /// The folder of the editor, or one of its folders, ready to receive a file. The project directory must exist: a
    /// project moved elsewhere is not recreated by the editor.
    async fn ensure_directory(&self, folder: Option<&str>) -> Result<(), FileError> {
        let directory = folder.map_or_else(|| self.directory(), |folder| self.path(folder));
        let project_exists = tokio::fs::metadata(self.workspace.project_path())
            .await
            .is_ok_and(|metadata| metadata.is_dir());

        if !project_exists || tokio::fs::create_dir_all(&directory).await.is_err() {
            return Err(FileError::unwritable_directory(&directory));
        }

        Ok(())
    }
}

/// The path of a .sql file of the editor, in its folders if any.
pub fn is_valid_name(name: &str) -> bool {
    let mut segments: Vec<&str> = name.split('/').collect();
    let file = segments.pop().unwrap_or_default();

    segments.len() < MAX_DEPTH
        && FILE_PATTERN.is_match(file)
        && (segments.is_empty() || is_valid_folder(&segments.join("/")))
}

/// The path of a folder of the editor, which can still receive a file without going beyond the depth read.
pub fn is_valid_folder(name: &str) -> bool {
    let segments: Vec<&str> = name.split('/').collect();

    segments.len() < MAX_DEPTH && segments.iter().all(|segment| FOLDER_PATTERN.is_match(segment))
}

/// The first segment of the path that names a device of Windows, whatever its extension: `con.sql` could not be opened
/// there. It is refused on every system, as the folder of a project may be shared between them.
fn reserved_segment(name: &str) -> Option<&str> {
    name.split('/').find(|segment| {
        let stem = segment.split('.').next().unwrap_or_default().trim_end().to_uppercase();

        match stem.as_str() {
            "CON" | "PRN" | "AUX" | "NUL" => true,
            stem => ["COM", "LPT"].iter().any(|device| {
                stem.strip_prefix(device)
                    .is_some_and(|port| matches!(port, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9"))
            }),
        }
    })
}

/// The fingerprint of a content, which changes with it.
fn version(sql: &str) -> String {
    Sha256::digest(sql.as_bytes())
        .iter()
        .take(16)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The folders then the files of a folder, each sorted in the natural order, whatever the case.
async fn nodes(directory: PathBuf, prefix: String, depth: usize) -> Vec<Node> {
    let Ok(mut entries) = tokio::fs::read_dir(&directory).await else {
        return Vec::new();
    };
    let mut folders = Vec::new();
    let mut files = Vec::new();

    while let Ok(Some(entry)) = entries.next_entry().await {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let Ok(kind) = entry.file_type().await else {
            continue;
        };
        let id = format!("{prefix}{name}");

        if kind.is_dir() && depth < MAX_DEPTH && is_valid_folder(&id) {
            folders.push((name, id));
        } else if kind.is_file() && is_valid_name(&id) {
            files.push(Node {
                id,
                name,
                kind: "file",
                children: None,
            });
        }
    }

    folders.sort_by(|a, b| natural(&a.0, &b.0));
    files.sort_by(|a, b| natural(&a.name, &b.name));

    let mut tree = Vec::with_capacity(folders.len() + files.len());

    for (name, id) in folders {
        let children = Box::pin(nodes(directory.join(&name), format!("{id}/"), depth + 1)).await;

        tree.push(Node {
            id,
            name,
            kind: "folder",
            children: Some(children),
        });
    }

    tree.extend(files);

    tree
}

fn natural(a: &str, b: &str) -> Ordering {
    natord::compare_ignore_case(a, b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_names_the_editor_can_open_are_valid() {
        assert!(is_valid_name("rapports/ventes 2026.sql"));
        assert!(is_valid_name("été.sql"));
        assert!(!is_valid_name("../secret.sql"));
        assert!(!is_valid_name(".cache/x.sql"));
        assert!(!is_valid_name("notes.txt"));
        assert!(!is_valid_name("dossier /x.sql"));
        assert!(is_valid_folder("a/b-c"));
        assert!(!is_valid_folder("a//b"));
        assert!(!is_valid_folder(&["a"; MAX_DEPTH].join("/")));
    }

    #[test]
    fn the_devices_of_windows_name_neither_a_file_nor_a_folder() {
        for name in ["CON.sql", "nul.sql", "aux.txt.sql", "rapports/COM1.sql", "lpt9/x.sql"] {
            assert!(reserved_segment(name).is_some(), "{name}");
        }
        for name in ["console.sql", "com.sql", "COM10.sql", "rapports/ventes.sql"] {
            assert_eq!(reserved_segment(name), None, "{name}");
        }
    }

    #[tokio::test]
    async fn files_and_folders_are_created_renamed_and_listed() {
        let root = std::env::temp_dir().join(format!("opendb-sql-files-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let files = SqlFiles::new(Workspace::new(root.to_str().unwrap(), 7));

        let first = files.create("select 1", None, "sans-titre").await.unwrap();
        let folder = files.create_folder(None, "nouveau-dossier").await.unwrap();
        let second = files.create("", Some(&folder.name), "sans-titre").await.unwrap();

        assert_eq!(first.name, "sans-titre-1.sql");
        assert_eq!(second.name, "nouveau-dossier-1/sans-titre-1.sql");
        assert_eq!(
            files.write(&first.name, "select 2", Some("stale")).await,
            Err(FileError::changed_on_disk(&first.name))
        );
        assert!(files.write(&first.name, "select 2", Some(&first.version)).await.is_ok());

        files.rename(&first.name, "rapports/ventes.sql").await.unwrap();
        files.rename_folder("rapports", "archives").await.unwrap();

        assert_eq!(
            files.rename_folder("archives", "archives/sous").await,
            Err(FileError::folder_into_itself("archives"))
        );
        assert_eq!(files.read("archives/ventes.sql").await.unwrap().sql, "select 2");

        let tree = files.tree().await;
        let names: Vec<&str> = tree.iter().map(|node| node.id.as_str()).collect();

        assert_eq!(names, ["archives", "nouveau-dossier-1"]);
        assert!(root.join(".opendb/users/7/sql/archives/ventes.sql").is_file());

        files.delete_folder("archives").await.unwrap();
        assert_eq!(
            files.read("archives/ventes.sql").await.unwrap_err(),
            FileError::not_found("archives/ventes.sql")
        );

        std::fs::remove_dir_all(&root).unwrap();
    }
}
