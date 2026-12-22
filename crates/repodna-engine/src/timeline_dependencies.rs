//! Bounded, offline comparisons of declared dependency evidence at Git revisions.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use repodna_core::cancel::CancellationToken;
use repodna_core::model::dependencies::{ManifestKind, ParseStatus};
use repodna_core::model::insights::DependencyChange;
use repodna_dependencies::providers::find_provider;
use repodna_dependencies::{DependencyFile, analyze_with_declarations, builtin_providers};
use repodna_evolution::recent::{Declaration, diff_dependencies};
use repodna_git::{BlobLimits, GitError, GitRunner, TreeEntry, read_blobs};

const MAX_MANIFESTS: usize = 128;
const MAX_MANIFEST_BYTES: u64 = 512 * 1024;
const MAX_SNAPSHOT_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
struct ManifestIdentity {
    path: String,
    object: String,
    bytes: u64,
    mode: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Inventory {
    selected: Vec<ManifestIdentity>,
    candidates: usize,
    skipped: usize,
}

impl Inventory {
    fn from_tree(tree: &[TreeEntry], cancel: &CancellationToken) -> Result<Self, GitError> {
        let providers = builtin_providers();
        let mut manifests = BTreeMap::new();
        let mut candidates = 0usize;
        let mut skipped = 0usize;
        for entry in tree {
            cancel.check().map_err(|_| GitError::Cancelled)?;
            if !find_provider(&providers, &entry.path)
                .is_some_and(|(_, matched)| matched.kind == ManifestKind::Manifest)
            {
                continue;
            }
            candidates += 1;
            if entry.path.contains(['\n', '\r', '\u{fffd}'])
                || !matches!(entry.mode.as_str(), "100644" | "100755")
                || entry.size > MAX_MANIFEST_BYTES
            {
                skipped += 1;
                continue;
            }
            // Retain only the first bounded paths, even if a repository supplies
            // thousands of manifest-shaped files or the tree order is unusual.
            manifests.insert(entry.path.as_str(), entry);
            if manifests.len() > MAX_MANIFESTS {
                manifests.pop_last();
                skipped += 1;
            }
        }
        let mut bytes = 0u64;
        let mut selected = Vec::with_capacity(manifests.len());
        for entry in manifests.into_values() {
            if entry.size > MAX_SNAPSHOT_BYTES - bytes {
                skipped += 1;
                continue;
            }
            bytes += entry.size;
            selected.push(ManifestIdentity {
                path: entry.path.clone(),
                object: entry.object.clone(),
                bytes: entry.size,
                mode: entry.mode.clone(),
            });
        }
        // A lossy or duplicate tree path is never evidence of absence.
        skipped = skipped.max(candidates.saturating_sub(selected.len()));
        Ok(Self {
            selected,
            candidates,
            skipped,
        })
    }
}

#[derive(Debug, Default)]
pub(super) struct ManifestCache {
    last: Option<(Inventory, Arc<ManifestObservation>)>,
}

#[derive(Debug)]
pub(super) struct ManifestObservation {
    direct: Option<u32>,
    declarations: Vec<Declaration>,
    identities: BTreeMap<String, (String, String)>,
    skipped: usize,
    unparsed: usize,
}

impl ManifestObservation {
    pub(super) fn direct_count(&self) -> Option<u32> {
        self.direct
    }

    pub(super) fn notes(&self) -> Option<String> {
        (self.direct.is_none()).then(|| {
            format!(
                "{} excluded by source/type or read limits; {} missing or not fully parsed",
                self.skipped, self.unparsed
            )
        })
    }
}

impl ManifestCache {
    pub(super) fn observe(
        &mut self,
        git: &GitRunner,
        repo: &Path,
        revision: &str,
        tree: &[TreeEntry],
        cancel: &CancellationToken,
    ) -> Result<Arc<ManifestObservation>, GitError> {
        let plan = Inventory::from_tree(tree, cancel)?;
        self.observe_with(plan, |paths| {
            read_blobs(
                git,
                repo,
                revision,
                paths,
                BlobLimits {
                    max_blob_bytes: MAX_MANIFEST_BYTES,
                    max_total_bytes: MAX_SNAPSHOT_BYTES,
                },
                cancel,
            )
        })
    }

    fn observe_with(
        &mut self,
        plan: Inventory,
        read: impl FnOnce(&[String]) -> Result<Vec<(String, Vec<u8>)>, GitError>,
    ) -> Result<Arc<ManifestObservation>, GitError> {
        if let Some((previous, report)) = &self.last
            && *previous == plan
        {
            return Ok(Arc::clone(report));
        }
        let paths: Vec<_> = plan.selected.iter().map(|i| i.path.clone()).collect();
        let blobs: BTreeMap<_, _> = if paths.is_empty() {
            BTreeMap::new()
        } else {
            read(&paths)?.into_iter().collect()
        };
        let files: Vec<_> = plan
            .selected
            .iter()
            .filter_map(|entry| {
                let content = blobs.get(&entry.path)?;
                (content.len() as u64 == entry.bytes)
                    .then(|| std::str::from_utf8(content).ok())
                    .flatten()
                    .map(|content| DependencyFile {
                        path: &entry.path,
                        content,
                    })
            })
            .collect();
        let (analysis, raw_declarations) = analyze_with_declarations(&files);
        let report = analysis.report;
        let unresolved: BTreeSet<_> = raw_declarations
            .iter()
            .filter(|d| d.source == "inherited")
            .map(|d| d.manifest.as_str())
            .collect();
        let complete = report
            .manifests
            .iter()
            .filter(|m| m.kind == ManifestKind::Manifest && m.status == ParseStatus::Parsed)
            .map(|m| m.path.as_str())
            .collect::<BTreeSet<_>>();
        let unparsed = plan
            .selected
            .iter()
            .filter(|i| !complete.contains(i.path.as_str()) || unresolved.contains(i.path.as_str()))
            .count();
        let direct = (plan.skipped == 0 && unparsed == 0)
            .then(|| u32::try_from(report.direct_count).unwrap_or(u32::MAX));
        let declarations = raw_declarations
            .into_iter()
            .filter(|dep| !dep.internal)
            .map(|dep| Declaration {
                ecosystem: dep.ecosystem,
                manifest: dep.manifest,
                name: dep.name,
                requirement: dep.requirement,
            })
            .collect();
        let identities = plan
            .selected
            .iter()
            .map(|i| (i.path.clone(), (i.object.clone(), i.mode.clone())))
            .collect();
        let observation = Arc::new(ManifestObservation {
            direct,
            declarations,
            identities,
            skipped: plan.skipped,
            unparsed,
        });
        if observation.direct_count().is_some() {
            self.last = Some((plan, Arc::clone(&observation)));
        }
        Ok(observation)
    }
}

type ModeAndObject = (String, String);

fn unmatched<'a>(
    source: &'a BTreeMap<String, ModeAndObject>,
    other: &BTreeMap<String, ModeAndObject>,
) -> BTreeMap<&'a ModeAndObject, Vec<&'a str>> {
    let mut found = BTreeMap::<_, Vec<_>>::new();
    for (path, identity) in source {
        if !other.contains_key(path) {
            found.entry(identity).or_default().push(path.as_str());
        }
    }
    found
}

/// Suppresses path-only movement of an exactly identical unique manifest.
/// This is evidence of identical bytes at a new path, not proof of author intent.
fn exact_moves<'a>(
    before: &'a BTreeMap<String, ModeAndObject>,
    after: &'a BTreeMap<String, ModeAndObject>,
) -> BTreeMap<&'a str, &'a str> {
    let removed = unmatched(before, after);
    let added = unmatched(after, before);
    removed
        .iter()
        .filter_map(|(id, paths)| {
            let destinations = added.get(id)?;
            if before
                .values()
                .filter(|value| *value == *id)
                .take(2)
                .count()
                != 1
                || after.values().filter(|value| *value == *id).take(2).count() != 1
            {
                return None;
            }
            match (paths.as_slice(), destinations.as_slice()) {
                ([old], [new]) => Some((*old, *new)),
                _ => None,
            }
        })
        .collect()
}

/// A partial side is not evidence that any package was absent.
pub(super) fn compare(
    before: &ManifestObservation,
    after: &ManifestObservation,
) -> Option<Vec<DependencyChange>> {
    before.direct_count()?;
    after.direct_count()?;
    let moves = exact_moves(&before.identities, &after.identities);
    if moves.is_empty() {
        return Some(diff_dependencies(&before.declarations, &after.declarations));
    }
    let mut prior = before.declarations.clone();
    for row in &mut prior {
        if let Some(path) = moves.get(row.manifest.as_str()) {
            row.manifest = (*path).to_owned();
        }
    }
    Some(diff_dependencies(&prior, &after.declarations))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &str, object: &str, bytes: usize) -> TreeEntry {
        TreeEntry {
            path: path.to_owned(),
            object: object.to_owned(),
            size: bytes as u64,
            mode: "100644".to_owned(),
        }
    }

    #[test]
    fn cache_uses_same_manifest_identity_even_when_other_files_change() {
        let content = br#"{"name":"a","dependencies":{"zod":"4"}}"#;
        let cancel = CancellationToken::new();
        let mut cache = ManifestCache::default();
        let entries = |source| {
            vec![
                entry("package.json", "manifest-blob", content.len()),
                entry("src/main.ts", source, 10),
            ]
        };
        let before = cache
            .observe_with(
                Inventory::from_tree(&entries("first-source"), &cancel).unwrap(),
                |_| Ok(vec![("package.json".to_owned(), content.to_vec())]),
            )
            .unwrap();
        let after = cache
            .observe_with(
                Inventory::from_tree(&entries("new-source"), &cancel).unwrap(),
                |_| panic!("identical manifest set was read again"),
            )
            .unwrap();
        assert_eq!(before.direct_count(), Some(1));
        assert!(Arc::ptr_eq(&before, &after));
    }

    #[test]
    fn missing_blob_and_invalid_utf8_do_not_manufacture_zero() {
        let cancel = CancellationToken::new();
        let mut cache = ManifestCache::default();
        for (oid, data) in [
            ("missing", vec![]),
            ("invalid", vec![("package.json".to_owned(), vec![255])]),
        ] {
            let inventory =
                Inventory::from_tree(&[entry("package.json", oid, 1)], &cancel).unwrap();
            let result = cache.observe_with(inventory, |_| Ok(data)).unwrap();
            assert_eq!(result.direct_count(), None);
            assert!(result.notes().is_some());
        }
        let empty = cache
            .observe_with(Inventory::from_tree(&[], &cancel).unwrap(), |_| {
                panic!("empty tree must not invoke git cat-file")
            })
            .unwrap();
        assert_eq!(empty.direct_count(), Some(0));
    }

    #[test]
    fn inventory_bounds_deterministically_and_ignores_lockfiles() {
        let mut tree = vec![entry("Cargo.lock", "lock", usize::MAX)];
        tree.extend(
            (0..1_000)
                .rev()
                .map(|i| entry(&format!("pkg/{i:04}/Cargo.toml"), "blob", 512)),
        );
        let inv = Inventory::from_tree(&tree, &CancellationToken::new()).unwrap();
        assert_eq!(inv.candidates, 1_000);
        assert_eq!(inv.selected.len(), MAX_MANIFESTS);
        assert_eq!(inv.selected[0].path, "pkg/0000/Cargo.toml");
        assert_eq!(inv.skipped, 1_000 - MAX_MANIFESTS);
    }

    #[test]
    fn exact_moves_ignore_persistent_sources_and_ambiguous_copies() {
        let map = |entries: &[(&str, &str)]| {
            entries
                .iter()
                .map(|(p, i)| ((*p).to_owned(), ((*i).to_owned(), "100644".into())))
                .collect::<BTreeMap<_, _>>()
        };
        let before = map(&[
            ("old/package.json", "a"),
            ("old/Cargo.toml", "b"),
            ("left/go.mod", "c"),
            ("dup/go.mod", "c"),
        ]);
        let after = map(&[
            ("new/package.json", "a"),
            ("old/Cargo.toml", "b"),
            ("copy/Cargo.toml", "b"),
            ("new/go.mod", "c"),
        ]);
        assert_eq!(
            exact_moves(&before, &after),
            BTreeMap::from([("old/package.json", "new/package.json")])
        );
    }
}
