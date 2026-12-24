//! What changed recently: the window of history before the analyzed revision.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use repodna_core::model::insights::{
    ChangeKind, DependencyChange, DirectoryChange, HistoricalDirectoryMovement,
    HistoricalDirectoryMovements, HistoricalRenameWitness, RecentChanges,
};
use repodna_core::model::structure::FileCategory;
use repodna_core::model::{dependencies::DependencyScope, evolution::ReleaseDependencyChange};
use repodna_core::paths::{normalize_relative, parent};
use repodna_core::time::{SECONDS_PER_DAY, Timestamp};
use repodna_dependencies::is_dependency_file;
use repodna_discovery::{ClassificationOverrides, classify};
use repodna_git::{ChangeStatus, History, area_of, contributor_id};

/// Directories listed in recent changes.
const MAX_DIRECTORIES: usize = 10;

/// Files listed as added or removed.
const MAX_FILES: usize = 100;

/// Dependency changes listed.
const MAX_DEPENDENCY_CHANGES: usize = 200;

/// Bounds for the optional historical movement projection, independent of
/// ordinary recent-change aggregates.
const MAX_RENAME_EVIDENCE_ROWS: usize = 4096;
const MAX_MOVEMENT_GROUPS: usize = 32;
const MAX_MOVEMENT_WITNESSES: usize = 6;

type MovementKey<'a> = (usize, &'a str, &'a str);
type EndpointPair<'a> = (&'a str, &'a str);

fn canonical_history_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 4096
        && !path.contains('\\')
        && !path.chars().any(char::is_control)
        && normalize_relative(path).as_deref() == Some(path)
}

fn directory_movements(history: &History, since: i64, until: i64) -> HistoricalDirectoryMovements {
    let mut grouped = BTreeMap::<MovementKey<'_>, BTreeSet<EndpointPair<'_>>>::new();
    let mut admitted = 0usize;
    let mut projection_truncated = false;
    'history: for (index, commit) in history.commits.iter().enumerate() {
        if !(since < commit.timestamp && commit.timestamp <= until) {
            continue;
        }
        for change in &commit.changes {
            if change.status != ChangeStatus::Renamed {
                continue;
            }
            let Some(old) = change.old_path.as_deref() else {
                continue;
            };
            let new = change.path.as_str();
            if !canonical_history_path(old) || !canonical_history_path(new) {
                continue;
            }
            let (from, to) = (parent(old), parent(new));
            if from == to {
                continue;
            }
            let endpoints = grouped.entry((index, from, to)).or_default();
            if endpoints.contains(&(old, new)) {
                continue;
            }
            if admitted == MAX_RENAME_EVIDENCE_ROWS {
                projection_truncated = true;
                break 'history;
            }
            endpoints.insert((old, new));
            admitted += 1;
        }
    }
    let mut ranked: Vec<_> = grouped
        .into_iter()
        .filter(|(_, evidence)| !evidence.is_empty())
        .collect();
    ranked.sort_unstable_by(|(left_key, left), (right_key, right)| {
        right
            .len()
            .cmp(&left.len())
            .then_with(|| left_key.cmp(right_key))
    });
    projection_truncated |= ranked.len() > MAX_MOVEMENT_GROUPS;
    let groups = ranked
        .into_iter()
        .take(MAX_MOVEMENT_GROUPS)
        .map(|((index, from, to), evidence)| {
            let commit = &history.commits[index];
            HistoricalDirectoryMovement {
                revision: commit.hash.clone(),
                date: Timestamp::from_unix(commit.timestamp),
                from_directory: from.to_owned(),
                to_directory: to.to_owned(),
                observed_renames: evidence.len(),
                witnesses: evidence
                    .into_iter()
                    .take(MAX_MOVEMENT_WITNESSES)
                    .map(|(from, to)| HistoricalRenameWitness {
                        from: from.to_owned(),
                        to: to.to_owned(),
                    })
                    .collect(),
            }
        })
        .collect();
    HistoricalDirectoryMovements {
        history_truncated: history.truncated,
        projection_truncated,
        groups,
    }
}

/// Summarizes the commits in the `window_days` before the latest commit. `current_files`
/// are the files present at the analyzed revision.
pub fn recent_changes(
    history: &History,
    window_days: u32,
    current_files: &HashSet<&str>,
) -> Option<RecentChanges> {
    let latest = history.commits.first()?;
    let until = latest.timestamp;
    let since = until - i64::from(window_days) * SECONDS_PER_DAY;
    let overrides = ClassificationOverrides::default();
    let mut report = RecentChanges {
        window_days,
        since: Some(Timestamp::from_unix(since)),
        until: Some(Timestamp::from_unix(until)),
        directory_movements: Some(directory_movements(history, since, until)),
        ..RecentChanges::default()
    };
    let mut authors = HashSet::new();
    let mut changed: BTreeSet<&str> = BTreeSet::new();
    let mut added: BTreeSet<&str> = BTreeSet::new();
    let mut removed: BTreeSet<&str> = BTreeSet::new();
    let mut directories: HashMap<String, (HashSet<&str>, u64)> = HashMap::new();
    // Newest first, so the latest status of a path wins.
    for commit in history
        .commits
        .iter()
        .filter(|commit| since < commit.timestamp && commit.timestamp <= until)
    {
        report.commits += 1;
        authors.insert(contributor_id(&commit.author_email, &commit.author_name));
        for change in &commit.changes {
            report.insertions += u64::from(change.insertions);
            report.deletions += u64::from(change.deletions);
            changed.insert(&change.path);
            let directory = directories.entry(area_of(&change.path)).or_default();
            directory.0.insert(&commit.hash);
            directory.1 += u64::from(change.insertions) + u64::from(change.deletions);
            match change.status {
                ChangeStatus::Added | ChangeStatus::Copied
                    if current_files.contains(change.path.as_str()) =>
                {
                    added.insert(&change.path);
                }
                ChangeStatus::Renamed if current_files.contains(change.path.as_str()) => {
                    added.insert(&change.path);
                    if let Some(old) = &change.old_path
                        && !current_files.contains(old.as_str())
                    {
                        removed.insert(old);
                    }
                }
                ChangeStatus::Deleted if !current_files.contains(change.path.as_str()) => {
                    removed.insert(&change.path);
                }
                _ => {}
            }
        }
    }
    report.contributors = u32::try_from(authors.len()).unwrap_or(u32::MAX);
    report.files_changed = changed.len() as u64;
    for path in &changed {
        match classify(path, None, &overrides).category {
            FileCategory::Test => report.test_files_changed += 1,
            FileCategory::Documentation => report.doc_files_changed += 1,
            _ => {}
        }
    }
    report.manifests_changed = changed
        .iter()
        .filter(|path| is_dependency_file(path))
        .map(|path| (*path).to_owned())
        .collect();
    let mut directories: Vec<DirectoryChange> = directories
        .into_iter()
        .map(|(path, (commits, churn))| DirectoryChange {
            path,
            commits: commits.len() as u64,
            churn,
        })
        .collect();
    directories.sort_by(|a, b| b.churn.cmp(&a.churn).then_with(|| a.path.cmp(&b.path)));
    directories.truncate(MAX_DIRECTORIES);
    report.directories = directories;
    report.added_files = added
        .into_iter()
        .take(MAX_FILES)
        .map(str::to_owned)
        .collect();
    report.removed_files = removed
        .into_iter()
        .take(MAX_FILES)
        .map(str::to_owned)
        .collect();
    Some(report)
}

/// A dependency declaration: ecosystem, manifest, name, and requirement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Declaration {
    /// Ecosystem identifier.
    pub ecosystem: String,
    /// Manifest path.
    pub manifest: String,
    /// Package name.
    pub name: String,
    /// Declared requirement.
    pub requirement: Option<String>,
    /// Declared usage scope retained for release comparisons.
    pub scope: DependencyScope,
}

type DeclarationKey<'a> = (&'a str, &'a str, String);
type Requirements<'a> = BTreeSet<Option<&'a str>>;

fn declaration_index(
    rows: &[Declaration],
) -> BTreeMap<DeclarationKey<'_>, (&str, Requirements<'_>)> {
    let mut index = BTreeMap::<_, (&str, Requirements<'_>)>::new();
    for row in rows {
        let key = (
            row.ecosystem.as_str(),
            row.manifest.as_str(),
            row.name.to_ascii_lowercase(),
        );
        let (name, requirements) = index.entry(key).or_insert((&row.name, BTreeSet::new()));
        // Display spelling must not depend on parser enumeration order.
        *name = (*name).min(row.name.as_str());
        requirements.insert(row.requirement.as_deref());
    }
    index
}

fn display_requirement(set: &Requirements<'_>) -> Option<String> {
    if set.len() == 1 {
        return set.first().and_then(|v| v.map(str::to_owned));
    }
    // Several declaration scopes may refer to the same package in one file.
    // Render their literals explicitly instead of implying one resolved version.
    Some(format!(
        "declared requirements: {}",
        set.iter()
            .map(|x| x.map_or_else(|| "(unspecified)".to_owned(), |v| format!("{v:?}")))
            .collect::<Vec<_>>()
            .join(", ")
    ))
}

/// Compares dependency declarations of two revisions.
pub fn diff_dependencies(before: &[Declaration], after: &[Declaration]) -> Vec<DependencyChange> {
    diff_dependencies_counted(before, after).1
}

/// Counts all observed declaration changes before retaining the bounded prefix.
pub fn diff_dependencies_counted(
    before: &[Declaration],
    after: &[Declaration],
) -> (usize, Vec<DependencyChange>) {
    let before = declaration_index(before);
    let after = declaration_index(after);
    let keys: BTreeSet<_> = before.keys().chain(after.keys()).collect();
    let mut changes = Vec::new();
    for key @ (ecosystem, manifest, _) in keys {
        let old = before.get(key);
        let new = after.get(key);
        let (change, name) = match (old, new) {
            (Some((_, a)), Some((name, b))) if a != b => (ChangeKind::Changed, *name),
            (Some((name, _)), None) => (ChangeKind::Removed, *name),
            (None, Some((name, _))) => (ChangeKind::Added, *name),
            _ => continue,
        };
        changes.push(DependencyChange {
            ecosystem: (*ecosystem).to_owned(),
            name: name.to_owned(),
            change,
            from: old.and_then(|(_, requirements)| display_requirement(requirements)),
            to: new.and_then(|(_, requirements)| display_requirement(requirements)),
            manifest: (*manifest).to_owned(),
        });
    }
    changes.sort_by(|a, b| {
        a.manifest
            .cmp(&b.manifest)
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.ecosystem.cmp(&b.ecosystem))
    });
    let total = changes.len();
    changes.truncate(MAX_DEPENDENCY_CHANGES);
    (total, changes)
}

/// Scoped release comparison preserves where a requirement was declared.
/// The older recent-change report still compares requirement unions only.
pub fn diff_release_declarations(
    before: &[Declaration],
    after: &[Declaration],
) -> (usize, Vec<ReleaseDependencyChange>) {
    type ScopeRequirements<'a> = BTreeMap<DependencyScope, Requirements<'a>>;
    fn index(rows: &[Declaration]) -> BTreeMap<DeclarationKey<'_>, (&str, ScopeRequirements<'_>)> {
        let mut by_key = BTreeMap::<_, (&str, ScopeRequirements<'_>)>::new();
        for row in rows {
            let key = (
                row.ecosystem.as_str(),
                row.manifest.as_str(),
                row.name.to_ascii_lowercase(),
            );
            let (name, scopes) = by_key.entry(key).or_insert((&row.name, BTreeMap::new()));
            *name = (*name).min(row.name.as_str());
            scopes
                .entry(row.scope)
                .or_default()
                .insert(row.requirement.as_deref());
        }
        by_key
    }

    let before = index(before);
    let after = index(after);
    let keys: BTreeSet<_> = before.keys().chain(after.keys()).collect();
    let mut rows = BTreeMap::new();
    let mut total = 0usize;
    for key @ (ecosystem, manifest, _) in keys {
        let left = before.get(key);
        let right = after.get(key);
        let (change, name) = match (left, right) {
            (Some((_, old)), Some((name, new))) if old != new => (ChangeKind::Changed, *name),
            (Some((name, _)), None) => (ChangeKind::Removed, *name),
            (None, Some((name, _))) => (ChangeKind::Added, *name),
            _ => continue,
        };
        let before_scopes = left.map(|(_, scopes)| scopes.keys().copied().collect());
        let after_scopes = right.map(|(_, scopes)| scopes.keys().copied().collect());
        let shared_scope_requirements_changed = left.zip(right).map(|((_, old), (_, new))| {
            old.iter().any(|(scope, requirements)| {
                new.get(scope).is_some_and(|next| requirements != next)
            })
        });
        total += 1;
        let order = (
            (*manifest).to_owned(),
            name.to_owned(),
            (*ecosystem).to_owned(),
        );
        rows.insert(
            order,
            ReleaseDependencyChange {
                ecosystem: (*ecosystem).to_owned(),
                manifest: (*manifest).to_owned(),
                name: name.to_owned(),
                change,
                before_scopes,
                after_scopes,
                shared_scope_requirements_changed,
            },
        );
        if rows.len() > MAX_DEPENDENCY_CHANGES {
            rows.pop_last();
        }
    }
    (total, rows.into_values().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{commit, history};

    #[test]
    fn release_detects_scope_movement_and_requirement_reassignment_that_recent_does_not() {
        use repodna_core::model::dependencies::DependencyScope::{Development, Runtime};
        let make = |name: &str, value: &str, scope| Declaration {
            ecosystem: "npm".into(),
            manifest: "package.json".into(),
            name: name.into(),
            requirement: Some(value.into()),
            scope,
        };
        let before = [
            make("scope-only", "same", Runtime),
            make("swapped", "old-private-a", Runtime),
            make("swapped", "old-private-b", Development),
        ];
        let after = [
            make("scope-only", "same", Development),
            make("swapped", "old-private-b", Runtime),
            make("swapped", "old-private-a", Development),
        ];
        assert!(diff_dependencies(&before, &after).is_empty());
        let (count, rows) = diff_release_declarations(&before, &after);
        assert_eq!(count, 2);
        assert_eq!(rows[0].before_scopes.as_deref(), Some([Runtime].as_slice()));
        assert_eq!(
            rows[0].after_scopes.as_deref(),
            Some([Development].as_slice())
        );
        assert_eq!(rows[0].shared_scope_requirements_changed, Some(false));
        assert_eq!(
            rows[1].before_scopes.as_deref(),
            Some([Runtime, Development].as_slice())
        );
        assert_eq!(rows[1].after_scopes, rows[1].before_scopes);
        assert_eq!(rows[1].shared_scope_requirements_changed, Some(true));
        assert!(!format!("{rows:?}").contains("old-private"));
    }

    #[test]
    fn a_manifest_with_multiple_requirements_is_order_invariant() {
        let declaration = |value: &str| Declaration {
            ecosystem: "cargo".into(),
            manifest: "Cargo.toml".into(),
            name: "serde".into(),
            requirement: Some(value.into()),
            scope: DependencyScope::Runtime,
        };
        let before = [declaration("1.0"), declaration("2.0")];
        let permuted = [declaration("2.0"), declaration("1.0")];
        assert!(diff_dependencies(&before, &permuted).is_empty());
        let changes = diff_dependencies(&before, &[declaration("2.0"), declaration("3.0")]);
        assert_eq!(changes.len(), 1);
        assert_eq!(
            changes[0].from.as_deref(),
            Some("declared requirements: \"1.0\", \"2.0\"")
        );
        assert_eq!(
            changes[0].to.as_deref(),
            Some("declared requirements: \"2.0\", \"3.0\"")
        );
    }

    #[test]
    fn movement_evidence_groups_commit_pairs_without_inferring_directory_renames() {
        let head = "4".repeat(40);
        let older_in_order = "2".repeat(40);
        let h = history(vec![
            commit(
                &older_in_order,
                "2024-05-23",
                "ana",
                &[
                    "old/a.rs>new/a.rs",
                    "old/b.rs>new/b.rs",
                    "old/a.rs>new/a.rs",
                ],
            ),
            commit("c3", "2024-01-03", "ana", &["old/a.rs>outside/a.rs"]),
            commit(
                &head,
                "2024-06-01",
                "bo",
                &[
                    "old/c.rs>new/c.rs",
                    "x.rs>inside/x.rs",
                    "same/a.rs>same/b.rs",
                    "-old/add.rs",
                    "+new/add.rs",
                    "../old/q.rs>new/q.rs",
                ],
            ),
        ]);
        let result = recent_changes(&h, 30, &HashSet::new()).unwrap();
        assert_eq!(result.commits, 2);
        let evidence = result.directory_movements.unwrap();
        assert!(!evidence.history_truncated && !evidence.projection_truncated);
        assert_eq!(evidence.groups.len(), 3);
        let first = &evidence.groups[0];
        assert_eq!(first.revision, older_in_order);
        assert_eq!(
            (&*first.from_directory, &*first.to_directory),
            ("old", "new")
        );
        assert_eq!(first.observed_renames, 2);
        assert_eq!(first.witnesses[0].from, "old/a.rs");
        assert_eq!(first.witnesses[0].to, "new/a.rs");
        assert!(evidence.groups.iter().any(|group| group.revision == head
            && group.from_directory.is_empty()
            && group.to_directory == "inside"));
    }

    #[test]
    fn movement_evidence_bounds_summary_rows_and_witnesses() {
        let mut change_specs: Vec<_> = (0..40)
            .map(|i| format!("old-{i}/a.rs>new-{i}/a.rs"))
            .collect();
        change_specs.extend((0..10).map(|i| format!("origin/{i}.rs>target/{i}.rs")));
        let refs: Vec<_> = change_specs.iter().map(String::as_str).collect();
        let mut h = history(vec![commit("c1", "2024-06-01", "bo", &refs)]);
        h.truncated = true;
        let result = recent_changes(&h, 30, &HashSet::new()).unwrap();
        let evidence = result.directory_movements.unwrap();
        assert!(evidence.history_truncated && evidence.projection_truncated);
        assert_eq!(evidence.groups.len(), MAX_MOVEMENT_GROUPS);
        assert_eq!(evidence.groups[0].observed_renames, 10);
        assert_eq!(evidence.groups[0].witnesses.len(), MAX_MOVEMENT_WITNESSES);
    }

    #[test]
    fn summarizes_the_recent_window() {
        let history = history(vec![
            commit("c1", "2024-01-01", "ana", &["+src/old.rs", "+src/lib.rs"]),
            commit(
                "c2",
                "2024-05-01",
                "ana",
                &["~src/lib.rs", "+docs/guide.md"],
            ),
            commit(
                "c3",
                "2024-05-20",
                "bo",
                &["-src/old.rs", "+tests/cli.rs", "~Cargo.toml"],
            ),
            commit(
                "c4",
                "2024-06-01",
                "bo",
                &["src/a.rs>src/b.rs", "+tmp/x.txt", "-tmp/x.txt"],
            ),
        ]);
        let current: HashSet<&str> = [
            "src/lib.rs",
            "docs/guide.md",
            "tests/cli.rs",
            "Cargo.toml",
            "src/b.rs",
        ]
        .into();
        let recent = recent_changes(&history, 90, &current).unwrap();
        assert_eq!(recent.commits, 3);
        assert_eq!(recent.contributors, 2);
        assert_eq!(
            recent.added_files,
            vec!["docs/guide.md", "src/b.rs", "tests/cli.rs"]
        );
        assert_eq!(
            recent.removed_files,
            vec!["src/a.rs", "src/old.rs", "tmp/x.txt"]
        );
        assert_eq!(recent.manifests_changed, vec!["Cargo.toml"]);
        assert_eq!(recent.test_files_changed, 1);
        assert_eq!(recent.doc_files_changed, 1);
        assert_eq!(recent.directories[0].path, "src");
        assert!(recent_changes(&crate::testutil::history(Vec::new()), 90, &current).is_none());
    }

    #[test]
    fn diffs_dependency_declarations() {
        let declaration = |name: &str, requirement: &str| Declaration {
            ecosystem: "npm".into(),
            manifest: "package.json".into(),
            name: name.into(),
            requirement: Some(requirement.into()),
            scope: DependencyScope::Runtime,
        };
        let before = [
            declaration("react", "^18.0.0"),
            declaration("lodash", "^4.0.0"),
        ];
        let after = [
            declaration("react", "^19.0.0"),
            declaration("zod", "^3.0.0"),
        ];
        let changes = diff_dependencies(&before, &after);
        let summary: Vec<(&str, ChangeKind)> = changes
            .iter()
            .map(|c| (c.name.as_str(), c.change))
            .collect();
        assert_eq!(
            summary,
            vec![
                ("lodash", ChangeKind::Removed),
                ("react", ChangeKind::Changed),
                ("zod", ChangeKind::Added),
            ]
        );
        assert_eq!(changes[1].from.as_deref(), Some("^18.0.0"));
    }
}
