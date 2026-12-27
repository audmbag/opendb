use std::io::{self, ErrorKind};
use std::path::{Component, Path, PathBuf};

use laravel::config::Section;
use laravel::http::Json;
use laravel::prelude::*;
use serde::Serialize;
use serde_json::json;

use crate::config::files::Files;

/// The folder to read, by its absolute path, the home folder when there is none. `reveal` is a path to show at once:
/// each folder leading to it comes with its entries. Hidden entries are shown on demand, as for a key in `~/.ssh`.
#[laravel::query]
pub struct FileTreeQuery {
    pub path: Option<String>,
    #[serde(rename = "onlyFolders")]
    #[default]
    pub only_folders: bool,
    #[serde(rename = "targetFileExtensions")]
    pub target_file_extensions: Option<String>,
    pub reveal: Option<String>,
    #[serde(rename = "showHidden")]
    #[default]
    pub show_hidden: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "lowercase")]
pub enum NodeType {
    Folder,
    File,
}

/// A folder or a file, identified by its absolute path. A folder's entries are only those the explorer has read.
#[derive(Serialize)]
pub struct FileNode {
    id: String,
    name: String,
    #[serde(rename = "type")]
    kind: NodeType,
    #[serde(skip_serializing_if = "Option::is_none")]
    children: Option<Vec<FileNode>>,
}

/// The entries of one folder of the home folder, never outside of it: the picker reads a folder when it is opened.
/// Links are followed, as the folder or file they lead to; hidden entries are left out unless asked for, and a file
/// picker only lists the files of the extensions it accepts. A name that is not UTF-8 is left out too: no form could
/// hold its path.
pub async fn index(files: Section<Files>, Query(query): Query<FileTreeQuery>) -> laravel::Result<Json<FileNode>> {
    let root = files
        .root()
        .filter(|root| root.is_dir())
        .ok_or_else(|| laravel::abort(404))?;
    let explorer = Explorer {
        root,
        only_folders: query.only_folders,
        show_hidden: query.show_hidden,
        extensions: query
            .target_file_extensions
            .iter()
            .flat_map(|extensions| extensions.split(','))
            .map(|extension| extension.trim().to_lowercase())
            .filter(|extension| !extension.is_empty())
            .collect(),
    };

    let relative = match query.path.as_deref().filter(|path| !path.is_empty()) {
        Some(path) => explorer.relative(Path::new(path)).ok_or_else(|| laravel::abort(403))?,
        None => String::new(),
    };

    let is_folder = tokio::fs::metadata(explorer.absolute(&relative))
        .await
        .is_ok_and(|metadata| metadata.is_dir());

    if !is_folder {
        return Err(laravel::abort(404));
    }

    let path = explorer.absolute(&relative);
    let reveal = query
        .reveal
        .as_deref()
        .filter(|reveal| !reveal.is_empty())
        .map(PathBuf::from);

    let children = match explorer.children(&relative, reveal.as_deref()).await {
        Ok(children) => children,
        Err(error) if error.kind() == ErrorKind::PermissionDenied => {
            let message = json!({ "key": "files.errors.access_denied", "params": { "path": path.to_string_lossy() } });

            return Err(laravel::abort_with(403, message.to_string()));
        }
        Err(error) => return Err(error.into()),
    };

    Ok(Json(FileNode {
        id: path.to_string_lossy().into_owned(),
        name: name_of(&path),
        kind: NodeType::Folder,
        children: Some(children),
    }))
}

struct Explorer {
    root: PathBuf,
    only_folders: bool,
    show_hidden: bool,
    extensions: Vec<String>,
}

impl Explorer {
    /// The path of the disk, with `/`, of an absolute path of the root folder.
    fn relative(&self, path: &Path) -> Option<String> {
        path.strip_prefix(&self.root)
            .ok()?
            .components()
            .filter(|component| *component != Component::CurDir)
            .map(|component| match component {
                Component::Normal(part) => part.to_str(),
                _ => None,
            })
            .collect::<Option<Vec<_>>>()
            .map(|parts| parts.join("/"))
    }

    fn absolute(&self, relative: &str) -> PathBuf {
        relative
            .split('/')
            .filter(|part| !part.is_empty())
            .fold(self.root.clone(), |path, part| path.join(part))
    }

    /// The folders first, then the files, each in natural order. The folders leading to `reveal` come with their
    /// entries; a revealed folder that cannot be read is left closed. An entry whose link leads nowhere is left out.
    async fn children(&self, relative: &str, reveal: Option<&Path>) -> io::Result<Vec<FileNode>> {
        let mut folders = Vec::new();
        let mut files = Vec::new();
        let mut entries = tokio::fs::read_dir(self.absolute(relative)).await?;

        while let Some(entry) = entries.next_entry().await? {
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };

            if self.is_hidden(&name) || is_kept_by_system(&entry).await {
                continue;
            }

            let Ok(metadata) = tokio::fs::metadata(entry.path()).await else {
                continue;
            };
            let entry = if relative.is_empty() {
                name.clone()
            } else {
                format!("{relative}/{name}")
            };
            let path = self.absolute(&entry);

            if metadata.is_dir() {
                let children = match reveal {
                    Some(reveal) if reveal.starts_with(&path) => {
                        Box::pin(self.children(&entry, Some(reveal))).await.unwrap_or_default()
                    }
                    _ => Vec::new(),
                };

                folders.push(FileNode {
                    id: path.to_string_lossy().into_owned(),
                    name,
                    kind: NodeType::Folder,
                    children: Some(children),
                });
            } else if metadata.is_file() && !self.only_folders && self.accepts(&path) {
                files.push(FileNode {
                    id: path.to_string_lossy().into_owned(),
                    name,
                    kind: NodeType::File,
                    children: None,
                });
            }
        }

        for nodes in [&mut folders, &mut files] {
            nodes.sort_by(|a, b| natord::compare_ignore_case(&a.name, &b.name));
        }

        folders.append(&mut files);

        Ok(folders)
    }

    fn is_hidden(&self, name: &str) -> bool {
        !self.show_hidden && name.starts_with('.')
    }

    fn accepts(&self, path: &Path) -> bool {
        self.extensions.is_empty()
            || path
                .extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| self.extensions.contains(&extension.to_lowercase()))
    }
}

/// Whether Windows keeps the entry to itself, hidden and marked as its own: the junctions it leaves in the home folder
/// for the programs of Windows XP, such as `Application Data`, which nobody may list.
#[cfg(windows)]
async fn is_kept_by_system(entry: &tokio::fs::DirEntry) -> bool {
    use std::os::windows::fs::MetadataExt as _;

    const HIDDEN_AND_SYSTEM: u32 = 0x2 | 0x4;

    entry
        .metadata()
        .await
        .is_ok_and(|metadata| metadata.file_attributes() & HIDDEN_AND_SYSTEM == HIDDEN_AND_SYSTEM)
}

#[cfg(not(windows))]
async fn is_kept_by_system(_: &tokio::fs::DirEntry) -> bool {
    false
}

fn name_of(path: &Path) -> String {
    path.file_name()
        .map_or_else(|| path.to_string_lossy(), |name| name.to_string_lossy())
        .into_owned()
}
