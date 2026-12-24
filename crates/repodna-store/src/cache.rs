//! The per-file analysis cache.
//!
//! Entries are compressed JSON keyed by [`repodna_engine::scan::cache_key`]. Cache problems
//! never fail an analysis: an unreadable entry is treated as a miss, and a failed write only
//! means the file is analyzed again next time. When the cache grows beyond its limit, the
//! least recently used entries are evicted.

use std::collections::HashSet;
use std::io::Write;

use flate2::write::DeflateEncoder;
use flate2::{Compression, Decompress, FlushDecompress, Status};
use repodna_core::time::Timestamp;
use repodna_engine::AnalysisCache;
use repodna_parser::FileAnalysis;
use rusqlite::{OptionalExtension, TransactionBehavior, params};

use crate::{Store, StoreError};

/// Kind recorded for per-file analysis entries.
const FILE_ANALYSIS: &str = "file-analysis";

/// Default size limit of the cache (compressed bytes).
pub const DEFAULT_CACHE_LIMIT: u64 = 256 * 1024 * 1024;

/// Largest decompressed entry accepted, a guard against corrupted data.
const MAX_ENTRY_BYTES: u64 = 64 * 1024 * 1024;

/// Size of the cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CacheStats {
    /// Entries stored.
    pub entries: u64,
    /// Compressed bytes stored.
    pub bytes: u64,
}

fn encode(analysis: &FileAnalysis) -> Option<Vec<u8>> {
    let json = serde_json::to_vec(analysis).ok()?;
    let mut encoder = DeflateEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(&json).ok()?;
    encoder.finish().ok()
}

fn inflate_bounded(bytes: &[u8], limit: u64) -> Option<Vec<u8>> {
    let mut decoder = Decompress::new(false);
    let mut decoded = Vec::new();
    let mut buffer = [0u8; 8192];
    loop {
        let before_in = decoder.total_in();
        let before_out = decoder.total_out();
        let offset = usize::try_from(before_in).ok()?;
        let status = decoder
            .decompress(bytes.get(offset..)?, &mut buffer, FlushDecompress::None)
            .ok()?;
        let after_in = decoder.total_in();
        let after_out = decoder.total_out();
        if after_out > limit {
            return None;
        }
        let produced = usize::try_from(after_out.checked_sub(before_out)?).ok()?;
        decoded.extend_from_slice(buffer.get(..produced)?);
        if status == Status::StreamEnd {
            // Accept only a single, complete raw DEFLATE stream.
            return (usize::try_from(after_in).ok()? == bytes.len()).then_some(decoded);
        }
        if before_in == after_in && before_out == after_out {
            return None;
        }
    }
}

fn decode(bytes: &[u8]) -> Option<FileAnalysis> {
    serde_json::from_slice(&inflate_bounded(bytes, MAX_ENTRY_BYTES)?).ok()
}

/// Encode only the last successfully encodable entry for each key in one batch.
/// This preserves the former last-write result without repeatedly compressing
/// and replacing duplicate entries from the same lexically ordered file chunk.
fn encode_entries<'a>(entries: &'a [(String, &FileAnalysis)]) -> Vec<(&'a str, Vec<u8>)> {
    let mut seen = HashSet::new();
    let mut encoded = Vec::new();
    for (key, analysis) in entries.iter().rev() {
        if !seen.contains(key.as_str())
            && let Some(bytes) = encode(analysis)
        {
            seen.insert(key.as_str());
            encoded.push((key.as_str(), bytes));
        }
    }
    encoded.reverse();
    encoded
}

impl Store {
    /// Size of the per-file analysis cache.
    pub fn cache_stats(&self) -> Result<CacheStats, StoreError> {
        let connection = self.lock();
        let (entries, bytes): (i64, i64) = connection.query_row(
            "SELECT COUNT(*), COALESCE(SUM(length(value)), 0) FROM cache_entries",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        Ok(CacheStats {
            entries: u64::try_from(entries).unwrap_or(0),
            bytes: u64::try_from(bytes).unwrap_or(0),
        })
    }

    /// Removes every cache entry and returns what was removed. Scans and artifacts are kept.
    pub fn clear_cache(&self) -> Result<CacheStats, StoreError> {
        let stats = self.cache_stats()?;
        let connection = self.lock();
        connection.execute("DELETE FROM cache_entries", [])?;
        // Return the freed pages to the file system.
        connection.execute_batch("VACUUM")?;
        Ok(stats)
    }

    /// Evicts the least recently used entries until the cache is within `limit` bytes.
    /// Returns the number of entries evicted.
    pub fn evict_cache(&self, limit: u64) -> Result<u64, StoreError> {
        let mut connection = self.lock();
        // Acquire the write reservation before observing size or LRU order,
        // so another Store cannot change either between selection and deletion.
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let bytes: i64 = transaction.query_row(
            "SELECT COALESCE(SUM(length(value)), 0) FROM cache_entries",
            [],
            |row| row.get(0),
        )?;
        let excess = u64::try_from(bytes).unwrap_or(0).saturating_sub(limit);
        if excess == 0 {
            transaction.commit()?;
            return Ok(0);
        }

        let pivot = {
            let mut statement = transaction.prepare(
                "SELECT last_used_at, created_at, key, length(value)
                 FROM cache_entries ORDER BY last_used_at, created_at, key COLLATE BINARY",
            )?;
            let mut rows = statement.query([])?;
            let mut freed = 0u64;
            let mut pivot = None;
            while freed < excess {
                let Some(row) = rows.next()? else {
                    break;
                };
                freed += u64::try_from(row.get::<_, i64>(3)?).unwrap_or(0);
                if freed >= excess {
                    pivot = Some((
                        row.get::<_, i64>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, String>(2)?,
                    ));
                }
            }
            pivot
        };
        let removed = if let Some((used, created, key)) = pivot {
            transaction.execute(
                "DELETE FROM cache_entries
                 WHERE (last_used_at, created_at, key COLLATE BINARY) <= (?1, ?2, ?3)",
                params![used, created, key],
            )?
        } else {
            0
        };
        transaction.commit()?;
        Ok(removed as u64)
    }

    fn touch_used(&self) -> Result<(), StoreError> {
        let keys = std::mem::take(
            &mut *self
                .touched
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        if keys.is_empty() {
            return Ok(());
        }
        let now = Timestamp::now().unix();
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        {
            let mut update =
                transaction.prepare("UPDATE cache_entries SET last_used_at = ?1 WHERE key = ?2")?;
            for key in &keys {
                update.execute(params![now, key])?;
            }
        }
        transaction.commit()?;
        Ok(())
    }

    fn store_entries(&self, entries: &[(String, &FileAnalysis)]) -> Result<(), StoreError> {
        let encoded = encode_entries(entries);
        if encoded.is_empty() {
            return Ok(());
        }
        let now = Timestamp::now().unix();
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        {
            let mut insert = transaction.prepare(
                "INSERT OR REPLACE INTO cache_entries (key, kind, value, bytes, created_at, last_used_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
            )?;
            for (key, bytes) in &encoded {
                insert.execute(params![
                    key,
                    FILE_ANALYSIS,
                    bytes,
                    i64::try_from(bytes.len()).unwrap_or(i64::MAX),
                    now
                ])?;
            }
        }
        transaction.commit()?;
        Ok(())
    }
}

impl AnalysisCache for Store {
    fn get(&self, key: &str) -> Option<FileAnalysis> {
        let bytes: Vec<u8> = self
            .lock()
            .query_row(
                "SELECT value FROM cache_entries WHERE key = ?1 AND kind = ?2",
                params![key, FILE_ANALYSIS],
                |row| row.get(0),
            )
            .optional()
            .ok()??;
        let analysis = decode(&bytes)?;
        self.touched
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(key.to_owned());
        Some(analysis)
    }

    fn put(&self, entries: &[(String, &FileAnalysis)]) {
        // A failed write only means the files are analyzed again next time.
        let _ = self.store_entries(entries);
    }

    fn finish(&self) {
        let _ = self.touch_used();
        let _ = self.evict_cache(self.cache_limit);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::StorePaths;
    use repodna_parser::{LanguageRegistry, analyze_source};

    fn analysis(text: &str) -> FileAnalysis {
        let spec = LanguageRegistry::builtin().get("rust").unwrap();
        analyze_source(spec, text)
    }

    #[test]
    fn stores_and_returns_analyses() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(StorePaths::new(dir.path())).unwrap();
        let a = analysis("use std::fmt;\npub fn a() { if x { } }\n");
        assert!(store.get("k1").is_none());
        store.put(&[("k1".to_owned(), &a)]);
        assert_eq!(store.get("k1"), Some(a));
        store.finish();
        let stats = store.cache_stats().unwrap();
        assert_eq!(stats.entries, 1);
        assert!(stats.bytes > 0);
        assert_eq!(store.clear_cache().unwrap().entries, 1);
        assert_eq!(store.cache_stats().unwrap(), CacheStats::default());
    }

    #[test]
    fn duplicate_cache_batch_keys_are_encoded_once_with_last_write_semantics() {
        let first = analysis("pub fn one() {}");
        let second = analysis("pub fn two() { if true {} }");
        let entries = [
            ("shared".to_owned(), &first),
            ("other".to_owned(), &first),
            ("shared".to_owned(), &second),
        ];
        let encoded = encode_entries(&entries);
        assert_eq!(encoded.len(), 2);
        assert_eq!(encoded[0].0, "other");
        assert_eq!(encoded[1].0, "shared");
        assert_eq!(decode(&encoded[1].1), Some(second));
        assert!(encode_entries(&[]).is_empty());
    }

    #[test]
    fn treats_corrupt_entries_as_misses() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(StorePaths::new(dir.path())).unwrap();
        store
            .lock()
            .execute(
                "INSERT INTO cache_entries (key, kind, value, bytes, created_at, last_used_at) VALUES ('bad', ?1, x'00ff', 2, 0, 0)",
                [FILE_ANALYSIS],
            )
            .unwrap();
        assert!(store.get("bad").is_none());
    }

    #[test]
    fn evicts_least_recently_used_entries() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(StorePaths::new(dir.path())).unwrap();
        let a = analysis("pub fn a() {}\n");
        let entries: Vec<(String, &FileAnalysis)> = (0..5).map(|i| (format!("k{i}"), &a)).collect();
        store.put(&entries);
        {
            let connection = store.lock();
            for i in 0..5 {
                connection
                    .execute(
                        "UPDATE cache_entries SET last_used_at = ?1 WHERE key = ?2",
                        params![i, format!("k{i}")],
                    )
                    .unwrap();
            }
        }
        let one = store.cache_stats().unwrap().bytes / 5;
        assert_eq!(store.evict_cache(one * 2).unwrap(), 3);
        let remaining: Vec<String> = store
            .lock()
            .prepare("SELECT key FROM cache_entries ORDER BY key")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(remaining, vec!["k3", "k4"]);
        assert_eq!(store.evict_cache(u64::MAX).unwrap(), 0);
        assert_eq!(store.evict_cache(0).unwrap(), 2);
        assert_eq!(store.cache_stats().unwrap().entries, 0);
    }

    #[test]
    fn bounded_deflate_requires_complete_single_stream() {
        let data = b"0123456789";
        let mut encoder = DeflateEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(data).unwrap();
        let encoded = encoder.finish().unwrap();

        assert_eq!(
            inflate_bounded(&encoded, 10).as_deref(),
            Some(data.as_slice())
        );
        assert!(inflate_bounded(&encoded, 9).is_none());
        for end in 0..encoded.len() {
            assert!(
                inflate_bounded(&encoded[..end], 10).is_none(),
                "prefix {end}"
            );
        }
        let mut trailing = encoded;
        trailing.push(0);
        assert!(inflate_bounded(&trailing, 10).is_none());
    }

    #[test]
    fn eviction_uses_actual_bytes_and_deterministic_ties() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(StorePaths::new(dir.path())).unwrap();
        {
            let connection = store.lock();
            for (key, stored_size, created, used) in [
                ("z", 400, 0, 1),
                ("b", 0, 0, 0),
                ("a", 400, 0, 0),
                ("A", 0, 1, 0),
            ] {
                connection
                    .execute(
                        "INSERT INTO cache_entries
                         (key, kind, value, bytes, created_at, last_used_at)
                         VALUES (?1, ?2, x'000102', ?3, ?4, ?5)",
                        params![key, FILE_ANALYSIS, stored_size, created, used],
                    )
                    .unwrap();
            }
        }
        assert_eq!(store.cache_stats().unwrap().bytes, 12);
        assert_eq!(store.evict_cache(6).unwrap(), 2);
        let remaining: Vec<String> = store
            .lock()
            .prepare("SELECT key FROM cache_entries ORDER BY key COLLATE BINARY")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(remaining, vec!["A", "z"]);
        assert_eq!(store.cache_stats().unwrap().bytes, 6);
        assert_eq!(store.evict_cache(6).unwrap(), 0);
    }

    #[test]
    fn speeds_up_a_second_analysis() {
        use repodna_core::cancel::CancellationToken;
        use repodna_core::config::{Config, Stage, StageSet};
        use repodna_engine::Progress;
        use repodna_engine::scan::{ScanOptions, scan_files};

        let repo = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(repo.path().join("src")).unwrap();
        std::fs::write(repo.path().join("src/lib.rs"), "pub fn a() {}\n").unwrap();
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(StorePaths::new(dir.path())).unwrap();
        let config = Config::default();
        let options = ScanOptions {
            config: &config,
            stages: StageSet::of(&Stage::ALL),
            registry: LanguageRegistry::builtin(),
            progress: &Progress::default(),
            cache: Some(&store),
        };
        let cancel = CancellationToken::new();
        let first = scan_files(repo.path(), &options, &cancel).unwrap();
        let second = scan_files(repo.path(), &options, &cancel).unwrap();
        assert_eq!(first.cache_misses, 1);
        assert_eq!(second.cache_hits, 1);
        assert_eq!(first.files[0].analysis, second.files[0].analysis);
    }
}
