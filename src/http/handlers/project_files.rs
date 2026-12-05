//! The files and folders of the working folder of a project, offered by the `@` mentions of the prompt.

use std::path::Path;

use ignore::WalkBuilder;
use laravel::http::Json;
use laravel::task;

use crate::models::{Project, ProjectStatus};

/// Folders never listed, even when no `.gitignore` leaves them out.
const EXCLUDED_DIRECTORIES: [&str; 2] = ["node_modules", "vendor"];

/// The most paths listed: past it, the mentions only offer the first ones.
const LIMIT: usize = 10_000;

/// The files and folders of the project, relative to its working folder: a folder ends with a `/`. Hidden entries and
/// those a `.gitignore` leaves out are not listed. A working folder that does not exist lists nothing.
pub async fn index(project: Project) -> laravel::Result<Json<Vec<String>>> {
    if project.status == ProjectStatus::Draft {
        return Err(laravel::abort(404));
    }

    let paths = task::spawn_blocking(move || list(Path::new(&project.path), LIMIT)).await?;

    Ok(Json(paths))
}

/// Walk the folder, the entries of a folder sorted by name, and an unreadable folder skipped.
pub fn list(root: &Path, limit: usize) -> Vec<String> {
    let Ok(root) = root.canonicalize() else {
        return Vec::new();
    };

    if !root.is_dir() {
        return Vec::new();
    }

    WalkBuilder::new(&root)
        .hidden(true)
        .git_ignore(true)
        .git_exclude(true)
        .git_global(false)
        // A working folder is seldom a repository of its own: its `.gitignore` still applies.
        .require_git(false)
        .parents(false)
        .sort_by_file_name(|a, b| a.cmp(b))
        .filter_entry(|entry| {
            !(entry.file_type().is_some_and(|kind| kind.is_dir())
                && entry
                    .file_name()
                    .to_str()
                    .is_some_and(|name| EXCLUDED_DIRECTORIES.contains(&name)))
        })
        .build()
        .filter_map(Result::ok)
        .filter(|entry| entry.depth() > 0)
        .filter_map(|entry| {
            let relative = entry.path().strip_prefix(&root).ok()?;
            let path = relative
                .components()
                .map(|component| component.as_os_str().to_str())
                .collect::<Option<Vec<_>>>()?
                .join("/");

            Some(if entry.file_type()?.is_dir() { path + "/" } else { path })
        })
        .take(limit)
        .collect()
}
