//! Evidence-led technical-debt triage for the current snapshot.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use repodna_core::cancel::{CancellationToken, Cancelled};
use repodna_core::confidence::Confidence;
use repodna_core::config::Thresholds;
use repodna_core::evidence::Evidence;
use repodna_core::finding::{Finding, FindingCategory};
use repodna_core::model::SectionStatus;
use repodna_core::model::architecture::{ArchitectureReport, CycleLevel, EdgeKind};
use repodna_core::model::git::GitReport;
use repodna_core::model::quality::{CodeLocation, FileSignal, FunctionSignal, QualityReport};
use repodna_core::model::structure::{FileCategory, StructureReport};
use repodna_core::paths::normalize_relative;
use repodna_core::severity::Severity;

const MAX_FINDINGS: usize = 20;
const METHOD: &str = "Intersection of captured recent commit activity and captured high-complexity or large-file observations. Positive duplicate locations, direct importer counts and recorded file-cycle witnesses are context, not a weighted score. Candidates are selected by recent commit count, then observed function complexity, then path.";

#[derive(Default)]
struct Candidate<'a> {
    function: Option<&'a FunctionSignal>,
    size: Option<&'a FileSignal>,
    recent: u32,
    duplicate: Option<&'a CodeLocation>,
    importers: BTreeSet<&'a str>,
    test_importers: BTreeSet<&'a str>,
    file_cycle_witness_length: Option<usize>,
}

fn observed(status: SectionStatus) -> bool {
    matches!(status, SectionStatus::Analyzed | SectionStatus::Partial)
}

fn canonical(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 4096
        && !path.contains('\\')
        && !path.chars().any(char::is_control)
        && normalize_relative(path).as_deref() == Some(path)
}

/// Produces prioritized maintenance leads from reported observations, not a debt score.
pub fn debt_findings(
    structure: &StructureReport,
    quality: &QualityReport,
    history: &GitReport,
    architecture: &ArchitectureReport,
    thresholds: &Thresholds,
    cancel: &CancellationToken,
) -> Result<Vec<Finding>, Cancelled> {
    cancel.check()?;
    if !observed(structure.status)
        || !observed(quality.status)
        || !observed(history.status)
        || history.recent_window_days == 0
    {
        return Ok(Vec::new());
    }

    let mut inventory = BTreeMap::new();
    for file in &structure.files {
        cancel.check()?;
        if canonical(&file.path) {
            inventory
                .entry(file.path.as_str())
                .and_modify(|kind: &mut Option<FileCategory>| {
                    if *kind != Some(file.category) {
                        *kind = None;
                    }
                })
                .or_insert(Some(file.category));
        }
    }
    let is_source = |path: &str| inventory.get(path) == Some(&Some(FileCategory::Source));
    let mut candidates = BTreeMap::<&str, Candidate<'_>>::new();
    for row in &quality.complexity.top_functions {
        cancel.check()?;
        if row.cyclomatic < thresholds.high_complexity
            || row.line == 0
            || row.end_line < row.line
            || !is_source(&row.path)
        {
            continue;
        }
        let candidate = candidates.entry(row.path.as_str()).or_default();
        if candidate.function.is_none_or(|prior| {
            (
                Reverse(row.cyclomatic),
                row.line,
                row.end_line,
                row.name.as_str(),
            ) < (
                Reverse(prior.cyclomatic),
                prior.line,
                prior.end_line,
                prior.name.as_str(),
            )
        }) {
            candidate.function = Some(row);
        }
    }
    for row in &quality.large_files {
        cancel.check()?;
        if row.unit != "lines" || row.value <= thresholds.large_file_lines || !is_source(&row.path)
        {
            continue;
        }
        let candidate = candidates.entry(row.path.as_str()).or_default();
        if candidate.size.is_none_or(|prior| row.value > prior.value) {
            candidate.size = Some(row);
        }
    }

    for row in &history.file_history {
        cancel.check()?;
        if row.recent_commits <= row.commits
            && let Some(candidate) = candidates.get_mut(row.path.as_str())
        {
            candidate.recent = candidate.recent.max(row.recent_commits);
        }
    }
    let minimum = thresholds.hotspot_min_commits.max(1);
    candidates.retain(|_, candidate| candidate.recent >= minimum);

    if observed(quality.duplication.status) {
        for cluster in &quality.duplication.clusters {
            cancel.check()?;
            if cluster.occurrence_count < 2 || cluster.tokens < thresholds.duplicate_min_tokens {
                continue;
            }
            for occurrence in &cluster.occurrences {
                cancel.check()?;
                if occurrence.start_line > 0
                    && occurrence.start_line <= occurrence.end_line
                    && let Some(candidate) = candidates.get_mut(occurrence.path.as_str())
                    && candidate.duplicate.is_none_or(|prior| {
                        (occurrence.start_line, occurrence.end_line)
                            < (prior.start_line, prior.end_line)
                    })
                {
                    candidate.duplicate = Some(occurrence);
                }
            }
        }
    }
    if observed(architecture.status) {
        for edge in &architecture.file_edges {
            cancel.check()?;
            if edge.from == edge.to
                || edge.confidence < Confidence::Medium
                || !matches!(
                    edge.kind,
                    EdgeKind::Import | EdgeKind::Include | EdgeKind::Module
                )
            {
                continue;
            }
            if let Some(candidate) = candidates.get_mut(edge.to.as_str()) {
                match inventory.get(edge.from.as_str()) {
                    Some(Some(FileCategory::Source)) => {
                        candidate.importers.insert(edge.from.as_str());
                    }
                    Some(Some(FileCategory::Test)) => {
                        candidate.test_importers.insert(edge.from.as_str());
                    }
                    _ => {}
                }
            }
        }
        for cycle in &architecture.cycles {
            cancel.check()?;
            // The recorded witness can be shorter than its enclosing component.
            // Only files on the concrete path are known to participate in this witness.
            if cycle.level != CycleLevel::File
                || cycle.confidence < Confidence::Medium
                || !(3..=1025).contains(&cycle.path.len())
                || cycle.path.first() != cycle.path.last()
            {
                continue;
            }
            let body = &cycle.path[..cycle.path.len() - 1];
            let mut seen = BTreeSet::new();
            for path in body {
                cancel.check()?;
                if !canonical(path) || !seen.insert(path.as_str()) {
                    break;
                }
            }
            if seen.len() != body.len() {
                continue;
            }
            for path in seen {
                if let Some(row) = candidates.get_mut(path) {
                    row.file_cycle_witness_length = Some(
                        row.file_cycle_witness_length
                            .map_or(body.len(), |prior| prior.min(body.len())),
                    );
                }
            }
        }
    }

    let mut ranked: Vec<_> = candidates.into_iter().collect();
    ranked.sort_by_key(|(path, row)| {
        (
            Reverse(row.recent),
            Reverse(row.function.map_or(0, |f| f.cyclomatic)),
            *path,
        )
    });
    ranked.truncate(MAX_FINDINGS);
    let approximate = if structure.truncated
        || quality.status == SectionStatus::Partial
        || history.status == SectionStatus::Partial
        || history.history_truncated
        || history.shallow
        || architecture.status != SectionStatus::Analyzed
        || architecture.file_edges_truncated
        || quality.duplication.status != SectionStatus::Analyzed
    {
        "One or more input sections were incomplete, unavailable, or truncated; missing signals say nothing about code quality."
    } else {
        "Even analyzed inputs can omit lexical complexity, dynamic dependencies, or files outside the captured inventory."
    };
    let mut out = Vec::with_capacity(ranked.len());
    for (path, row) in ranked {
        cancel.check()?;
        let mut finding = Finding::new(
            "quality.maintenance-priority", path, FindingCategory::Maintainability,
            Severity::Attention, Confidence::Medium, format!("Review frequently changed {path}"),
        )
        .summary(format!("Observed {} touching commits in the recorded {}-day window, together with a recorded size or complexity threshold crossing.", row.recent, history.recent_window_days))
        .rationale("Frequently changing a large or complex file is a reason to review its scope and existing verification before making the next change.")
        .method(METHOD)
        .limitation(approximate)
        .limitation("This is a review lead, not a defect, technical-debt score, runtime coupling guarantee, or coverage measurement. Only the 20 strongest observed leads are selected.")
        .next_step("Start with the cited function or file, review the most recent changes and direct users, and add or run a focused behavioral test before restructuring.")
        .path(path)
        .evidence(Evidence::metric_with_threshold("git.file.recent-commits", f64::from(row.recent), f64::from(minimum), "commits"));
        if let Some(fun) = row.function {
            finding = finding
                .evidence(
                    Evidence::lines(path, fun.line, fun.end_line).with_note(format!(
                        "Recorded approximate cyclomatic complexity: {}",
                        fun.cyclomatic
                    )),
                )
                .evidence(Evidence::metric_with_threshold(
                    "quality.function.cyclomatic",
                    f64::from(fun.cyclomatic),
                    f64::from(thresholds.high_complexity),
                    "paths",
                ));
        }
        if let Some(size) = row.size {
            finding = finding.evidence(Evidence::metric_with_threshold(
                "quality.file.code-lines",
                size.value as f64,
                thresholds.large_file_lines as f64,
                "lines",
            ));
        }
        if let Some(duplicate) = row.duplicate {
            finding = finding.evidence(
                Evidence::lines(path, duplicate.start_line, duplicate.end_line).with_note(
                    "Captured duplicated block; inspect its peers before deduplicating.",
                ),
            );
        }
        if !row.importers.is_empty() {
            finding = finding.evidence(Evidence::metric(
                "architecture.observed-direct-source-importers",
                row.importers.len() as f64,
            ));
        }
        if !row.test_importers.is_empty() {
            finding = finding.evidence(Evidence::metric(
                "architecture.observed-direct-test-importers",
                row.test_importers.len() as f64,
            ));
        }
        if let Some(length) = row.file_cycle_witness_length {
            finding = finding.evidence(Evidence::metric(
                "architecture.observed-file-cycle-witness-length", length as f64,
            )).evidence(Evidence::observation(
                "Cycle length counts a captured closed file-dependency path, not every member of its component.",
            ));
        }
        out.push(finding);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use repodna_core::model::architecture::{DependencyCycle, FileEdge};
    use repodna_core::model::git::FileHistoryRecord;
    use repodna_core::model::structure::FileRecord;
    use repodna_core::time::Timestamp;

    fn source(path: &str) -> FileRecord {
        FileRecord::new(path, FileCategory::Source, 1)
    }

    fn recent(path: &str, commits: u32) -> FileHistoryRecord {
        FileHistoryRecord {
            path: path.into(),
            commits,
            authors: 1,
            insertions: 1,
            deletions: 0,
            first_seen: Timestamp::UNIX_EPOCH,
            last_changed: Timestamp::UNIX_EPOCH,
            recent_commits: commits,
            previous_paths: Vec::new(),
        }
    }

    fn large(path: &str) -> FileSignal {
        FileSignal {
            path: path.into(),
            value: 2000,
            threshold: 1000,
            unit: "lines".into(),
            language: None,
        }
    }

    fn edge(from: &str, to: &str, kind: EdgeKind, confidence: Confidence) -> FileEdge {
        FileEdge {
            from: from.into(),
            to: to.into(),
            kind,
            line: 1,
            confidence,
            specifier: None,
        }
    }

    fn run(
        structure: &StructureReport,
        quality: &QualityReport,
        git: &GitReport,
        architecture: &ArchitectureReport,
        thresholds: &Thresholds,
    ) -> Vec<Finding> {
        debt_findings(
            structure,
            quality,
            git,
            architecture,
            thresholds,
            &CancellationToken::new(),
        )
        .unwrap()
    }

    #[test]
    fn crosses_both_axes_and_filters_unobserved_or_vendor_paths() {
        let structure = StructureReport {
            status: SectionStatus::Analyzed,
            files: vec![
                source("src/a.rs"),
                source("src/b.rs"),
                source("src/size-only.rs"),
                source("src/history-only.rs"),
                FileRecord::new("vendor/lib.rs", FileCategory::Vendor, 1),
            ],
            ..StructureReport::default()
        };
        let quality = QualityReport {
            status: SectionStatus::Analyzed,
            large_files: [
                "src/b.rs",
                "src/a.rs",
                "src/size-only.rs",
                "vendor/lib.rs",
                "missing.rs",
            ]
            .into_iter()
            .map(large)
            .collect(),
            ..QualityReport::default()
        };
        let git = GitReport {
            status: SectionStatus::Analyzed,
            recent_window_days: 90,
            file_history: vec![
                recent("src/b.rs", 7),
                recent("src/a.rs", 7),
                recent("src/history-only.rs", 10),
                recent("vendor/lib.rs", 9),
                recent("missing.rs", 9),
            ],
            ..GitReport::default()
        };
        let rows = run(
            &structure,
            &quality,
            &git,
            &ArchitectureReport::default(),
            &Thresholds::default(),
        );
        assert_eq!(
            rows.iter().map(|r| r.paths[0].as_str()).collect::<Vec<_>>(),
            ["src/a.rs", "src/b.rs"]
        );
        let strict = Thresholds {
            hotspot_min_commits: 8,
            ..Thresholds::default()
        };
        assert!(
            run(
                &structure,
                &quality,
                &git,
                &ArchitectureReport::default(),
                &strict
            )
            .is_empty()
        );
        let no_history = GitReport {
            status: SectionStatus::Skipped,
            ..git
        };
        assert!(
            run(
                &structure,
                &quality,
                &no_history,
                &ArchitectureReport::default(),
                &Thresholds::default()
            )
            .is_empty()
        );
    }

    #[test]
    fn counts_unique_supported_direct_importers_and_not_coverage() {
        let structure = StructureReport {
            status: SectionStatus::Analyzed,
            files: vec![
                source("src/a.rs"),
                source("src/use.rs"),
                source("src/weak.rs"),
                FileRecord::new("tests/a.rs", FileCategory::Test, 1),
                FileRecord::new("tests/ref.rs", FileCategory::Test, 1),
            ],
            ..StructureReport::default()
        };
        let quality = QualityReport {
            status: SectionStatus::Analyzed,
            large_files: vec![large("src/a.rs")],
            ..QualityReport::default()
        };
        let git = GitReport {
            status: SectionStatus::Partial,
            recent_window_days: 90,
            file_history: vec![recent("src/a.rs", 4)],
            ..GitReport::default()
        };
        let mut architecture = ArchitectureReport {
            status: SectionStatus::Partial,
            file_edges_truncated: true,
            file_edges: vec![
                edge("src/use.rs", "src/a.rs", EdgeKind::Import, Confidence::High),
                edge(
                    "src/use.rs",
                    "src/a.rs",
                    EdgeKind::Module,
                    Confidence::Medium,
                ),
                edge("src/weak.rs", "src/a.rs", EdgeKind::Import, Confidence::Low),
                edge("tests/a.rs", "src/a.rs", EdgeKind::Import, Confidence::High),
                edge(
                    "tests/ref.rs",
                    "src/a.rs",
                    EdgeKind::Reference,
                    Confidence::High,
                ),
            ],
            ..ArchitectureReport::default()
        };
        let result = run(
            &structure,
            &quality,
            &git,
            &architecture,
            &Thresholds::default(),
        );
        assert_eq!(result.len(), 1);
        for key in [
            "architecture.observed-direct-source-importers",
            "architecture.observed-direct-test-importers",
        ] {
            assert!(result[0].evidence.contains(&Evidence::metric(key, 1.0)));
        }
        architecture.file_edges.reverse();
        assert_eq!(
            result,
            run(
                &structure,
                &quality,
                &git,
                &architecture,
                &Thresholds::default()
            )
        );
    }

    #[test]
    fn keeps_cycle_context_to_shortest_captured_witness_through_the_file() {
        let structure = StructureReport {
            status: SectionStatus::Analyzed,
            files: ["src/a.rs", "src/b.rs", "src/c.rs"]
                .into_iter()
                .map(source)
                .collect(),
            ..StructureReport::default()
        };
        let quality = QualityReport {
            status: SectionStatus::Analyzed,
            large_files: ["src/a.rs", "src/c.rs"].into_iter().map(large).collect(),
            ..QualityReport::default()
        };
        let git = GitReport {
            status: SectionStatus::Analyzed,
            recent_window_days: 90,
            file_history: vec![recent("src/a.rs", 5), recent("src/c.rs", 5)],
            ..GitReport::default()
        };
        let cycle = |id: &str, paths: &[&str], confidence| DependencyCycle {
            id: id.into(),
            level: CycleLevel::File,
            members: vec!["src/a.rs".into(), "src/b.rs".into(), "src/c.rs".into()],
            path: paths.iter().map(|path| (*path).to_owned()).collect(),
            languages: vec![],
            confidence,
            evidence: vec![],
        };
        let mut architecture = ArchitectureReport {
            status: SectionStatus::Partial,
            cycles: vec![
                cycle(
                    "invalid",
                    &["src/c.rs", "src/c.rs", "src/c.rs"],
                    Confidence::High,
                ),
                cycle(
                    "one",
                    &["src/a.rs", "src/b.rs", "src/a.rs"],
                    Confidence::Medium,
                ),
                cycle(
                    "low",
                    &["src/a.rs", "src/c.rs", "src/a.rs"],
                    Confidence::Low,
                ),
                cycle(
                    "longer",
                    &["src/a.rs", "src/x.rs", "src/b.rs", "src/a.rs"],
                    Confidence::High,
                ),
            ],
            ..ArchitectureReport::default()
        };
        let rows = run(
            &structure,
            &quality,
            &git,
            &architecture,
            &Thresholds::default(),
        );
        let key = "architecture.observed-file-cycle-witness-length";
        assert_eq!(rows[0].paths[0], "src/a.rs");
        assert_eq!(rows[1].paths[0], "src/c.rs");
        let metric = |row: &Finding| {
            row.evidence
                .iter()
                .filter_map(|item| match item {
                    Evidence::Metric { metric, value, .. } if metric == key => Some(*value),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(metric(&rows[0]), [2.0]);
        assert!(metric(&rows[1]).is_empty());
        architecture.cycles.reverse();
        assert_eq!(
            rows,
            run(
                &structure,
                &quality,
                &git,
                &architecture,
                &Thresholds::default()
            )
        );
    }

    #[test]
    fn limits_finding_output_without_claiming_absence() {
        let paths: Vec<_> = (0..25).map(|i| format!("src/lib{i:02}.rs")).collect();
        let structure = StructureReport {
            status: SectionStatus::Analyzed,
            files: paths.iter().map(|path| source(path)).collect(),
            ..StructureReport::default()
        };
        let quality = QualityReport {
            status: SectionStatus::Analyzed,
            large_files: paths.iter().map(|path| large(path)).collect(),
            ..QualityReport::default()
        };
        let git = GitReport {
            status: SectionStatus::Analyzed,
            recent_window_days: 90,
            file_history: paths
                .iter()
                .enumerate()
                .map(|(i, path)| recent(path, 5 + i as u32))
                .collect(),
            ..GitReport::default()
        };
        let findings = run(
            &structure,
            &quality,
            &git,
            &ArchitectureReport::default(),
            &Thresholds::default(),
        );
        assert_eq!(findings.len(), 20);
        assert_eq!(findings.first().unwrap().paths[0], "src/lib24.rs");
        assert_eq!(findings.last().unwrap().paths[0], "src/lib05.rs");
    }
}
