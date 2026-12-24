//! Compare recorded module sizes at two exact historical snapshot revisions.

use std::collections::BTreeMap;

use repodna_core::{
    model::evolution::{
        ReleaseModuleChangeKind, ReleaseModuleComparison, ReleaseModuleComparisonStatus,
        ReleaseModuleObservation, ReleaseModuleSize, Snapshot, SnapshotArchitecture,
    },
    paths::normalize_relative,
};

const MAX_MODULES_PER_ENDPOINT: usize = 2_000;
const MAX_OUTPUT: usize = 30;

fn comparison_status(status: ReleaseModuleComparisonStatus) -> ReleaseModuleComparison {
    ReleaseModuleComparison {
        status,
        changed_paths: None,
        rows: Vec::new(),
    }
}

fn find_unique<'a>(
    snapshots: &'a [Snapshot],
    revision: &str,
) -> Result<&'a SnapshotArchitecture, ReleaseModuleComparisonStatus> {
    let mut matches = snapshots
        .iter()
        .filter(|snapshot| snapshot.revision == revision);
    let Some(first) = matches.next() else {
        return Err(ReleaseModuleComparisonStatus::SnapshotMissing);
    };
    if matches.next().is_some() {
        return Err(ReleaseModuleComparisonStatus::AmbiguousSnapshot);
    }
    first
        .architecture
        .as_ref()
        .ok_or(ReleaseModuleComparisonStatus::ArchitectureMissing)
}

fn index(
    snapshot: &SnapshotArchitecture,
) -> Result<BTreeMap<&str, ReleaseModuleSize>, ReleaseModuleComparisonStatus> {
    if snapshot.modules.len() > MAX_MODULES_PER_ENDPOINT {
        return Err(ReleaseModuleComparisonStatus::LimitExceeded);
    }
    let mut modules = BTreeMap::new();
    for module in &snapshot.modules {
        let path = module.path.as_str();
        // Empty is the historical inventory's actual root-module path.
        if path.len() > 4096
            || path.contains('\\')
            || path.chars().any(char::is_control)
            || (!path.is_empty() && normalize_relative(path).as_deref() != Some(path))
        {
            return Err(ReleaseModuleComparisonStatus::UnusableModuleIdentity);
        }
        let stats = ReleaseModuleSize {
            files: module.files,
            bytes: module.bytes,
        };
        if modules.insert(path, stats).is_some() {
            return Err(ReleaseModuleComparisonStatus::UnusableModuleIdentity);
        }
    }
    Ok(modules)
}

fn magnitude(row: &ReleaseModuleObservation) -> (u64, u64) {
    let before = row.before.unwrap_or_default();
    let after = row.after.unwrap_or_default();
    (
        after.files.abs_diff(before.files),
        after.bytes.abs_diff(before.bytes),
    )
}

/// Compares ones that were actually sampled, by exact commit and recorded
/// repository-relative module path. A missing row is not a claim of creation
/// or deletion, and the size comparison does not track module rename identity.
pub fn compare_snapshots(
    snapshots: &[Snapshot],
    before_revision: &str,
    after_revision: &str,
) -> ReleaseModuleComparison {
    let compare = || -> Result<_, ReleaseModuleComparisonStatus> {
        let before = index(find_unique(snapshots, before_revision)?)?;
        let after = index(find_unique(snapshots, after_revision)?)?;
        let mut rows = Vec::new();
        for (&path, &old) in &before {
            match after.get(path).copied() {
                Some(new) if new != old => rows.push(ReleaseModuleObservation {
                    path: path.to_owned(),
                    kind: ReleaseModuleChangeKind::SizeChanged,
                    before: Some(old),
                    after: Some(new),
                }),
                None => rows.push(ReleaseModuleObservation {
                    path: path.to_owned(),
                    kind: ReleaseModuleChangeKind::OnlyObservedBefore,
                    before: Some(old),
                    after: None,
                }),
                Some(_) => {}
            }
        }
        for (&path, &new) in &after {
            if !before.contains_key(path) {
                rows.push(ReleaseModuleObservation {
                    path: path.to_owned(),
                    kind: ReleaseModuleChangeKind::OnlyObservedAfter,
                    before: None,
                    after: Some(new),
                });
            }
        }
        rows.sort_unstable_by(|left, right| {
            magnitude(right)
                .cmp(&magnitude(left))
                .then_with(|| left.path.cmp(&right.path))
        });
        let changed_paths = rows.len();
        rows.truncate(MAX_OUTPUT);
        Ok(ReleaseModuleComparison {
            status: ReleaseModuleComparisonStatus::ObservedSample,
            changed_paths: Some(changed_paths),
            rows,
        })
    };
    compare().unwrap_or_else(comparison_status)
}

#[cfg(test)]
mod tests {
    use super::*;
    use repodna_core::{
        model::evolution::{SnapshotDirectory, SnapshotKind},
        time::Timestamp,
    };

    fn snapshot(revision: &str, modules: Option<&[(&str, u64, u64)]>) -> Snapshot {
        Snapshot {
            revision: revision.to_owned(),
            label: revision.to_owned(),
            kind: SnapshotKind::Release,
            date: Timestamp::UNIX_EPOCH,
            commit_index: 0,
            files: 0,
            bytes: 0,
            test_files: 0,
            documentation_files: 0,
            languages: Vec::new(),
            directories: Vec::new(),
            dependencies: None,
            architecture: modules.map(|rows| SnapshotArchitecture {
                modules: rows
                    .iter()
                    .map(|(path, files, bytes)| SnapshotDirectory {
                        path: (*path).to_owned(),
                        files: *files,
                        bytes: *bytes,
                    })
                    .collect(),
                edges: Vec::new(),
                lexical_complexity: None,
            }),
        }
    }

    #[test]
    fn compares_sampled_module_growth_without_asserting_creation_or_deletion() {
        let before = snapshot("old", Some(&[("src", 2, 30), ("old", 1, 20), ("", 1, 3)]));
        let after = snapshot("new", Some(&[("src", 4, 70), ("new", 3, 54), ("", 1, 3)]));
        let output = compare_snapshots(&[before, after], "old", "new");
        assert_eq!(output.status, ReleaseModuleComparisonStatus::ObservedSample);
        assert_eq!(output.changed_paths, Some(3));
        assert_eq!(output.rows[0].path, "new");
        assert_eq!(
            output.rows[0].kind,
            ReleaseModuleChangeKind::OnlyObservedAfter
        );
        assert!(output.rows[0].before.is_none());
        let grown = output.rows.iter().find(|row| row.path == "src").unwrap();
        assert_eq!(grown.kind, ReleaseModuleChangeKind::SizeChanged);
        assert_eq!(grown.before.unwrap().files, 2);
        assert_eq!(grown.after.unwrap().files, 4);
        let unobserved = output.rows.iter().find(|row| row.path == "old").unwrap();
        assert_eq!(unobserved.kind, ReleaseModuleChangeKind::OnlyObservedBefore);
        assert!(unobserved.after.is_none());
    }

    #[test]
    fn complexity_reads_only_the_exact_tag_without_interpolating() {
        use repodna_core::model::evolution::{HistoricalComplexitySample, ReleaseComplexityStatus};
        let mut old = snapshot("old", Some(&[("src", 1, 5)]));
        let sample = HistoricalComplexitySample {
            eligible_files: 3,
            selected_files: 2,
            analyzed_files: 1,
            measured_files: 1,
            measured_functions: 1,
            cyclomatic_total: Some(2),
            cyclomatic_max: Some(2),
        };
        old.architecture.as_mut().unwrap().lexical_complexity = Some(sample);
        let nearby = old.clone();
        let output = crate::release_complexity::compare_complexity(&[old.clone()], "old", "new");
        assert_eq!(output.status, ReleaseComplexityStatus::SampleUnavailable);
        assert_eq!(output.before, Some(sample));
        assert!(output.after.is_none());
        let output = crate::release_complexity::compare_complexity(&[old, nearby], "old", "old");
        assert_eq!(output.status, ReleaseComplexityStatus::AmbiguousSnapshot);
        assert!(output.before.is_none() && output.after.is_none());
    }

    #[test]
    fn does_not_turn_missing_architecture_or_duplicate_paths_into_absence() {
        let normal = snapshot("old", Some(&[("src", 2, 99)]));
        let missing = snapshot("new", None);
        let duplicates = snapshot("dup", Some(&[("src", 1, 1), ("src", 2, 20)]));
        let rows = [normal, missing, duplicates];
        for (after, expected) in [
            ("unseen", ReleaseModuleComparisonStatus::SnapshotMissing),
            ("new", ReleaseModuleComparisonStatus::ArchitectureMissing),
            ("dup", ReleaseModuleComparisonStatus::UnusableModuleIdentity),
        ] {
            let output = compare_snapshots(&rows, "old", after);
            assert_eq!(output.status, expected);
            assert!(output.changed_paths.is_none());
            assert!(output.rows.is_empty());
        }
    }
}
