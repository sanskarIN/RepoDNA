//! Compare recorded activity between adjacent captured version tags.

use std::collections::{BTreeMap, HashMap, HashSet};

use repodna_core::model::{
    evolution::{ReleaseWindow, ReleaseWindowPath, ReleaseWindowStatus},
    git::ReleaseInfo,
};
use repodna_core::paths::normalize_relative;
use repodna_git::{History, ParsedCommit};

const MAX_WINDOWS: usize = 3;
const MAX_GRAPH_COMMITS: usize = 20_000;
const MAX_PARENT_EDGES: usize = 100_000;
const MAX_FILE_ROWS: usize = 100_000;
const MAX_PATHS: usize = 20;

fn ancestry<'a>(
    graph: &HashMap<&'a str, &'a ParsedCommit>,
    start: &'a str,
) -> Result<HashSet<&'a str>, ReleaseWindowStatus> {
    let mut walked = HashSet::new();
    let mut pending = vec![start];
    let mut edges = 0usize;
    while let Some(id) = pending.pop() {
        if !walked.insert(id) {
            continue;
        }
        let &commit = graph.get(id).ok_or(ReleaseWindowStatus::MissingAncestry)?;
        edges = edges.saturating_add(commit.parents.len());
        if edges > MAX_PARENT_EDGES {
            return Err(ReleaseWindowStatus::LimitExceeded);
        }
        pending.extend(commit.parents.iter().map(String::as_str));
    }
    Ok(walked)
}

fn eligible_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 4096
        && !path.contains('\\')
        && !path.chars().any(char::is_control)
        && normalize_relative(path).as_deref() == Some(path)
}

#[derive(Default)]
struct Activity<'a> {
    commits: u32,
    churn: u64,
    witness_revision: Option<&'a str>,
}

fn tracked_paths<'a>(
    graph: &HashMap<&'a str, &'a ParsedCommit>,
    interval: &HashSet<&'a str>,
) -> Result<(Vec<ReleaseWindowPath>, usize, usize), ReleaseWindowStatus> {
    let mut activity = BTreeMap::<&str, Activity<'_>>::new();
    let mut merge_commits = 0;
    let mut reviewed = 0usize;
    for id in interval.iter().copied() {
        let &commit = graph.get(id).ok_or(ReleaseWindowStatus::MissingAncestry)?;
        if commit.is_merge() {
            // The consumed history has no merge change records.
            merge_commits += 1;
            continue;
        }
        let mut touched = HashSet::new();
        for row in &commit.changes {
            reviewed += 1;
            if reviewed > MAX_FILE_ROWS {
                return Err(ReleaseWindowStatus::LimitExceeded);
            }
            let path = row.path.as_str();
            if !eligible_path(path) || !touched.insert(path) {
                continue;
            }
            let sum = activity.entry(path).or_default();
            sum.commits += 1;
            sum.churn += u64::from(row.insertions) + u64::from(row.deletions);
            sum.witness_revision =
                Some(sum.witness_revision.map_or(id, |existing| existing.min(id)));
        }
    }
    let ranked_candidates = activity.len();
    let mut ranked: Vec<_> = activity.into_iter().collect();
    ranked.sort_unstable_by(|(left_path, left), (right_path, right)| {
        right
            .commits
            .cmp(&left.commits)
            .then_with(|| right.churn.cmp(&left.churn))
            .then_with(|| left_path.cmp(right_path))
    });
    let paths = ranked
        .into_iter()
        .take(MAX_PATHS)
        .filter_map(|(path, evidence)| {
            Some(ReleaseWindowPath {
                path: path.to_owned(),
                commits: evidence.commits,
                churn: evidence.churn,
                witness_revision: evidence.witness_revision?.to_owned(),
            })
        })
        .collect();
    Ok((paths, merge_commits, ranked_candidates))
}

fn compare<'a>(
    graph: &HashMap<&'a str, &'a ParsedCommit>,
    earlier: &'a str,
    later: &'a str,
) -> Result<(usize, usize, usize, Vec<ReleaseWindowPath>), ReleaseWindowStatus> {
    // Traverse the full captured later closure to prove the relationship, even
    // if a merge reaches a different excluded older ancestor first.
    let old = ancestry(graph, earlier)?;
    let new = ancestry(graph, later)?;
    if !new.contains(earlier) {
        return Err(ReleaseWindowStatus::DivergedOrReordered);
    }
    let interval = new.difference(&old).copied().collect::<HashSet<_>>();
    let (paths, merges, ranked_candidates) = tracked_paths(graph, &interval)?;
    Ok((interval.len(), merges, ranked_candidates, paths))
}

/// Exact tag revisions needed by the bounded adjacent release comparison.
pub fn recent_release_revisions(releases: &[ReleaseInfo]) -> std::collections::BTreeSet<&str> {
    if releases.len() < 2 {
        return std::collections::BTreeSet::new();
    }
    releases
        .iter()
        .rev()
        .take(MAX_WINDOWS + 1)
        .map(|release| release.commit.as_str())
        .collect()
}

/// Returns up to three adjacent captured version-tag windows, newest-listed first.
/// Same-commit tags produce an observed zero-commit window when ancestry is available.
pub fn release_windows(history: &History, releases: &[ReleaseInfo]) -> Vec<ReleaseWindow> {
    if releases.len() < 2 {
        return Vec::new();
    }
    let graph = (history.commits.len() <= MAX_GRAPH_COMMITS).then(|| {
        history
            .commits
            .iter()
            .map(|commit| (commit.hash.as_str(), commit))
            .collect::<HashMap<_, _>>()
    });
    releases
        .windows(2)
        .rev()
        .take(MAX_WINDOWS)
        .map(|pair| {
            let (from, to) = (&pair[0], &pair[1]);
            let mut result = ReleaseWindow {
                from_tag: from.tag.clone(),
                from_revision: from.commit.clone(),
                to_tag: to.tag.clone(),
                to_revision: to.commit.clone(),
                status: ReleaseWindowStatus::LimitExceeded,
                commits: None,
                merge_commits: None,
                ranked_candidates: None,
                module_comparison: None,
                complexity_comparison: None,
                dependency_comparison: None,
                paths: Vec::new(),
            };
            if let Some(graph) = graph.as_ref() {
                if graph.len() != history.commits.len() {
                    result.status = ReleaseWindowStatus::MissingAncestry;
                } else {
                    match compare(graph, &from.commit, &to.commit) {
                        Ok((commits, merges, ranked_candidates, paths)) => {
                            result.status = ReleaseWindowStatus::Observed;
                            result.commits = Some(commits);
                            result.merge_commits = Some(merges);
                            result.ranked_candidates = Some(ranked_candidates);
                            result.paths = paths;
                        }
                        Err(status) => result.status = status,
                    }
                }
            }
            result
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{commit, history};
    use repodna_core::time::Timestamp;

    fn tagged(tag: &str, id: &str) -> ReleaseInfo {
        ReleaseInfo {
            tag: tag.to_owned(),
            version: tag.trim_start_matches('v').to_owned(),
            date: Timestamp::UNIX_EPOCH,
            commit: id.to_owned(),
            commits_since_previous: 0,
        }
    }

    fn at(id: &str, parents: &[&str], changes: &[&str]) -> ParsedCommit {
        let mut c = commit(id, "2024-01-01", "test", changes);
        c.parents = parents.iter().map(|parent| (*parent).to_owned()).collect();
        c
    }

    #[test]
    fn resolves_release_intervals_through_a_merge_and_excludes_prior_paths() {
        let captured = history(vec![
            at("base", &[], &["+src/before.rs"]),
            at(
                "left",
                &["base"],
                &["~src/common.rs", "~src/left.rs", "~src/common.rs"],
            ),
            at("right", &["base"], &["~src/common.rs"]),
            at("merge", &["left", "right"], &[]),
        ]);
        let rows = release_windows(&captured, &[tagged("v1", "base"), tagged("v2", "merge")]);
        let row = &rows[0];
        assert_eq!(row.status, ReleaseWindowStatus::Observed);
        assert_eq!(row.commits, Some(3));
        assert_eq!(row.merge_commits, Some(1));
        assert_eq!(row.ranked_candidates, Some(2));
        assert_eq!(row.paths[0].path, "src/common.rs");
        assert_eq!(row.paths[0].commits, 2);
        assert_eq!(row.paths[0].witness_revision, "left");
        assert!(!row.paths.iter().any(|path| path.path == "src/before.rs"));
    }

    #[test]
    fn distinguishes_missing_reordered_and_repeat_tags_from_zero_changes() {
        let captured = history(vec![
            at("base", &[], &[]),
            at("tip", &["base"], &[]),
            at("broken", &["not-captured"], &[]),
            at("other", &[], &[]),
        ]);
        for (from, to, expected) in [
            ("base", "broken", ReleaseWindowStatus::MissingAncestry),
            ("other", "tip", ReleaseWindowStatus::DivergedOrReordered),
            ("tip", "base", ReleaseWindowStatus::DivergedOrReordered),
            ("base", "base", ReleaseWindowStatus::Observed),
        ] {
            let rows = release_windows(&captured, &[tagged("v1", from), tagged("v2", to)]);
            assert_eq!(rows[0].status, expected);
            assert_eq!(
                rows[0].commits,
                (expected == ReleaseWindowStatus::Observed).then_some(0)
            );
        }
    }
}
