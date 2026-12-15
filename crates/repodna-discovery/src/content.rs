//! Reading file contents safely.

use std::fs::{File, Metadata};
use std::io::{self, Read};
use std::path::Path;

use repodna_core::hash::{sha256, to_hex};

/// Number of leading bytes inspected for NUL bytes, matching Git's binary heuristic.
const BINARY_SNIFF_BYTES: usize = 8_000;

/// The content of a file that was read successfully.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileContent {
    /// Size in bytes.
    pub bytes: u64,
    /// `true` when the file contains NUL bytes in its first 8,000 bytes.
    pub binary: bool,
    /// Decoded text (invalid UTF-8 is replaced), absent for binary files.
    pub text: Option<String>,
    /// Full SHA-256 of the raw bytes.
    pub sha256: [u8; 32],
}

impl FileContent {
    /// First 16 hexadecimal characters of the SHA-256 digest, as stored in artifacts.
    pub fn short_hash(&self) -> String {
        to_hex(&self.sha256[..8])
    }

    /// Full hexadecimal SHA-256 digest, used as a cache key.
    pub fn hash_hex(&self) -> String {
        to_hex(&self.sha256)
    }

    /// The first line of the text, if any (for shebang detection).
    pub fn first_line(&self) -> Option<&str> {
        self.text.as_deref().and_then(|text| text.lines().next())
    }
}

/// Outcome of attempting to read a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadOutcome {
    /// The file was read.
    Content(FileContent),
    /// The file exceeds the size limit and was not read.
    TooLarge {
        /// Size in bytes.
        bytes: u64,
    },
    /// The file could not be read or changed while being read.
    Unreadable(String),
}

/// Returns `true` when `bytes` look binary (contain a NUL byte near the start).
pub fn looks_binary(bytes: &[u8]) -> bool {
    bytes[..bytes.len().min(BINARY_SNIFF_BYTES)].contains(&0)
}

/// Reads a file of at most `max_bytes` bytes, or reports that its observed
/// content was incomplete. A regular-file check precedes opening; this is a
/// best-effort consistency check, not an operating-system snapshot.
pub fn read_file(path: &Path, max_bytes: u64) -> ReadOutcome {
    read_file_with(path, max_bytes, |reader, buffer| {
        reader.read_to_end(buffer).map(|_| ())
    })
}

fn same_file_observation(before: &Metadata, after: &Metadata) -> bool {
    after.is_file()
        && before.len() == after.len()
        && before.modified().ok() == after.modified().ok()
        && same_file_identity(before, after)
}

#[cfg(unix)]
fn same_file_identity(before: &Metadata, after: &Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    (
        before.dev(),
        before.ino(),
        before.ctime(),
        before.ctime_nsec(),
    ) == (after.dev(), after.ino(), after.ctime(), after.ctime_nsec())
}

#[cfg(not(unix))]
fn same_file_identity(_: &Metadata, _: &Metadata) -> bool {
    true
}

fn read_file_with(
    path: &Path,
    max_bytes: u64,
    transfer: impl FnOnce(&mut dyn Read, &mut Vec<u8>) -> io::Result<()>,
) -> ReadOutcome {
    let before = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) => return ReadOutcome::Unreadable(error.to_string()),
    };
    if !before.is_file() {
        return ReadOutcome::Unreadable("not a regular file".to_owned());
    }
    if before.len() > max_bytes {
        return ReadOutcome::TooLarge {
            bytes: before.len(),
        };
    }
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) => return ReadOutcome::Unreadable(error.to_string()),
    };
    // The one-byte probe detects growth beyond the observed size without
    // reading up to the full configured cap. No retries or second file-sized
    // allocations are needed to reject incomplete input.
    let mut buffer = Vec::with_capacity(usize::try_from(before.len()).unwrap_or(0));
    let mut bounded = (&file).take(before.len().saturating_add(1));
    if let Err(error) = transfer(&mut bounded, &mut buffer) {
        return ReadOutcome::Unreadable(error.to_string());
    }
    let after = match file.metadata() {
        Ok(metadata) => metadata,
        Err(error) => return ReadOutcome::Unreadable(error.to_string()),
    };
    if buffer.len() as u64 != before.len() || !same_file_observation(&before, &after) {
        return ReadOutcome::Unreadable("file changed or ended early while being read".to_owned());
    }
    ReadOutcome::Content(content_from_owned_bytes(buffer))
}

// Reuse the read allocation for valid UTF-8 text. Hash before stripping the BOM
// or replacing any invalid UTF-8, since the cache key is for the original bytes.
fn content_from_owned_bytes(mut buffer: Vec<u8>) -> FileContent {
    let bytes = buffer.len() as u64;
    let binary = looks_binary(&buffer);
    let sha256 = sha256(&buffer);
    let text = if binary {
        None
    } else {
        if buffer.starts_with(&[0xef, 0xbb, 0xbf]) {
            buffer.drain(..3);
        }
        Some(match String::from_utf8(buffer) {
            Ok(text) => text,
            Err(error) => String::from_utf8_lossy(error.as_bytes()).into_owned(),
        })
    };
    FileContent {
        bytes,
        binary,
        text,
        sha256,
    }
}

/// Builds [`FileContent`] from raw bytes.
pub fn content_from_bytes(bytes: &[u8]) -> FileContent {
    let binary = looks_binary(bytes);
    let text = if binary {
        None
    } else {
        let without_bom = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
        Some(String::from_utf8_lossy(without_bom).into_owned())
    };
    FileContent {
        bytes: bytes.len() as u64,
        binary,
        text,
        sha256: sha256(bytes),
    }
}

/// Header phrases that mark a file as machine-generated. Matched case-insensitively
/// within the first lines of a file.
const GENERATED_MARKERS: &[&str] = &[
    "@generated",
    "do not edit",
    "code generated",
    "auto-generated",
    "autogenerated",
    "automatically generated",
    "this file is generated",
    "this file was generated",
    "generated by the protocol buffer compiler",
];

/// Returns `true` when the text carries a generated-code header or looks minified.
///
/// Checks the first five lines for conventional markers (such as Go's
/// `// Code generated … DO NOT EDIT.`), and treats JavaScript or CSS with an extremely
/// long line as minified output.
pub fn looks_generated(text: &str, language: Option<&str>) -> bool {
    let header: String = text
        .lines()
        .take(5)
        .collect::<Vec<_>>()
        .join("\n")
        .to_ascii_lowercase();
    if GENERATED_MARKERS
        .iter()
        .any(|marker| header.contains(marker))
    {
        return true;
    }
    if matches!(language, Some("javascript" | "css" | "scss" | "less")) {
        return text.lines().take(50).any(|line| line.len() > 3_000);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_binary_content() {
        assert!(looks_binary(b"\x89PNG\r\n\x1a\n\0\0"));
        assert!(!looks_binary(b"plain text\n"));
        let content = content_from_bytes(b"abc\0def");
        assert!(content.binary);
        assert!(content.text.is_none());
    }

    #[test]
    fn decodes_text_and_strips_the_bom() {
        let content = content_from_bytes(b"\xef\xbb\xbf#!/bin/sh\necho hi\n");
        assert_eq!(content.first_line(), Some("#!/bin/sh"));
        assert_eq!(content.bytes, 21);
        assert_eq!(content.short_hash().len(), 16);
        assert_eq!(content.hash_hex().len(), 64);
        let lossy = content_from_bytes(b"caf\xe9\n");
        assert!(lossy.text.unwrap().starts_with("caf"));
    }

    #[test]
    fn valid_text_reuses_the_owned_buffer() {
        for input in [&b"simple text"[..], b"\xef\xbb\xbfstripped text"] {
            let owned = input.to_vec();
            let original_pointer = owned.as_ptr();
            let result = content_from_owned_bytes(owned);
            assert_eq!(result, content_from_bytes(input));
            let text = result.text.unwrap();
            assert_eq!(text.as_ptr(), original_pointer);
        }
    }

    #[test]
    fn disk_reader_matches_raw_content_and_accepts_maximum_limit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sample");
        for input in [
            &b""[..],
            b"ordinary text\n",
            b"\xef\xbb\xbf#!/bin/sh\r\n",
            b"caf\xe9\n",
            b"abc\0def",
        ] {
            std::fs::write(&path, input).unwrap();
            assert_eq!(
                read_file(&path, u64::MAX),
                ReadOutcome::Content(content_from_bytes(input)),
            );
        }
    }

    #[test]
    fn rejects_short_reads_and_observed_changes_before_hashing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("source.rs");
        std::fs::write(&path, b"fn stable() {}\n").unwrap();
        let short = read_file_with(&path, 1024, |reader, buffer| {
            reader.take(3).read_to_end(buffer).map(|_| ())
        });
        assert!(matches!(short, ReadOutcome::Unreadable(_)));

        let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
        let new = old + std::time::Duration::from_secs(120);
        let handle = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        handle.set_modified(old).unwrap();
        let same_length_change = read_file_with(&path, 1024, |reader, buffer| {
            reader.read_to_end(buffer)?;
            handle.set_modified(new)
        });
        assert!(matches!(same_length_change, ReadOutcome::Unreadable(_)));

        // A complete, now stable read is still accepted after either rejection.
        assert_eq!(
            read_file(&path, 1024),
            ReadOutcome::Content(content_from_bytes(b"fn stable() {}\n"))
        );
    }

    #[test]
    fn rejects_growth_using_only_the_observed_size_plus_one_byte() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("growth.rs");
        std::fs::write(&path, b"abcd").unwrap();
        let outcome = read_file_with(&path, 5, |reader, buffer| {
            let mut append = std::fs::OpenOptions::new().append(true).open(&path)?;
            std::io::Write::write_all(&mut append, b"efghijkl")?;
            reader.read_to_end(buffer)?;
            assert_eq!(buffer.len(), 5);
            Ok(())
        });
        assert!(matches!(outcome, ReadOutcome::Unreadable(_)));
        assert_eq!(read_file(&path, 5), ReadOutcome::TooLarge { bytes: 12 });
    }

    #[test]
    fn reads_files_within_limits() {
        let dir = tempfile::tempdir().unwrap();
        let small = dir.path().join("small.txt");
        std::fs::write(&small, "hello").unwrap();
        match read_file(&small, 1024) {
            ReadOutcome::Content(content) => assert_eq!(content.text.as_deref(), Some("hello")),
            other => panic!("unexpected {other:?}"),
        }
        assert_eq!(read_file(&small, 3), ReadOutcome::TooLarge { bytes: 5 });
        assert!(matches!(
            read_file(&dir.path().join("missing"), 10),
            ReadOutcome::Unreadable(_)
        ));
        assert!(matches!(
            read_file(dir.path(), 10),
            ReadOutcome::Unreadable(_)
        ));
    }

    #[cfg(unix)]
    #[test]
    fn does_not_follow_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target.txt");
        std::fs::write(&target, "secret").unwrap();
        let link = dir.path().join("link.txt");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(matches!(read_file(&link, 1024), ReadOutcome::Unreadable(_)));
    }

    #[test]
    fn recognizes_generated_headers_and_minified_code() {
        assert!(looks_generated(
            "// Code generated by protoc-gen-go. DO NOT EDIT.\npackage api\n",
            Some("go")
        ));
        assert!(looks_generated("/* @generated */\n", Some("javascript")));
        assert!(looks_generated(&"a".repeat(4_000), Some("javascript")));
        assert!(!looks_generated(&"a".repeat(4_000), Some("rust")));
        assert!(!looks_generated("fn main() {}\n", Some("rust")));
        let late = format!("{}// Code generated\n", "x\n".repeat(10));
        assert!(
            !looks_generated(&late, Some("go")),
            "only the header is checked"
        );
    }
}
