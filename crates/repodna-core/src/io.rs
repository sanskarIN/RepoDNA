//! Reading and writing artifacts safely.
//!
//! Writes are atomic: data goes to a temporary file in the destination directory, is
//! flushed to disk, and is then renamed over the destination. An interrupted export can
//! therefore never leave a truncated artifact behind.
//!
//! Reads check the schema version before deserializing. Artifacts with the same major
//! version are accepted (newer minor versions only add optional fields, which are ignored);
//! older major versions are upgraded through the registered migrations; newer major
//! versions are rejected with an actionable error.

use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::error::{CoreError, Result};
use crate::model::artifact::RepositoryDna;
use crate::model::metadata::{SCHEMA_MAJOR, SCHEMA_MINOR, SCHEMA_VERSION};

/// Largest artifact accepted by [`read_artifact`] (1 GiB), a guard against resource exhaustion.
pub const MAX_ARTIFACT_BYTES: u64 = 1024 * 1024 * 1024;

/// A migration upgrades a JSON document from one schema major version to the next.
type Migration = fn(&mut serde_json::Value) -> std::result::Result<(), String>;

/// Registered migrations, keyed by the major version they upgrade *from*.
///
/// Schema 1 is the first public schema, so the list is empty. When schema 2 is introduced,
/// a `(1, migrate_1_to_2)` entry keeps version-1 artifacts importable.
const MIGRATIONS: &[(u32, Migration)] = &[];

/// An artifact loaded from JSON, with compatibility notes.
#[derive(Debug, Clone)]
pub struct LoadedArtifact {
    /// The artifact, migrated to the current schema if necessary.
    pub artifact: RepositoryDna,
    /// Notes such as "written by a newer RepoDNA; unknown fields were ignored".
    pub warnings: Vec<String>,
}

/// Parses a schema version string such as `1.0` into `(major, minor)`.
pub fn parse_schema_version(version: &str) -> Option<(u32, u32)> {
    let mut parts = version.trim().split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().map_or(Some(0), |minor| minor.parse().ok())?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor))
}

/// Parses an artifact from JSON text.
pub fn parse_artifact(json: &str) -> Result<LoadedArtifact> {
    let mut value: serde_json::Value = serde_json::from_str(json)?;
    let object = value.as_object().ok_or_else(|| {
        CoreError::InvalidArtifact("the document is not a JSON object".to_owned())
    })?;
    let version = object
        .get("schemaVersion")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| {
            CoreError::InvalidArtifact(
                "missing schemaVersion; this does not look like a RepoDNA artifact".to_owned(),
            )
        })?
        .to_owned();
    let (mut major, minor) = parse_schema_version(&version).ok_or_else(|| {
        CoreError::InvalidArtifact(format!("malformed schemaVersion {version:?}"))
    })?;

    let mut warnings = Vec::new();
    if major > SCHEMA_MAJOR {
        return Err(CoreError::UnsupportedSchema {
            found: version,
            supported: SCHEMA_VERSION.to_owned(),
        });
    }
    while major < SCHEMA_MAJOR {
        let migration = MIGRATIONS
            .iter()
            .find(|(from, _)| *from == major)
            .map(|(_, migration)| *migration)
            .ok_or_else(|| CoreError::UnsupportedSchema {
                found: version.clone(),
                supported: SCHEMA_VERSION.to_owned(),
            })?;
        migration(&mut value).map_err(CoreError::InvalidArtifact)?;
        major += 1;
        warnings.push(format!(
            "Upgraded the artifact from schema {} to schema {major}.",
            major - 1
        ));
    }
    if major == SCHEMA_MAJOR && minor > SCHEMA_MINOR {
        warnings.push(format!(
            "The artifact uses schema {version}, newer than this build ({SCHEMA_VERSION}); fields this version does not understand were ignored."
        ));
    }
    let artifact: RepositoryDna = serde_json::from_value(value)?;
    Ok(LoadedArtifact { artifact, warnings })
}

/// Reads and parses an artifact file.
pub fn read_artifact(path: &Path) -> Result<LoadedArtifact> {
    let metadata = fs::metadata(path).map_err(|source| CoreError::io(path, source))?;
    if metadata.len() > MAX_ARTIFACT_BYTES {
        return Err(CoreError::InvalidArtifact(format!(
            "{} is larger than the {} MiB artifact limit",
            path.display(),
            MAX_ARTIFACT_BYTES / (1024 * 1024)
        )));
    }
    let text = fs::read_to_string(path).map_err(|source| CoreError::io(path, source))?;
    parse_artifact(&text)
}

/// Serializes an artifact to JSON.
pub fn to_json(artifact: &RepositoryDna, pretty: bool) -> Result<String> {
    Ok(if pretty {
        serde_json::to_string_pretty(artifact)?
    } else {
        serde_json::to_string(artifact)?
    })
}

/// Writes an artifact atomically without building a second complete JSON buffer.
pub fn write_artifact(path: &Path, artifact: &RepositoryDna, pretty: bool) -> Result<()> {
    write_atomic_with(path, |writer| {
        if pretty {
            serde_json::to_writer_pretty(&mut *writer, artifact)?;
        } else {
            serde_json::to_writer(&mut *writer, artifact)?;
        }
        writer.write_all(b"\n")
    })
}

/// Writes bytes to `path` atomically, creating parent directories as needed.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    write_atomic_with(path, |writer| writer.write_all(bytes))
}

struct StagingPath(PathBuf);

impl Drop for StagingPath {
    fn drop(&mut self) {
        if !self.0.as_os_str().is_empty() {
            let _ = fs::remove_file(&self.0);
        }
    }
}

fn create_staging(
    parent: &Path,
    dest: &Path,
    mut next_id: impl FnMut() -> u64,
) -> io::Result<(StagingPath, File)> {
    for _ in 0..128 {
        let name = format!(".repodna-write.{}.{}.tmp", std::process::id(), next_id());
        // Never open the final path early, even for a requested name in the
        // staging namespace (Windows filesystems are usually case-insensitive).
        if dest
            .file_name()
            .is_some_and(|dest| dest.eq_ignore_ascii_case(std::ffi::OsStr::new(&name)))
        {
            continue;
        }
        let path = parent.join(name);
        match File::create_new(&path) {
            Ok(file) => return Ok((StagingPath(path), file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not reserve an unused RepoDNA staging file",
    ))
}

/// Generates a file with a bounded buffer and publishes it only after the writer
/// succeeds and the file is flushed and synced. An error keeps the previous file.
pub fn write_atomic_with(
    path: &Path,
    write: impl FnOnce(&mut dyn Write) -> io::Result<()>,
) -> Result<()> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);

    let parent = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => std::env::current_dir().map_err(|source| CoreError::io(path, source))?,
    };
    fs::create_dir_all(&parent).map_err(|source| CoreError::io(&parent, source))?;

    let (mut temporary, file) =
        create_staging(&parent, path, || COUNTER.fetch_add(1, Ordering::Relaxed))
            .map_err(|source| CoreError::io(path, source))?;
    let result = (|| -> io::Result<()> {
        let mut writer = BufWriter::with_capacity(64 * 1024, file);
        write(&mut writer)?;
        writer.flush()?;
        writer.get_ref().sync_all()?;
        drop(writer);
        fs::rename(&temporary.0, path)?;
        // After publication the staging name is no longer ours.
        temporary.0.clear();
        Ok(())
    })();
    result.map_err(|source| CoreError::io(path, source))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::identity::RepositoryIdentity;
    use crate::model::metadata::AnalysisMetadata;

    fn artifact() -> RepositoryDna {
        RepositoryDna::new(
            RepositoryIdentity {
                name: "sample".into(),
                ..RepositoryIdentity::default()
            },
            AnalysisMetadata::default(),
        )
    }

    #[test]
    fn parses_schema_versions() {
        assert_eq!(parse_schema_version("1.0"), Some((1, 0)));
        assert_eq!(parse_schema_version("2"), Some((2, 0)));
        assert_eq!(parse_schema_version("1.x"), None);
        assert_eq!(parse_schema_version("1.0.0"), None);
    }

    #[test]
    fn round_trips_through_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("scan.repodna.json");
        write_artifact(&path, &artifact(), true).unwrap();
        let loaded = read_artifact(&path).unwrap();
        assert_eq!(loaded.artifact, artifact());
        assert!(loaded.warnings.is_empty());
        let leftovers: Vec<_> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(
            leftovers.len(),
            1,
            "no temporary files remain: {leftovers:?}"
        );
    }

    #[test]
    fn streamed_artifact_is_byte_identical_to_the_in_memory_encoder() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("out.json");
        let mut dna = artifact();
        dna.identity.name = "quote \" and newline \n and 界".into();
        for pretty in [true, false] {
            write_artifact(&path, &dna, pretty).unwrap();
            let expected = to_json(&dna, pretty).unwrap() + "\n";
            assert_eq!(fs::read(&path).unwrap(), expected.as_bytes());
        }
    }

    #[test]
    fn failed_stream_keeps_the_last_complete_file_and_cleans_its_stage() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("out");
        write_atomic(&path, b"previous complete output").unwrap();
        let error = write_atomic_with(&path, |writer| {
            writer.write_all(&vec![b'x'; 128 * 1024])?;
            Err(io::Error::other("simulated output failure"))
        })
        .unwrap_err();
        assert!(error.to_string().contains("simulated output failure"));
        assert_eq!(fs::read(&path).unwrap(), b"previous complete output");
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
        write_atomic(&path, b"successful retry").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"successful retry");
    }

    #[test]
    fn staging_ignores_a_previous_file_and_does_not_open_the_destination() {
        let directory = tempfile::tempdir().unwrap();
        let filename = |id| format!(".repodna-write.{}.{id}.tmp", std::process::id());
        let existing = directory.path().join(filename(1));
        fs::write(&existing, b"unrelated staging residue").unwrap();
        let destination = directory.path().join(filename(2));
        let mut ids = 1..;
        let (stage, mut file) =
            create_staging(directory.path(), &destination, || ids.next().unwrap()).unwrap();
        assert_eq!(stage.0, directory.path().join(filename(3)));
        file.write_all(b"owned staged bytes").unwrap();
        assert_eq!(fs::read(existing).unwrap(), b"unrelated staging residue");
        assert!(!destination.exists());
        drop(file);
        drop(stage);
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn staging_accepts_a_maximum_length_destination_name() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("r".repeat(255));
        write_atomic(&path, b"complete report").unwrap();
        assert_eq!(fs::read(path).unwrap(), b"complete report");
    }

    #[test]
    fn failed_rename_cleans_the_stage_without_touching_existing_directory() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("existing-directory");
        fs::create_dir(&path).unwrap();
        fs::write(path.join("mine"), b"untouched").unwrap();
        assert!(write_atomic(&path, b"failed replacement").is_err());
        assert_eq!(fs::read(path.join("mine")).unwrap(), b"untouched");
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
    }

    #[test]
    fn interrupted_stream_keeps_previous_output_and_can_retry() {
        let variable = "REPODNA_INTERRUPTED_ATOMIC_WRITE_CHILD";
        if let Some(path) = std::env::var_os(variable) {
            write_atomic_with(Path::new(&path), |writer| {
                writer.write_all(&vec![b'x'; 128 * 1024])?;
                writer.flush()?;
                // Simulate abruptly exiting after the stage has real bytes on
                // disk but before sync/rename; no Rust destructors run.
                std::process::exit(73);
            })
            .unwrap();
            unreachable!("test child must terminate before publication");
        }

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("out");
        write_atomic(&path, b"previous complete output").unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "io::tests::interrupted_stream_keeps_previous_output_and_can_retry",
            ])
            .env(variable, &path)
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(73));
        assert_eq!(fs::read(&path).unwrap(), b"previous complete output");
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 2);
        write_atomic(&path, b"successful retry").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"successful retry");
    }

    #[test]
    fn accepts_newer_minor_versions_with_a_warning() {
        let mut value = serde_json::to_value(artifact()).unwrap();
        value["schemaVersion"] = "1.7".into();
        value["someFutureSection"] = serde_json::json!({"added": true});
        let loaded = parse_artifact(&value.to_string()).unwrap();
        assert_eq!(loaded.warnings.len(), 1);
        assert!(loaded.warnings[0].contains("1.7"));
    }

    #[test]
    fn rejects_newer_major_versions() {
        let mut value = serde_json::to_value(artifact()).unwrap();
        value["schemaVersion"] = "2.0".into();
        let error = parse_artifact(&value.to_string()).unwrap_err();
        assert!(matches!(error, CoreError::UnsupportedSchema { .. }));
    }

    #[test]
    fn rejects_documents_that_are_not_artifacts() {
        assert!(matches!(
            parse_artifact("[1, 2, 3]").unwrap_err(),
            CoreError::InvalidArtifact(_)
        ));
        assert!(matches!(
            parse_artifact("{\"name\": \"x\"}").unwrap_err(),
            CoreError::InvalidArtifact(_)
        ));
        assert!(matches!(
            parse_artifact("not json").unwrap_err(),
            CoreError::Json(_)
        ));
    }

    #[test]
    fn older_majors_without_migrations_are_rejected() {
        let mut value = serde_json::to_value(artifact()).unwrap();
        value["schemaVersion"] = "0.9".into();
        assert!(matches!(
            parse_artifact(&value.to_string()).unwrap_err(),
            CoreError::UnsupportedSchema { .. }
        ));
    }

    #[test]
    fn atomic_writes_replace_existing_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("out.txt");
        write_atomic(&path, b"first").unwrap();
        write_atomic(&path, b"second").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "second");
    }
}
