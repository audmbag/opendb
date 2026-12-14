//! An imported file read as it is unpacked, `.gz` or a `.zip` holding the file, a piece after the other: its size never
//! weighs on the memory of the server.

use std::fs::File;
use std::io::{self, BufRead, BufReader, Read};
use std::path::Path;

use flate2::read::MultiGzDecoder;
use serde_json::json;

use super::message;

/// The bytes an imported file may hold once unpacked: past them, a small archive filled with the same byte would keep
/// the import running for hours.
pub const MAX_UNPACKED: u64 = 4 * 1024 * 1024 * 1024;

/// The bytes of text handed at once.
const PIECE: u64 = 1024 * 1024;

const BYTE_ORDER_MARK: &[u8] = b"\xEF\xBB\xBF";

/// Read the file through `read`, unpacked, without the byte order mark that would stick to the first statement or the
/// first column name. `name` is the name the file had on the computer of the user, which tells how it is packed, and
/// `extension` the extension of the file looked for in a zip archive. Each error of the reader given to `read` is
/// already the `{key, params}` to show.
///
/// # Errors
///
/// When the file can't be unpacked, holds no such file, or unpacks past [`MAX_UNPACKED`], as a `{key, params}`; or the
/// error of `read`.
pub fn with_reader<T>(
    path: &Path,
    name: &str,
    extension: &str,
    read: impl FnOnce(&mut dyn Read) -> Result<T, String>,
) -> Result<T, String> {
    with_reader_up_to(path, name, extension, MAX_UNPACKED, read)
}

fn with_reader_up_to<T>(
    path: &Path,
    name: &str,
    extension: &str,
    limit: u64,
    read: impl FnOnce(&mut dyn Read) -> Result<T, String>,
) -> Result<T, String> {
    let lower = name.to_lowercase();
    let unreadable = message("imports.errors.unreadable", json!({ "file": name }));
    let too_large = message(
        "imports.errors.too_large",
        json!({ "file": name, "size": limit / (1024 * 1024 * 1024) }),
    );
    let file = File::open(path).map_err(|_| unreadable.clone())?;

    if lower.ends_with(".zip") {
        let zip_unreadable = message("imports.errors.zip_unreadable", json!({}));
        let mut archive = zip::ZipArchive::new(file).map_err(|_| zip_unreadable.clone())?;
        let suffix = format!(".{extension}");
        let index = (0..archive.len())
            .find(|index| {
                archive.by_index(*index).is_ok_and(|entry| {
                    entry.is_file() && entry.name().is_ok_and(|name| name.to_lowercase().ends_with(&suffix))
                })
            })
            .ok_or_else(|| message("imports.errors.no_file", json!({ "extension": extension })))?;
        let entry = archive.by_index(index).map_err(|_| zip_unreadable.clone())?;

        return unpacked(entry, limit, zip_unreadable, too_large, read);
    }

    if lower.ends_with(".gz") {
        return unpacked(MultiGzDecoder::new(file), limit, unreadable, too_large, read);
    }

    unpacked(file, limit, unreadable, too_large, read)
}

fn unpacked<T>(
    inner: impl Read,
    limit: u64,
    unreadable: String,
    too_large: String,
    read: impl FnOnce(&mut dyn Read) -> Result<T, String>,
) -> Result<T, String> {
    let mut reader = BufReader::new(Unpacked {
        inner,
        read: 0,
        limit,
        unreadable,
        too_large,
    });

    if reader
        .fill_buf()
        .map_err(|error| error.to_string())?
        .starts_with(BYTE_ORDER_MARK)
    {
        reader.consume(BYTE_ORDER_MARK.len());
    }

    read(&mut reader)
}

/// The text of the file, handed to `each` a piece after the other, until it returns false.
///
/// # Errors
///
/// Those of [`with_reader`], and when the file isn't text in UTF-8.
pub fn read_text(path: &Path, name: &str, extension: &str, each: impl FnMut(String) -> bool) -> Result<(), String> {
    with_reader(path, name, extension, |reader| pieces(reader, name, each))
}

fn pieces(reader: &mut dyn Read, name: &str, mut each: impl FnMut(String) -> bool) -> Result<(), String> {
    let not_utf8 = || message("imports.errors.not_utf8", json!({ "file": name }));
    let mut pending: Vec<u8> = Vec::new();

    loop {
        let count = Read::take(&mut *reader, PIECE)
            .read_to_end(&mut pending)
            .map_err(|error| error.to_string())?;

        if count == 0 {
            break;
        }

        // A character cut at the end of the piece waits for the next one.
        let valid = match std::str::from_utf8(&pending) {
            Ok(_) => pending.len(),
            Err(error) if error.error_len().is_none() => error.valid_up_to(),
            Err(_) => return Err(not_utf8()),
        };
        let rest = pending.split_off(valid);
        let text = String::from_utf8(std::mem::replace(&mut pending, rest)).map_err(|_| not_utf8())?;

        if !text.is_empty() && !each(text) {
            return Ok(());
        }
    }

    match pending.is_empty() {
        true => Ok(()),
        false => Err(not_utf8()),
    }
}

/// A file as it is unpacked, refused past its limit. Its errors are the `{key, params}` to show.
struct Unpacked<R> {
    inner: R,
    read: u64,
    limit: u64,
    unreadable: String,
    too_large: String,
}

impl<R: Read> Read for Unpacked<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let count = self
            .inner
            .read(buffer)
            .map_err(|_| io::Error::other(self.unreadable.clone()))?;

        self.read += count as u64;

        if self.read > self.limit {
            return Err(io::Error::other(self.too_large.clone()));
        }

        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use flate2::Compression;
    use flate2::write::GzEncoder;

    use super::*;

    /// The whole text of the file, as its pieces give it.
    fn read(path: &Path, name: &str, extension: &str) -> Result<String, String> {
        let mut text = String::new();

        read_text(path, name, extension, |piece| {
            text.push_str(&piece);

            true
        })
        .map(|()| text)
    }

    #[test]
    fn a_file_is_read_plain_gzipped_or_from_a_zip_archive() {
        let directory = folder();
        let plain = directory.join("plain");
        let gzipped = directory.join("gzipped");
        let archived = directory.join("archived");

        std::fs::write(&plain, "\u{FEFF}select 1;").expect("written");

        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());

        encoder.write_all(b"select 2;").expect("compressed");
        std::fs::write(&gzipped, encoder.finish().expect("compressed")).expect("written");

        let mut archive = zip::ZipWriter::new(File::create(&archived).expect("created"));

        archive
            .start_file("readme.txt", zip::write::SimpleFileOptions::default())
            .expect("started");
        archive.write_all(b"not this one").expect("written");
        archive
            .start_file("dump/Dump.SQL", zip::write::SimpleFileOptions::default())
            .expect("started");
        archive.write_all(b"select 3;").expect("written");
        archive.finish().expect("finished");

        assert_eq!(read(&plain, "dump.sql", "sql").as_deref(), Ok("select 1;"));
        assert_eq!(read(&gzipped, "dump.sql.GZ", "sql").as_deref(), Ok("select 2;"));
        assert_eq!(read(&archived, "dump.zip", "sql").as_deref(), Ok("select 3;"));
        assert!(read(&archived, "dump.zip", "csv").is_err_and(|error| error.contains("imports.errors.no_file")));
        assert!(read(&plain, "dump.gz", "sql").is_err_and(|error| error.contains("imports.errors.unreadable")));

        std::fs::remove_dir_all(directory).expect("removed");
    }

    #[test]
    fn a_file_not_in_utf8_is_refused() {
        let directory = folder();
        let latin = directory.join("latin");

        std::fs::write(&latin, b"nom\nh\xe9l\xe8ne\n").expect("written");

        assert!(read(&latin, "names.csv", "csv").is_err_and(|error| error.contains("imports.errors.not_utf8")));

        std::fs::remove_dir_all(directory).expect("removed");
    }

    #[test]
    fn a_file_unpacking_past_the_limit_is_refused() {
        let directory = folder();
        let gzipped = directory.join("gzipped");
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());

        encoder.write_all(&[b'a'; 4096]).expect("compressed");
        std::fs::write(&gzipped, encoder.finish().expect("compressed")).expect("written");

        let read_up_to = |limit| {
            with_reader_up_to(&gzipped, "bomb.sql.gz", "sql", limit, |reader| {
                pieces(reader, "bomb.sql.gz", |_| true)
            })
        };

        assert!(read_up_to(4096).is_ok());
        assert!(read_up_to(4095).is_err_and(|error| error.contains("imports.errors.too_large")));

        std::fs::remove_dir_all(directory).expect("removed");
    }

    #[test]
    fn a_character_cut_between_two_pieces_is_kept_whole() {
        let directory = folder();
        let text = directory.join("text");
        let content = format!("{}é", "a".repeat(PIECE as usize - 1));

        std::fs::write(&text, &content).expect("written");

        assert_eq!(read(&text, "long.sql", "sql"), Ok(content));

        std::fs::remove_dir_all(directory).expect("removed");
    }

    fn folder() -> std::path::PathBuf {
        let directory = std::env::temp_dir().join(format!("opendb-import-{}", laravel::str::ulid()));

        std::fs::create_dir_all(&directory).expect("created");

        directory
    }
}
