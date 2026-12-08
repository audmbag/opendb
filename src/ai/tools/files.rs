//! The files of the working folder of the project, as the agent reads and changes them. The folder of opendb in it,
//! `.opendb`, only shows the agent the folder of its user, `.opendb/users/{id}`: the files of the other users can be
//! neither read, listed nor changed. Paths leaving the working folder, through `..` or a link, are refused by the disk.

use std::time::UNIX_EPOCH;

use laravel::config::filesystems::LocalDisk;
use laravel::storage::{self, Disk};
use laravel::stream::TryStreamExt;
use serde_json::{Value, json};

/// The folder of opendb in a working folder, holding a folder for each user.
pub const WORKSPACE_DIRECTORY: &str = ".opendb";
const USERS_DIRECTORY: &str = "users";

/// The largest file the agent reads in its answer.
const MAX_READ_BYTES: u64 = 256 * 1024;

/// The most paths a listing gives, so that a folder like `node_modules` doesn't flood the answer.
const MAX_LISTED: usize = 1000;

const OTHER_WORKSPACE: &str = "This file belongs to the workspace of another user.";

pub struct ProjectFiles {
    disk: Disk,
    /// The folder of the user in the working folder, such as `.opendb/users/1`.
    workspace: String,
}

impl ProjectFiles {
    pub fn new(root: &str, user_id: u64) -> Result<Self, String> {
        Ok(Self {
            disk: storage::build(LocalDisk::new(root).public()).map_err(|error| error.to_string())?,
            workspace: format!("{WORKSPACE_DIRECTORY}/{USERS_DIRECTORY}/{user_id}"),
        })
    }

    fn hides(&self, path: &str) -> bool {
        hides(&self.workspace, path)
    }

    fn reachable(&self, path: &str) -> Result<String, String> {
        let path = normalized(path);

        if path.starts_with('/') || path.split('/').any(|segment| segment == "..") || path.get(1..2) == Some(":") {
            Err(format!(
                "[{path}] leaves the working folder: give a path relative to it, without `..`."
            ))
        } else if self.hides(&path) {
            Err(OTHER_WORKSPACE.to_owned())
        } else {
            Ok(path)
        }
    }

    async fn file_exists(&self, path: &str) -> bool {
        !self.hides(path) && self.disk.exists(&normalized(path)).await.unwrap_or(false)
    }

    pub async fn list(&self, path: &str, recursive: bool) -> Result<String, String> {
        let path = self.reachable(path)?;
        let (directories, files) = if recursive {
            (self.disk.all_directories(&path), self.disk.all_files(&path))
        } else {
            (self.disk.directories(&path), self.disk.files(&path))
        };
        let directories: Vec<String> = directories.try_collect().await.map_err(|error| error.to_string())?;
        let files: Vec<String> = files.try_collect().await.map_err(|error| error.to_string())?;
        let mut directories: Vec<String> = directories.into_iter().filter(|entry| !self.hides(entry)).collect();
        let mut files: Vec<String> = files.into_iter().filter(|entry| !self.hides(entry)).collect();
        let total = directories.len() + files.len();

        directories.sort();
        files.sort();
        directories.truncate(MAX_LISTED);
        files.truncate(MAX_LISTED.saturating_sub(directories.len()));

        let mut listing = json!({ "path": path, "directories": directories, "files": files });

        if total > MAX_LISTED {
            listing["truncated"] = json!(format!(
                "Only {MAX_LISTED} of the {total} entries are listed: list a narrower folder."
            ));
        }

        Ok(listing.to_string())
    }

    pub async fn read(&self, path: &str) -> Result<String, String> {
        let path = self.reachable(path)?;
        let Ok(size) = self.disk.size(&path).await else {
            return Err(format!("File [{path}] does not exist."));
        };

        if size > MAX_READ_BYTES {
            return Err(format!(
                "File [{path}] is too large to read inline. Use GetFileMetadata instead."
            ));
        }

        let contents = self.disk.get(&path).await.map_err(|error| error.to_string())?;

        String::from_utf8(contents.to_vec())
            .map_err(|_| format!("File [{path}] appears to be binary and cannot be read as text."))
    }

    pub async fn exists(&self, path: &str) -> String {
        let path = normalized(path);

        if self.file_exists(&path).await {
            format!("File [{path}] exists.")
        } else {
            format!("File [{path}] does not exist.")
        }
    }

    pub async fn metadata(&self, path: &str) -> Result<String, String> {
        let path = self.reachable(path)?;
        let metadata = self
            .disk
            .metadata(&path)
            .await
            .map_err(|_| format!("File [{path}] does not exist."))?;
        let last_modified = metadata
            .last_modified
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|elapsed| elapsed.as_secs());

        Ok(json!({
            "path": path,
            "size": metadata.size,
            "last_modified": last_modified,
            "mime_type": metadata.content_type,
        })
        .to_string())
    }

    pub async fn write(&self, path: &str, contents: &str) -> Result<String, String> {
        let path = self.reachable(path)?;

        self.disk
            .put(&path, contents.to_owned())
            .await
            .map_err(|error| format!("Unable to write [{path}]: {error}"))?;

        Ok(format!("Wrote {} bytes to [{path}].", contents.len()))
    }

    pub async fn copy(&self, from: &str, to: &str) -> Result<String, String> {
        let from = self.reachable(from)?;
        let to = self.reachable(to)?;

        if !self.file_exists(&from).await {
            return Err(format!("File [{from}] does not exist."));
        }

        self.disk
            .copy(&from, &to)
            .await
            .map_err(|error| format!("Unable to copy [{from}] to [{to}]: {error}"))?;

        Ok(format!("Copied [{from}] to [{to}]."))
    }

    pub async fn delete(&self, path: &str) -> Result<String, String> {
        let path = self.reachable(path)?;

        if !self.file_exists(&path).await {
            return Err(format!("File [{path}] does not exist."));
        }

        self.disk
            .delete(&path)
            .await
            .map_err(|error| format!("Unable to delete [{path}]: {error}"))?;

        Ok(format!("Deleted [{path}]."))
    }
}

/// Whether the path leads into the folder of opendb elsewhere than to the folder of the user. The folders leading to it
/// stay visible; the comparison ignores the case, like the file systems of macOS and Windows.
fn hides(workspace: &str, path: &str) -> bool {
    let path = normalized(path).to_lowercase();
    let root = WORKSPACE_DIRECTORY.to_lowercase();
    let workspace = workspace.to_lowercase();

    if path != root && !path.starts_with(&format!("{root}/")) {
        return false;
    }

    ![root.clone(), format!("{root}/{USERS_DIRECTORY}"), workspace.clone()].contains(&path)
        && !path.starts_with(&format!("{workspace}/"))
}

/// The path as the disk reads it: with forward slashes, without a leading `./` nor a trailing `/`.
fn normalized(path: &str) -> String {
    let path = path.trim().replace('\\', "/");
    let path = path.strip_prefix("./").unwrap_or(&path);

    path.trim_end_matches('/').to_owned()
}

/// The arguments of the file tools, as the model reads them.
pub fn parameters(tool: &str) -> (Value, &'static [&'static str]) {
    let path = |description: &str| json!({ "type": "string", "description": description });

    match tool {
        "ListFiles" => (
            json!({
                "path": path("The directory path to list, relative to the working folder. Use an empty string to list its root."),
                "recursive": {
                    "type": "boolean",
                    "description": "When true, also include files and directories within all nested subdirectories.",
                },
            }),
            &["path", "recursive"],
        ),
        "WriteFile" => (
            json!({
                "path": path("The file path to write to, relative to the working folder."),
                "contents": { "type": "string", "description": "The UTF-8 text contents to write to the file." },
            }),
            &["path", "contents"],
        ),
        "CopyFile" => (
            json!({
                "from": path("The source file path, relative to the working folder."),
                "to": path("The destination file path, relative to the working folder."),
            }),
            &["from", "to"],
        ),
        "ReadFile" => (
            json!({ "path": path("The file path to read, relative to the working folder.") }),
            &["path"],
        ),
        "FileExists" => (
            json!({ "path": path("The file path to check, relative to the working folder.") }),
            &["path"],
        ),
        "GetFileMetadata" => (
            json!({ "path": path("The file path to inspect, relative to the working folder.") }),
            &["path"],
        ),
        _ => (
            json!({ "path": path("The file path to delete, relative to the working folder.") }),
            &["path"],
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_folder_of_the_user_shows_in_the_folder_of_opendb() {
        let workspace = ".opendb/users/1";

        for shown in [
            "report.csv",
            ".opendb",
            ".opendb/users/",
            ".opendb/users/1",
            "./.opendb/users/1/exports/a.csv",
            ".OpenDB\\Users\\1\\b.sql",
        ] {
            assert!(!hides(workspace, shown), "{shown}");
        }

        for hidden in [
            ".opendb/users/2",
            ".opendb/users/12/a.csv",
            ".opendb/settings.json",
            ".OPENDB/users/2",
        ] {
            assert!(hides(workspace, hidden), "{hidden}");
        }
    }
}
