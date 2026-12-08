//! The archive of the files of an export, written in the exports folder: zip, tar, gzip, or the file as it is.

use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};

use flate2::write::GzEncoder;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::ai::tools::english::message;
use crate::exports::Compression;

/// Write the archive of the files in the folder and give its path. Its name is the base name with the extension of the
/// archive, followed by a number when an archive of that name exists already.
pub(super) fn archive(
    files: &[PathBuf],
    directory: &Path,
    base_name: &str,
    compression: Compression,
) -> Result<PathBuf, String> {
    let failed = |path: &Path, error: io::Error| {
        message(
            "exports.errors.archive_create_because",
            &[("path", &path.display().to_string()), ("error", &error.to_string())],
        )
    };

    fs::create_dir_all(directory).map_err(|error| failed(directory, error))?;

    let path = free_path(directory, base_name, &extension(files, compression));
    let written = match (compression, files) {
        (Compression::None, [file]) => fs::copy(file, &path).map(|_| ()),
        (Compression::Gzip, [file]) => gzip(file, &path),
        (Compression::Gzip, _) => create(&path)
            .and_then(|file| tar(files, GzEncoder::new(file, flate2::Compression::default())))
            .and_then(|encoder| encoder.finish()?.flush()),
        (Compression::Tar, _) => create(&path)
            .and_then(|file| tar(files, file))
            .and_then(|mut file| file.flush()),
        (Compression::Zip | Compression::None, _) => zip(files, &path),
    };

    match written {
        Ok(()) => Ok(path),
        Err(error) => {
            let _ = fs::remove_file(&path);

            Err(failed(&path, error))
        }
    }
}

/// The extension of the archive: that of the single file it holds when it isn't an archive of several files.
fn extension(files: &[PathBuf], compression: Compression) -> String {
    let single = match files {
        [file] => file
            .extension()
            .map(|extension| extension.to_string_lossy().into_owned()),
        _ => None,
    };

    match (compression, single) {
        (Compression::Tar, _) => "tar".to_owned(),
        (Compression::Gzip, Some(extension)) => format!("{extension}.gz"),
        (Compression::Gzip, None) => "tar.gz".to_owned(),
        (Compression::None, Some(extension)) => extension,
        (Compression::Zip | Compression::None, _) => "zip".to_owned(),
    }
}

/// A path of the folder no file has yet.
fn free_path(directory: &Path, base_name: &str, extension: &str) -> PathBuf {
    let mut path = directory.join(format!("{base_name}.{extension}"));
    let mut suffix = 2;

    while path.exists() {
        path = directory.join(format!("{base_name}_{suffix}.{extension}"));
        suffix += 1;
    }

    path
}

fn create(path: &Path) -> io::Result<BufWriter<File>> {
    File::create(path).map(BufWriter::new)
}

fn name_of(file: &Path) -> String {
    file.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

fn zip(files: &[PathBuf], path: &Path) -> io::Result<()> {
    let mut archive = ZipWriter::new(create(path)?);

    for file in files {
        let options = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            .large_file(fs::metadata(file)?.len() >= u64::from(u32::MAX));

        archive.start_file(name_of(file), options).map_err(io::Error::other)?;
        io::copy(&mut File::open(file)?, &mut archive)?;
    }

    archive.finish().map_err(io::Error::other)?.flush()
}

fn tar<W: Write>(files: &[PathBuf], writer: W) -> io::Result<W> {
    let mut archive = tar::Builder::new(writer);

    for file in files {
        archive.append_path_with_name(file, name_of(file))?;
    }

    archive.into_inner()
}

fn gzip(file: &Path, path: &Path) -> io::Result<()> {
    let mut encoder = GzEncoder::new(create(path)?, flate2::Compression::default());

    io::copy(&mut File::open(file)?, &mut encoder)?;
    encoder.finish()?.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_extension_follows_the_compression_and_the_files() {
        let one = [PathBuf::from("shop.sql")];
        let several = [PathBuf::from("schema.sql"), PathBuf::from("users.csv")];

        assert_eq!(extension(&one, Compression::Zip), "zip");
        assert_eq!(extension(&one, Compression::Gzip), "sql.gz");
        assert_eq!(extension(&several, Compression::Gzip), "tar.gz");
        assert_eq!(extension(&one, Compression::None), "sql");
        assert_eq!(extension(&several, Compression::None), "zip");
        assert_eq!(extension(&several, Compression::Tar), "tar");
    }
}
