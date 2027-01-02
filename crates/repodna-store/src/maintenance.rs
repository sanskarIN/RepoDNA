//! Inspecting, checking, repairing, and resetting the store.
//!
//! Nothing here touches analyzed repositories. Repair never deletes a damaged database: it
//! is renamed next to the original and a new index is built from the stored artifacts.
//! Cache reset removes only the SQLite database and its sidecars. Stored
//! analysis artifacts remain recoverable through repair; configuration is kept.

use std::collections::HashSet;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use flate2::read::DeflateDecoder;
use repodna_core::io::read_artifact;
use repodna_core::time::Timestamp;
use repodna_parser::FileAnalysis;
use rusqlite::params;

use crate::cache::CacheStats;
use crate::store::{REPOSITORY_FILE, checked_artifact_name, parse_kind};
use crate::{RepositoryLocation, Store, StoreError, StorePaths};

/// What the store holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreStats {
    /// The storage directory.
    pub home: PathBuf,
    /// Size of the database files (including the write-ahead log).
    pub database_bytes: u64,
    /// Stored artifact files.
    pub artifacts: u64,
    /// Size of the stored artifacts.
    pub artifact_bytes: u64,
    /// Repositories indexed.
    pub repositories: u64,
    /// Scans indexed.
    pub scans: u64,
    /// The per-file analysis cache.
    pub cache: CacheStats,
}

/// Integrity summary of the per-file analysis cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CacheHealth {
    /// Total cached per-file analysis entries inspected.
    pub entries: u64,
    /// Entries whose compressed payload could not be decoded as a valid file analysis.
    pub corrupt_entries: u64,
    /// Compressed bytes occupied by corrupt entries.
    pub corrupt_bytes: u64,
}

/// Largest decompressed per-file cache entry accepted during verification.
const MAX_CACHE_ENTRY_BYTES: u64 = 64 * 1024 * 1024;

/// Kind recorded for per-file analysis entries in `cache_entries`.
const CACHE_FILE_ANALYSIS_KIND: &str = "file-analysis";

fn cache_entry_is_valid(bytes: &[u8]) -> bool {
    let mut json = Vec::new();
    if DeflateDecoder::new(bytes)
        .take(MAX_CACHE_ENTRY_BYTES + 1)
        .read_to_end(&mut json)
        .is_err()
    {
        return false;
    }
    if json.len() as u64 > MAX_CACHE_ENTRY_BYTES {
        return false;
    }
    serde_json::from_slice::<FileAnalysis>(&json).is_ok()
}

/// Outcome of [`repair`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepairReport {
    /// Where a damaged database was moved, if one was found.
    pub moved_database: Option<PathBuf>,
    /// Artifacts indexed.
    pub indexed: usize,
    /// Artifacts that could not be read.
    pub skipped: Vec<String>,
    /// Corrupt per-file cache entries removed during repair.
    pub purged_cache_entries: u64,
}

/// Outcome of [`reset`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ResetReport {
    /// Database files and SQLite sidecars removed, not stored analysis artifacts.
    pub removed: Vec<PathBuf>,
}

fn database_files(paths: &StorePaths) -> Vec<PathBuf> {
    let database = paths.database();
    let mut files = vec![database.clone()];
    for suffix in ["-wal", "-shm"] {
        let mut name = database.clone().into_os_string();
        name.push(suffix);
        files.push(PathBuf::from(name));
    }
    files
}

fn file_size(path: &Path) -> u64 {
    fs::metadata(path).map_or(0, |metadata| metadata.len())
}

/// Stored artifact files as `(repository directory, relative artifact path)`.
fn artifact_files(paths: &StorePaths) -> Vec<(PathBuf, String)> {
    let mut files = Vec::new();
    let Ok(repositories) = fs::read_dir(paths.artifacts()) else {
        return files;
    };
    for repository in repositories.flatten() {
        let directory = repository.path();
        if !repository.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let Ok(entries) = fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if entry.file_type().is_ok_and(|kind| kind.is_file())
                && name.ends_with(".json")
                && name != REPOSITORY_FILE
                && !name.starts_with('.')
            {
                let relative = format!(
                    "artifacts/{}/{name}",
                    repository.file_name().to_string_lossy()
                );
                files.push((directory.clone(), relative));
            }
        }
    }
    files.sort_by(|a, b| a.1.cmp(&b.1));
    files
}

fn read_location(directory: &Path) -> Option<(RepositoryLocation, String)> {
    let descriptor = directory.join(REPOSITORY_FILE);
    if !fs::symlink_metadata(&descriptor)
        .ok()?
        .file_type()
        .is_file()
    {
        return None;
    }
    let text = fs::read_to_string(descriptor).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    let location = RepositoryLocation {
        kind: parse_kind(value.get("kind")?.as_str()?),
        location: value.get("location")?.as_str()?.to_owned(),
    };
    let name = value.get("name")?.as_str()?.to_owned();
    Some((location, name))
}

impl Store {
    /// Summarizes what the store holds.
    pub fn stats(&self) -> Result<StoreStats, StoreError> {
        let (repositories, scans): (i64, i64) = self.lock().query_row(
            "SELECT (SELECT COUNT(*) FROM repositories), (SELECT COUNT(*) FROM scans)",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let artifacts = artifact_files(&self.paths);
        Ok(StoreStats {
            home: self.paths.home().to_path_buf(),
            database_bytes: database_files(&self.paths)
                .iter()
                .map(|path| file_size(path))
                .sum(),
            artifacts: artifacts.len() as u64,
            artifact_bytes: artifacts
                .iter()
                .map(|(_, relative)| file_size(&self.paths.home().join(relative)))
                .sum(),
            repositories: u64::try_from(repositories).unwrap_or(0),
            scans: u64::try_from(scans).unwrap_or(0),
            cache: self.cache_stats()?,
        })
    }

    /// Count saved analysis JSON artifacts that are not present in the SQLite index.
    ///
    /// After `repodna cache reset`, this may be nonzero even when the store
    /// reports zero indexed scans. Do not use the index alone to claim that
    /// all saved analyses have been deleted. A repair can re-index valid files.
    /// This method never reads or changes the artifact contents.
    pub fn unindexed_artifact_count(&self) -> Result<usize, StoreError> {
        let indexed: HashSet<String> = {
            let connection = self.lock();
            let mut statement = connection.prepare("SELECT artifact FROM scans")?;
            statement
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<Result<_, _>>()?
        };
        Ok(artifact_files(&self.paths)
            .iter()
            .filter(|(_, relative)| !indexed.contains(relative))
            .count())
    }

    /// Lists problems: database integrity errors, scans whose artifact is missing, and
    /// stored artifacts that are not indexed. An empty list means the store is healthy.
    pub fn check(&self) -> Result<Vec<String>, StoreError> {
        let mut problems = Vec::new();
        let indexed: Vec<(String, String, String)> = {
            let connection = self.lock();
            let mut integrity = connection.prepare("PRAGMA integrity_check")?;
            for row in integrity.query_map([], |row| row.get::<_, String>(0))? {
                let row = row?;
                if row != "ok" {
                    problems.push(format!("Database integrity: {row}"));
                }
            }
            let mut scans =
                connection.prepare("SELECT id, repository_id, artifact FROM scans ORDER BY id")?;
            scans
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
                .collect::<Result<_, _>>()?
        };
        for (id, repository, artifact) in &indexed {
            if checked_artifact_name(repository, id).as_ref().ok() != Some(artifact) {
                problems.push(format!(
                    "The artifact path of scan {id} does not match its identity."
                ));
                continue;
            }
            if !self.paths.home().join(artifact).is_file() {
                problems.push(format!(
                    "The artifact of scan {id} is missing ({artifact})."
                ));
            }
        }
        let known: HashSet<&str> = indexed
            .iter()
            .map(|(_, _, artifact)| artifact.as_str())
            .collect();
        let unindexed = artifact_files(&self.paths)
            .iter()
            .filter(|(_, relative)| !known.contains(relative.as_str()))
            .count();
        if unindexed > 0 {
            problems.push(format!(
                "{unindexed} stored artifacts are not indexed; `repodna cache repair` indexes them."
            ));
        }
        let cache_health = self.verify_cache()?;
        if cache_health.corrupt_entries > 0 {
            problems.push(format!(
                "{} corrupt per-file cache {} ({} bytes); `repodna cache repair` removes them.",
                cache_health.corrupt_entries,
                if cache_health.corrupt_entries == 1 {
                    "entry"
                } else {
                    "entries"
                },
                cache_health.corrupt_bytes
            ));
        }
        Ok(problems)
    }

    /// Verifies that every stored per-file analysis cache entry decompresses and parses cleanly.
    ///
    /// This method is read-only and never modifies the database.
    pub fn verify_cache(&self) -> Result<CacheHealth, StoreError> {
        let connection = self.lock();
        let mut statement = connection
            .prepare("SELECT value, bytes FROM cache_entries WHERE kind = ?1 ORDER BY key")?;
        let mut rows = statement.query([CACHE_FILE_ANALYSIS_KIND])?;
        let mut health = CacheHealth::default();
        while let Some(row) = rows.next()? {
            health.entries += 1;
            let value: Vec<u8> = row.get(0)?;
            let bytes = u64::try_from(row.get::<_, i64>(1)?).unwrap_or(0);
            if !cache_entry_is_valid(&value) {
                health.corrupt_entries += 1;
                health.corrupt_bytes = health.corrupt_bytes.saturating_add(bytes);
            }
        }
        Ok(health)
    }

    /// Removes unreadable or corrupt per-file analysis cache entries without disturbing valid
    /// cache rows or stored scan artifacts. Returns the number of entries removed.
    pub fn purge_corrupt_cache(&self) -> Result<u64, StoreError> {
        let mut connection = self.lock();
        let corrupt_keys: Vec<String> = {
            let mut statement = connection
                .prepare("SELECT key, value FROM cache_entries WHERE kind = ?1 ORDER BY key")?;
            let mut rows = statement.query([CACHE_FILE_ANALYSIS_KIND])?;
            let mut keys = Vec::new();
            while let Some(row) = rows.next()? {
                let key: String = row.get(0)?;
                let value: Vec<u8> = row.get(1)?;
                if !cache_entry_is_valid(&value) {
                    keys.push(key);
                }
            }
            keys
        };
        if corrupt_keys.is_empty() {
            return Ok(0);
        }
        let transaction = connection.transaction()?;
        let mut removed = 0u64;
        {
            let mut delete =
                transaction.prepare("DELETE FROM cache_entries WHERE key = ?1 AND kind = ?2")?;
            for key in &corrupt_keys {
                removed += delete.execute(params![key, CACHE_FILE_ANALYSIS_KIND])? as u64;
            }
        }
        transaction.commit()?;
        Ok(removed)
    }

    /// Indexes every stored artifact again. Returns the number indexed and the artifacts
    /// that could not be read.
    pub fn rebuild_index(&self) -> Result<(usize, Vec<String>), StoreError> {
        let mut indexed = 0;
        let mut skipped = Vec::new();
        for (directory, relative) in artifact_files(&self.paths) {
            let Some((location, _name)) = read_location(&directory) else {
                skipped.push(relative);
                continue;
            };
            match read_artifact(&self.paths.home().join(&relative)) {
                Ok(loaded) => {
                    let scan_id = Path::new(&relative)
                        .file_stem()
                        .map(|stem| stem.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    let scan_id = if loaded.artifact.analysis_metadata.id.is_empty() {
                        scan_id
                    } else {
                        loaded.artifact.analysis_metadata.id.clone()
                    };
                    if checked_artifact_name(&location.id(), &scan_id)
                        .as_ref()
                        .ok()
                        != Some(&relative)
                    {
                        skipped.push(relative);
                        continue;
                    }
                    match self.index(&loaded.artifact, &location, relative.clone(), scan_id) {
                        Ok(_) => indexed += 1,
                        Err(StoreError::Invalid(_)) => skipped.push(relative),
                        Err(error) => return Err(error),
                    }
                }
                Err(_) => skipped.push(relative),
            }
        }
        Ok((indexed, skipped))
    }
}

/// Repairs the store: a database that cannot be opened or fails its integrity check is
/// moved aside (never deleted), and the index is rebuilt from the stored artifacts.
pub fn repair(paths: &StorePaths) -> Result<RepairReport, StoreError> {
    let database = paths.database();
    let mut moved_database = None;
    if database.exists() {
        let healthy = match Store::open(paths.clone()) {
            Ok(store) => store.check().is_ok_and(|problems| {
                !problems
                    .iter()
                    .any(|problem| problem.starts_with("Database integrity"))
            }),
            Err(StoreError::NewerSchema { found, supported }) => {
                return Err(StoreError::NewerSchema { found, supported });
            }
            Err(_) => false,
        };
        if !healthy {
            let stamp = Timestamp::now().unix();
            for file in database_files(paths) {
                if file.exists() {
                    let mut target = file.clone().into_os_string();
                    target.push(format!(".damaged-{stamp}"));
                    let target = PathBuf::from(target);
                    fs::rename(&file, &target).map_err(|source| StoreError::io(&file, source))?;
                    if file == database {
                        moved_database = Some(target);
                    }
                }
            }
        }
    }
    let store = Store::open(paths.clone())?;
    let purged_cache_entries = store.purge_corrupt_cache()?;
    let (indexed, skipped) = store.rebuild_index()?;
    Ok(RepairReport {
        moved_database,
        indexed,
        skipped,
        purged_cache_entries,
    })
}

/// Removes the SQLite index and per-file analysis cache without deleting
/// stored analysis artifacts or the user's configuration.
///
/// A follow-up [`repair`] can rebuild the index from the preserved artifacts.
/// Callers must close any open database connections before resetting; SQLite
/// connections left open may recreate the journal files during later writes.
pub fn reset(paths: &StorePaths) -> Result<ResetReport, StoreError> {
    let mut report = ResetReport::default();
    for file in database_files(paths) {
        if file.exists() {
            fs::remove_file(&file).map_err(|source| StoreError::io(&file, source))?;
            report.removed.push(file);
        }
    }
    // The cache lives in SQLite, but saved analysis JSON documents do not.
    // Never conflate a cache reset with permanent deletion of user analyses.
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::tests::artifact;
    use repodna_core::model::metadata::InputKind;

    fn location() -> RepositoryLocation {
        RepositoryLocation {
            kind: InputKind::GitRepository,
            location: "/work/widget".into(),
        }
    }

    #[test]
    fn reports_statistics_and_health() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(StorePaths::new(dir.path())).unwrap();
        store
            .record(&artifact("aaaa1111", 1, &["a.rs"]), &location())
            .unwrap();
        let stats = store.stats().unwrap();
        assert_eq!(
            (stats.repositories, stats.scans, stats.artifacts),
            (1, 1, 1)
        );
        assert!(stats.database_bytes > 0);
        assert!(stats.artifact_bytes > 0);
        assert!(store.check().unwrap().is_empty());

        let scan = store.scan("aaaa1111").unwrap().unwrap();
        fs::remove_file(store.artifact_path(&scan)).unwrap();
        let problems = store.check().unwrap();
        assert_eq!(problems.len(), 1);
        assert!(problems[0].contains("missing"));
    }

    #[test]
    fn repair_skips_mismatched_artifact_identity_and_continues() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(StorePaths::new(dir.path())).unwrap();
        let scan = store
            .record(&artifact("valid-id", 1, &[]), &location())
            .unwrap();
        let path = store.artifact_path(&scan);
        fs::copy(&path, path.with_file_name("wrong-id.json")).unwrap();
        let report = store.rebuild_index().unwrap();
        assert_eq!(report.0, 1);
        assert_eq!(report.1.len(), 1);
        assert!(report.1[0].ends_with("/wrong-id.json"));
        assert!(path.with_file_name("wrong-id.json").is_file());
        assert_eq!(store.scans(&location().id(), 10).unwrap().len(), 1);
    }

    #[test]
    fn repairs_a_damaged_database_from_the_artifacts() {
        let dir = tempfile::tempdir().unwrap();
        let paths = StorePaths::new(dir.path());
        {
            let store = Store::open(paths.clone()).unwrap();
            store
                .record(&artifact("aaaa1111", 1, &["a.rs"]), &location())
                .unwrap();
            store
                .record(&artifact("bbbb2222", 2, &[]), &location())
                .unwrap();
        }
        for file in database_files(&paths) {
            let _ = fs::remove_file(file);
        }
        fs::write(paths.database(), b"this is not a database").unwrap();
        assert!(Store::open(paths.clone()).is_err());

        let report = repair(&paths).unwrap();
        let moved = report.moved_database.unwrap();
        assert_eq!(fs::read(&moved).unwrap(), b"this is not a database");
        assert_eq!(report.indexed, 2);
        assert!(report.skipped.is_empty());

        let store = Store::open(paths.clone()).unwrap();
        let repositories = store.repositories().unwrap();
        assert_eq!(repositories.len(), 1);
        assert_eq!(repositories[0].location, "/work/widget");
        assert_eq!(repositories[0].name, "widget");
        assert_eq!(store.scans(&location().id(), 10).unwrap().len(), 2);
        assert!(store.check().unwrap().is_empty());
        assert_eq!(store.unindexed_artifact_count().unwrap(), 0);

        // A healthy database is kept and simply re-indexed.
        drop(store);
        let again = repair(&paths).unwrap();
        assert!(again.moved_database.is_none());
        assert_eq!(again.indexed, 2);
    }

    #[test]
    fn reset_preserves_saved_analyses_and_configuration_for_repair() {
        let dir = tempfile::tempdir().unwrap();
        let paths = StorePaths::new(dir.path());
        let config = dir.path().join("config.toml");
        fs::write(&config, "[analysis]\n").unwrap();
        let unrelated = dir.path().join("user-owned.txt");
        fs::write(&unrelated, b"must stay").unwrap();
        let (artifact_file, original) = {
            let store = Store::open(paths.clone()).unwrap();
            let scan = store
                .record(&artifact("aaaa1111", 1, &["a.rs"]), &location())
                .unwrap();
            let filename = store.artifact_path(&scan);
            let contents = fs::read(&filename).unwrap();
            assert!(!contents.is_empty());
            (filename, contents)
        };
        let repository_descriptor = artifact_file.parent().unwrap().join(REPOSITORY_FILE);
        assert!(repository_descriptor.is_file());

        let report = reset(&paths).unwrap();
        assert!(report.removed.contains(&paths.database()));
        assert!(!report.removed.contains(&paths.artifacts()));
        assert!(!paths.database().exists());
        assert!(paths.artifacts().is_dir());
        assert_eq!(fs::read(&artifact_file).unwrap(), original);
        assert!(repository_descriptor.is_file());
        assert_eq!(fs::read_to_string(&config).unwrap(), "[analysis]\n");
        assert_eq!(fs::read(&unrelated).unwrap(), b"must stay");

        let store = Store::open(paths.clone()).unwrap();
        assert!(store.repositories().unwrap().is_empty());
        assert_eq!(store.unindexed_artifact_count().unwrap(), 1);
        assert!(
            store
                .check()
                .unwrap()
                .iter()
                .any(|problem| { problem.contains("stored artifacts are not indexed") })
        );
        drop(store);
        let repaired = repair(&paths).unwrap();
        assert_eq!(repaired.indexed, 1);
        assert!(repaired.skipped.is_empty());
        let store = Store::open(paths).unwrap();
        assert_eq!(store.repositories().unwrap().len(), 1);
        assert_eq!(store.scans(&location().id(), 10).unwrap().len(), 1);
        assert!(store.check().unwrap().is_empty());
    }

    #[test]
    fn verifies_and_repairs_corrupt_cache_entries_without_touching_valid_rows() {
        use repodna_engine::AnalysisCache;

        let dir = tempfile::tempdir().unwrap();
        let paths = StorePaths::new(dir.path());
        {
            let store = Store::open(paths.clone()).unwrap();
            let spec = repodna_parser::LanguageRegistry::builtin()
                .get("rust")
                .unwrap();
            let valid = repodna_parser::analyze_source(spec, "pub fn ok() {}\n");
            store.put(&[("valid-key".to_owned(), &valid)]);
            store.finish();
            store
                .lock()
                .execute(
                    "INSERT INTO cache_entries (key, kind, value, bytes, created_at, last_used_at)
                     VALUES (?1, ?2, ?3, ?4, 1, 1)",
                    params![
                        "corrupt-key",
                        CACHE_FILE_ANALYSIS_KIND,
                        b"not-deflate".as_slice(),
                        11i64
                    ],
                )
                .unwrap();

            let health = store.verify_cache().unwrap();
            assert_eq!(
                health,
                CacheHealth {
                    entries: 2,
                    corrupt_entries: 1,
                    corrupt_bytes: 11,
                }
            );
            let problems = store.check().unwrap();
            assert!(
                problems
                    .iter()
                    .any(|p| p.contains("1 corrupt per-file cache entry")),
                "expected corrupt cache warning in {problems:?}"
            );
        }

        let report = repair(&paths).unwrap();
        assert!(report.moved_database.is_none());
        assert_eq!(report.purged_cache_entries, 1);

        let store = Store::open(paths.clone()).unwrap();
        assert_eq!(
            store.verify_cache().unwrap(),
            CacheHealth {
                entries: 1,
                corrupt_entries: 0,
                corrupt_bytes: 0,
            }
        );
        assert!(store.check().unwrap().is_empty());
        assert!(store.get("valid-key").is_some());
        assert!(store.get("corrupt-key").is_none());
    }
}
