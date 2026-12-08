//! The attachments of a mail: files of the exports folder of the user, 20 MB at most together.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use laravel::time::Timestamp;
use laravel::time::tz::TimeZone;
use serde::Serialize;

use crate::exports::Destination;
use crate::mail::MailError;

/// The most bytes the attachments of a mail may weigh together.
pub const MAX_TOTAL_BYTES: u64 = 20 * 1024 * 1024;

/// An attachment as the form of the mail shows it. A file that can't be attached says why.
#[derive(Debug, PartialEq, Serialize)]
pub struct DescribedFile {
    pub path: String,
    pub name: String,
    pub extension: String,
    pub size: Option<u64>,
    pub modified_at: Option<String>,
    /// The `{key, params}` of the refusal, translated by the page.
    pub error: Option<String>,
}

/// The files of the attachments, each once, if all of them are files of the exports folder and not too heavy.
pub async fn resolve(exports: &Destination, paths: &[String]) -> Result<Vec<PathBuf>, MailError> {
    let mut files: Vec<PathBuf> = Vec::new();

    for path in paths {
        let file = exports.locate(path).ok_or_else(|| refusal(exports, path))?;

        if !files.contains(&file) {
            files.push(file);
        }
    }

    let total: u64 = files
        .iter()
        .filter_map(|file| file.metadata().ok())
        .map(|metadata| metadata.len())
        .sum();

    if total > MAX_TOTAL_BYTES {
        return Err(MailError::new(
            "attachments",
            "mail.errors.attachments_too_large",
            &[("size", (MAX_TOTAL_BYTES / 1024 / 1024).to_string())],
        ));
    }

    Ok(files)
}

/// Each attachment as the form shows it, without refusing any: a file that can't be attached carries the reason.
pub fn describe(exports: &Destination, paths: &[String]) -> Vec<DescribedFile> {
    let mut seen: Vec<&String> = Vec::new();

    paths
        .iter()
        .filter(|path| {
            let new = !seen.contains(path);
            seen.push(path);

            new
        })
        .map(|path| {
            let metadata = exports.locate(path).and_then(|file| file.metadata().ok());

            DescribedFile {
                path: path.clone(),
                name: file_name(path).to_owned(),
                extension: extension(path),
                size: metadata.as_ref().map(std::fs::Metadata::len),
                modified_at: metadata
                    .as_ref()
                    .and_then(|metadata| metadata.modified().ok())
                    .and_then(atom),
                error: metadata.is_none().then(|| refusal(exports, path).translatable()),
            }
        })
        .collect()
}

/// The type of the attachment, read from its name.
pub fn content_type(name: &str) -> &'static str {
    match extension(name).rsplit('.').next().unwrap_or_default() {
        "zip" => "application/zip",
        "gz" => "application/gzip",
        "tar" => "application/x-tar",
        "csv" => "text/csv",
        "sql" => "application/sql",
        "json" => "application/json",
        _ => "application/octet-stream",
    }
}

fn refusal(exports: &Destination, path: &str) -> MailError {
    MailError::new(
        "attachments",
        "mail.errors.attachment_refused",
        &[("path", path.to_owned()), ("directory", exports.relative().to_owned())],
    )
}

fn file_name(path: &str) -> &str {
    Path::new(path)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(path)
}

/// The whole extension of the file, keeping the double extensions of the archives (`sql.gz`, `tar.gz`).
fn extension(path: &str) -> String {
    let name = file_name(path).to_lowercase();

    for double in ["sql.gz", "csv.gz", "tar.gz"] {
        if name.ends_with(&format!(".{double}")) {
            return double.to_owned();
        }
    }

    Path::new(&name)
        .extension()
        .map(|extension| extension.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn atom(time: SystemTime) -> Option<String> {
    let moment = Timestamp::try_from(time).ok()?;

    Some(
        moment
            .to_zoned_datetime(TimeZone::UTC)
            .strftime("%Y-%m-%dT%H:%M:%S%:z")
            .to_string(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_double_extensions_of_the_archives_are_kept() {
        assert_eq!(extension(".opendb/users/1/exports/shop.tar.gz"), "tar.gz");
        assert_eq!(extension("shop.sql.gz"), "sql.gz");
        assert_eq!(extension("shop.ZIP"), "zip");
        assert_eq!(extension("README"), "");
        assert_eq!(content_type("shop.tar.gz"), "application/gzip");
    }
}
