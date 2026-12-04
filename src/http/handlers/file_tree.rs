use std::path::{Component, Path, PathBuf};

use laravel::config::Section;
use laravel::config::filesystems::LocalDisk;
use laravel::http::Json;
use laravel::prelude::*;
use laravel::storage::{self, Disk};
use laravel::stream::TryStreamExt;
use serde::Serialize;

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
/// Links are left out, hidden entries too unless asked for, and a file picker only lists the files of the extensions
/// it accepts.
pub async fn index(files: Section<Files>, Query(query): Query<FileTreeQuery>) -> laravel::Result<Json<FileNode>> {
    let root = files
        .root()
        .filter(|root| root.is_dir())
        .ok_or_else(|| laravel::abort(404))?;
    let explorer = Explorer {
        disk: storage::build(LocalDisk::new(&root))?,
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

    if !relative.is_empty() && !explorer.disk.directory_exists(&relative).await? {
        return Err(laravel::abort(404));
    }

    let path = explorer.absolute(&relative);
    let reveal = query
        .reveal
        .as_deref()
        .filter(|reveal| !reveal.is_empty())
        .map(PathBuf::from);

    Ok(Json(FileNode {
        id: path.to_string_lossy().into_owned(),
        name: name_of(&path),
        kind: NodeType::Folder,
        children: Some(explorer.children(&relative, reveal.as_deref()).await?),
    }))
}

struct Explorer {
    root: PathBuf,
    disk: Disk,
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
    /// entries; a revealed folder that cannot be read is left closed.
    async fn children(&self, relative: &str, reveal: Option<&Path>) -> laravel::Result<Vec<FileNode>> {
        let mut folders = Vec::new();

        for entry in self.disk.directories(relative).try_collect::<Vec<_>>().await? {
            let path = self.absolute(&entry);
            let name = name_of(&path);

            if self.is_hidden(&name) {
                continue;
            }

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
        }

        let mut files = Vec::new();

        if !self.only_folders {
            for entry in self.disk.files(relative).try_collect::<Vec<_>>().await? {
                let path = self.absolute(&entry);
                let name = name_of(&path);

                if self.is_hidden(&name) || !self.accepts(&path) {
                    continue;
                }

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

fn name_of(path: &Path) -> String {
    path.file_name()
        .map_or_else(|| path.to_string_lossy(), |name| name.to_string_lossy())
        .into_owned()
}
