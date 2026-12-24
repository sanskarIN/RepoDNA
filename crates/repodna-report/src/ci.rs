//! A concise summary for continuous integration, with an optional failure policy.
//!
//! RepoDNA findings are analysis signals, not formal guarantees; the policy only turns the
//! signals a team chooses into a failing exit status.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashSet};

use repodna_core::finding::Finding;
use repodna_core::model::artifact::RepositoryDna;
use repodna_core::severity::Severity;

use crate::text::{counted, thousands};

/// When a CI run should fail.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CiPolicy {
    /// Fail when an active finding has at least this severity.
    pub fail_on: Option<Severity>,
    /// With a baseline, consider only findings that are new since the baseline.
    pub new_only: bool,
}

/// The result of evaluating an artifact for CI.
#[derive(Debug, Clone, PartialEq)]
pub struct CiOutcome {
    /// Labeled values in display order.
    pub values: Vec<(String, String)>,
    /// Findings that count toward the policy, most severe first, as `(severity, title)`.
    pub failing: Vec<(Severity, String)>,
    /// `true` when the policy failed.
    pub failed: bool,
    /// Typed, stable impact details when a baseline artifact was supplied.
    pub changes: Option<CiChanges>,
}

/// Paths changed relative to the baseline, sorted for reproducible CI output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CiFileChanges {
    /// Paths present only in the current snapshot.
    pub added: Vec<String>,
    /// Paths present only in the baseline snapshot.
    pub removed: Vec<String>,
    /// Paths whose recorded content hashes changed.
    pub modified: Vec<String>,
}

/// Compact evidence references for a newly introduced or resolved finding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CiFindingChange {
    /// Stable finding identifier, suitable for matching across runs.
    pub id: String,
    /// Analyzer rule that produced this finding.
    pub rule: String,
    /// Finding urgency according to RepoDNA's severity criteria.
    pub severity: Severity,
    /// Short human-readable description; may contain repository-controlled text.
    pub title: String,
    /// Repository-relative paths associated with the finding.
    pub paths: Vec<String>,
}

/// Structured CI impact, available only when --baseline is provided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CiChanges {
    /// Sorted file-path additions, removals, and modifications.
    pub files: CiFileChanges,
    /// Active finding IDs absent among active baseline findings.
    pub introduced: Vec<CiFindingChange>,
    /// Active baseline finding IDs absent among active current findings.
    pub resolved: Vec<CiFindingChange>,
    /// Previously active finding IDs whose current active severity increased, when requested.
    pub escalated: Option<Vec<CiFindingEscalation>>,
    /// Module impact, absent unless both snapshots have architecture results.
    pub architecture: Option<CiArchitectureImpact>,
}

/// Snapshot evidence for a stable finding with increased severity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CiFindingEscalation {
    /// Current finding evidence.
    pub current: CiFindingChange,
    /// Highest active severity recorded for the same ID in the baseline.
    pub baseline_severity: Severity,
}

impl CiChanges {
    /// Annotation/export scope: introduced and (when enabled) escalated active findings.
    pub fn eligible_findings(&self) -> Cow<'_, [CiFindingChange]> {
        match &self.escalated {
            Some(escalated) if !escalated.is_empty() => Cow::Owned(
                self.introduced
                    .iter()
                    .cloned()
                    .chain(escalated.iter().map(|row| row.current.clone()))
                    .collect(),
            ),
            _ => Cow::Borrowed(&self.introduced),
        }
    }
}

/// A directed relationship between two modules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CiModuleEdge {
    /// Module that depends on another module.
    pub from: String,
    /// Module being depended upon.
    pub to: String,
}

/// A changed file's closest module in the baseline and current snapshots.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CiFileModuleOwner {
    /// Repository-relative path of the changed file.
    pub path: String,
    /// Owning baseline module, absent for added files or unknown ownership.
    pub baseline_module: Option<String>,
    /// Owning current module, absent for removed files or unknown ownership.
    pub current_module: Option<String>,
}

/// Changed modules and one-hop dependency signals for CI review.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CiArchitectureImpact {
    /// Per-file closest-module mapping, sorted by repository-relative path.
    pub file_owners: Vec<CiFileModuleOwner>,
    /// Modules that own added, removed or modified files.
    pub touched_modules: Vec<String>,
    /// Immediate dependents of any touched module from either snapshot.
    pub direct_dependents: Vec<String>,
    /// Newly observed module dependency relationships.
    pub added_edges: Vec<CiModuleEdge>,
    /// Module dependency relationships no longer observed.
    pub removed_edges: Vec<CiModuleEdge>,
}

/// Choose a reproducible representative for an imported finding ID. Imported
/// artifacts can contain duplicate IDs with conflicting severity or metadata;
/// preferring the highest severity prevents input ordering from hiding a policy
/// failure. Equal-severity ties use a stable, documented field ordering.
pub(crate) fn unique_findings<'a>(
    findings: impl IntoIterator<Item = &'a Finding>,
) -> Vec<&'a Finding> {
    let mut by_id: BTreeMap<&str, &Finding> = BTreeMap::new();
    for finding in findings {
        by_id
            .entry(finding.id.as_str())
            .and_modify(|existing| {
                if finding.severity > existing.severity
                    || (finding.severity == existing.severity
                        && (&finding.rule, &finding.title, &finding.paths)
                            < (&existing.rule, &existing.title, &existing.paths))
                {
                    *existing = finding;
                }
            })
            .or_insert(finding);
    }
    by_id.into_values().collect()
}

fn finding_change(finding: &Finding) -> CiFindingChange {
    CiFindingChange {
        id: finding.id.clone(),
        rule: finding.rule.clone(),
        severity: finding.severity,
        title: finding.title.clone(),
        paths: finding.paths.clone(),
    }
}

fn changed_findings<'a>(findings: impl IntoIterator<Item = &'a Finding>) -> Vec<CiFindingChange> {
    let mut changes: Vec<_> = unique_findings(findings)
        .into_iter()
        .map(finding_change)
        .collect();
    changes.sort_by(|a, b| b.severity.cmp(&a.severity).then_with(|| a.id.cmp(&b.id)));
    changes
}

const COMPLEXITY_RULES: [&str; 4] = [
    "quality.complex-function",
    "quality.long-function",
    "quality.deep-nesting",
    "quality.large-file",
];

/// A repeated path in an imported artifact may carry conflicting hashes.
/// Treat that path's hash as unknown instead of choosing the last record:
/// otherwise the reported file delta depends on artifact input ordering.
fn unambiguous_file_hashes(dna: &RepositoryDna) -> BTreeMap<&str, Option<&String>> {
    let mut files = BTreeMap::new();
    for file in &dna.structure.files {
        let hash = file.hash.as_ref();
        files
            .entry(file.path.as_str())
            .and_modify(|existing| {
                if *existing != hash {
                    *existing = None;
                }
            })
            .or_insert(hash);
    }
    files
}

/// Changed paths between two snapshots. A missing or conflicting hash is not
/// evidence of modification. Renames remain an addition plus a removal.
fn file_changes(baseline: &RepositoryDna, current: &RepositoryDna) -> CiFileChanges {
    let before = unambiguous_file_hashes(baseline);
    let after = unambiguous_file_hashes(current);
    let added = after
        .keys()
        .filter(|p| !before.contains_key(*p))
        .map(|path| (*path).to_owned())
        .collect();
    let removed = before
        .keys()
        .filter(|p| !after.contains_key(*p))
        .map(|path| (*path).to_owned())
        .collect();
    let modified = after
        .iter()
        .filter(|(path, hash)| {
            before.get(*path).is_some_and(|old| {
                old.as_ref()
                    .zip(hash.as_ref())
                    .is_some_and(|(before, after)| before != after)
            })
        })
        .map(|(path, _)| (*path).to_owned())
        .collect();
    CiFileChanges {
        added,
        removed,
        modified,
    }
}

/// Match the deepest module path on directory boundaries, not string prefixes.
fn module_for_path<'a>(dna: &'a RepositoryDna, path: &str) -> Option<&'a str> {
    dna.architecture
        .modules
        .iter()
        .filter(|module| {
            let prefix = module.path.trim_end_matches('/');
            if prefix.is_empty() {
                // The root module owns direct root-level files, not nested files
                // whose inferred module was absent or skipped in an artifact.
                !path.contains('/')
            } else {
                path == prefix
                    || path
                        .strip_prefix(prefix)
                        .is_some_and(|suffix| suffix.starts_with('/'))
            }
        })
        .max_by_key(|module| module.path.trim_end_matches('/').len())
        .map(|module| module.id.as_str())
}

/// One-hop structural impact only, not a transitive or causal prediction.
fn architecture_impact(
    baseline: &RepositoryDna,
    current: &RepositoryDna,
    files: &CiFileChanges,
) -> Option<CiArchitectureImpact> {
    if !baseline.architecture.status.has_results() || !current.architecture.status.has_results() {
        return None;
    }

    let mut touched = BTreeSet::new();
    // Removed paths exist only in the baseline; added paths only in the
    // current snapshot. For modified paths compare both boundary assignments.
    for path in files.added.iter().chain(&files.modified) {
        if let Some(id) = module_for_path(current, path) {
            touched.insert(id.to_owned());
        }
    }
    for path in files.removed.iter().chain(&files.modified) {
        if let Some(id) = module_for_path(baseline, path) {
            touched.insert(id.to_owned());
        }
    }

    // Show the closest module on each side of a file change. Added/removed
    // files are mapped only on the side where the file exists. A missing
    // module mapping remains None rather than guessing ownership.
    let mut file_owners: Vec<CiFileModuleOwner> = files
        .added
        .iter()
        .map(|path| CiFileModuleOwner {
            path: path.clone(),
            baseline_module: None,
            current_module: module_for_path(current, path).map(str::to_owned),
        })
        .chain(files.removed.iter().map(|path| CiFileModuleOwner {
            path: path.clone(),
            baseline_module: module_for_path(baseline, path).map(str::to_owned),
            current_module: None,
        }))
        .chain(files.modified.iter().map(|path| CiFileModuleOwner {
            path: path.clone(),
            baseline_module: module_for_path(baseline, path).map(str::to_owned),
            current_module: module_for_path(current, path).map(str::to_owned),
        }))
        .collect();
    file_owners.sort_by(|a, b| a.path.cmp(&b.path));

    let before: BTreeSet<_> = baseline
        .architecture
        .module_edges
        .iter()
        .map(|edge| (edge.from.as_str(), edge.to.as_str()))
        .collect();
    let after: BTreeSet<_> = current
        .architecture
        .module_edges
        .iter()
        .map(|edge| (edge.from.as_str(), edge.to.as_str()))
        .collect();
    let edge_change = |(from, to): &(&str, &str)| CiModuleEdge {
        from: (*from).to_owned(),
        to: (*to).to_owned(),
    };
    let added_edges = after.difference(&before).map(edge_change).collect();
    let removed_edges = before.difference(&after).map(edge_change).collect();
    let direct_dependents = baseline
        .architecture
        .module_edges
        .iter()
        .chain(&current.architecture.module_edges)
        .filter(|edge| touched.contains(&edge.to) && !touched.contains(&edge.from))
        .map(|edge| edge.from.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();

    Some(CiArchitectureImpact {
        file_owners,
        touched_modules: touched.into_iter().collect(),
        direct_dependents,
        added_edges,
        removed_edges,
    })
}

/// Evaluates an artifact, optionally against a baseline artifact (for example the base
/// branch of a pull request).
pub fn evaluate(
    dna: &RepositoryDna,
    baseline: Option<&RepositoryDna>,
    policy: CiPolicy,
) -> CiOutcome {
    evaluate_baseline_policy(dna, baseline, policy, false)
}

/// Extends a new-only policy to stable active IDs whose severity increased.
/// The option has no effect without a baseline and a new-only policy.
pub fn evaluate_including_escalated(
    dna: &RepositoryDna,
    baseline: &RepositoryDna,
    policy: CiPolicy,
) -> CiOutcome {
    evaluate_baseline_policy(dna, Some(baseline), policy, policy.new_only)
}

fn evaluate_baseline_policy(
    dna: &RepositoryDna,
    baseline: Option<&RepositoryDna>,
    policy: CiPolicy,
    include_escalated: bool,
) -> CiOutcome {
    let active: Vec<_> = dna.findings.iter().filter(|f| !f.is_suppressed()).collect();
    // Suppressed baseline findings are not active; reactivating one is an
    // introduced finding and must be eligible for --new-only policy checks.
    let known: HashSet<&str> = baseline
        .map(|b| {
            b.findings
                .iter()
                .filter(|f| !f.is_suppressed())
                .map(|f| f.id.as_str())
                .collect()
        })
        .unwrap_or_default();
    let new = if baseline.is_some() {
        unique_findings(
            active
                .iter()
                .copied()
                .filter(|f| !known.contains(f.id.as_str())),
        )
    } else {
        Vec::new()
    };
    let escalated = baseline.filter(|_| include_escalated).map(|baseline| {
        let before: BTreeMap<_, _> =
            unique_findings(baseline.findings.iter().filter(|f| !f.is_suppressed()))
                .into_iter()
                .map(|finding| (finding.id.as_str(), finding.severity))
                .collect();
        let mut rows: Vec<_> = unique_findings(active.iter().copied())
            .into_iter()
            .filter_map(|finding| {
                let baseline_severity = *before.get(finding.id.as_str())?;
                (finding.severity > baseline_severity).then_some((finding, baseline_severity))
            })
            .collect();
        rows.sort_by(|(a, _), (b, _)| b.severity.cmp(&a.severity).then_with(|| a.id.cmp(&b.id)));
        rows
    });
    let count = |severity: Severity| active.iter().filter(|f| f.severity == severity).count();
    let mut values = vec![("Repository".to_owned(), dna.identity.name.clone())];
    if let Some(revision) = &dna.analysis_metadata.revision {
        values.push(("Revision".to_owned(), revision.chars().take(12).collect()));
    }

    let changes = if let Some(baseline) = baseline {
        let files = file_changes(baseline, dna);
        values.push((
            "Changed files".to_owned(),
            format!(
                "{} ({} added, {} removed, {} modified)",
                files.added.len() + files.removed.len() + files.modified.len(),
                files.added.len(),
                files.removed.len(),
                files.modified.len()
            ),
        ));
        let current: HashSet<&str> = active.iter().map(|f| f.id.as_str()).collect();
        let resolved = baseline
            .findings
            .iter()
            .filter(|f| !f.is_suppressed() && !current.contains(f.id.as_str()));
        let architecture = architecture_impact(baseline, dna, &files);
        Some(CiChanges {
            files,
            introduced: changed_findings(new.iter().copied()),
            resolved: changed_findings(resolved),
            escalated: escalated.as_ref().map(|rows| {
                rows.iter()
                    .map(|(finding, baseline_severity)| CiFindingEscalation {
                        current: finding_change(finding),
                        baseline_severity: *baseline_severity,
                    })
                    .collect()
            }),
            architecture,
        })
    } else {
        if let Some(recent) = &dna.insights.recent_changes {
            values.push((
                // The window ends at the latest commit, not today.
                format!(
                    "Files changed in the last {} days of history",
                    recent.window_days
                ),
                thousands(recent.files_changed),
            ));
        }
        None
    };

    values.push((
        "Complexity signals".to_owned(),
        active
            .iter()
            .filter(|f| COMPLEXITY_RULES.contains(&f.rule.as_str()))
            .count()
            .to_string(),
    ));
    values.push((
        "Dependency cycles".to_owned(),
        if dna.architecture.status.has_results() {
            dna.architecture.cycles.len().to_string()
        } else {
            "not analyzed".to_owned()
        },
    ));
    values.push((
        "Potential secret candidates".to_owned(),
        if dna.security.status.has_results() {
            dna.security.secrets.len().to_string()
        } else {
            "not analyzed".to_owned()
        },
    ));
    values.push((
        "Tests detected".to_owned(),
        if dna.tests.status.has_results() {
            let with_tests = dna.tests.test_files + dna.tests.inline_test_files;
            if with_tests > 0 {
                format!("yes ({})", counted(with_tests, "file", "files"))
            } else {
                "no".to_owned()
            }
        } else {
            "not analyzed".to_owned()
        },
    ));
    values.push((
        "Findings".to_owned(),
        format!(
            "{} critical, {}, {} attention, {} informational",
            count(Severity::Critical),
            counted(count(Severity::Warning) as u64, "warning", "warnings"),
            count(Severity::Attention),
            count(Severity::Info)
        ),
    ));
    if let Some(changes) = &changes {
        values.push((
            "New findings".to_owned(),
            changes.introduced.len().to_string(),
        ));
        values.push((
            "Resolved findings".to_owned(),
            changes.resolved.len().to_string(),
        ));
        if let Some(escalated) = &changes.escalated {
            values.push((
                "Severity escalations".to_owned(),
                escalated.len().to_string(),
            ));
        }
    }

    let considered = if policy.new_only && baseline.is_some() {
        let mut eligible = new;
        if let Some(escalated) = escalated {
            eligible.extend(escalated.into_iter().map(|(finding, _)| finding));
        }
        eligible
    } else {
        active
    };
    let mut failing: Vec<(Severity, String)> = match policy.fail_on {
        Some(threshold) => considered
            .iter()
            .filter(|f| f.severity >= threshold)
            .map(|f| (f.severity, f.title.clone()))
            .collect(),
        None => Vec::new(),
    };
    failing.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    CiOutcome {
        values,
        failed: !failing.is_empty(),
        failing,
        changes,
    }
}

/// Plain-text summary for terminals and logs.
pub fn text(outcome: &CiOutcome) -> String {
    let width = outcome
        .values
        .iter()
        .map(|(label, _)| label.chars().count())
        .max()
        .unwrap_or(0);
    let mut out = String::from("RepoDNA analysis\n----------------\n");
    for (label, value) in &outcome.values {
        out.push_str(&format!("{label:<width$}  {value}\n"));
    }
    if outcome.failed {
        out.push_str(&format!(
            "\nFailing: {} finding(s) at or above the configured severity:\n",
            outcome.failing.len()
        ));
        for (severity, title) in outcome.failing.iter().take(20) {
            out.push_str(&format!("  [{}] {title}\n", severity.label()));
        }
    }
    out.push_str("\nFindings are analysis signals backed by evidence, not formal guarantees.\n");
    out
}

// Each list has a hard limit: CI summaries must remain reviewable even when
// analyzing large repositories. Escape repository-controlled text in all cases.
fn markdown_entries(out: &mut String, title: &str, entries: impl ExactSizeIterator<Item = String>) {
    const LIMIT: usize = 10;
    const MAX_CHARS: usize = 180;
    let total = entries.len();
    if total == 0 {
        return;
    }
    out.push_str(&format!("\n**{title} ({total})**\n\n"));
    for value in entries.take(LIMIT) {
        let excerpt: String = value.chars().take(MAX_CHARS).collect();
        out.push_str("- ");
        out.push_str(&crate::text::escape_markdown(&excerpt));
        if value.chars().count() > MAX_CHARS {
            out.push('…');
        }
        out.push('\n');
    }
    if total > LIMIT {
        out.push_str(&format!("- … and {} more\n", total - LIMIT));
    }
}

/// A bounded Markdown review hint, not a claim that the path is the
/// finding's exact evidence location. Complete paths remain in the JSON delta.
fn review_finding_entry(finding: &CiFindingChange) -> String {
    let mut summary = format!(
        "{} [{}; {}] ({})",
        finding.title,
        finding.severity.label(),
        finding.rule,
        finding.id
    );
    if let Some(first_path) = finding.paths.first() {
        summary.push_str(" — path: ");
        summary.push_str(first_path);
        if finding.paths.len() > 1 {
            summary.push_str(&format!(" (+{} more paths)", finding.paths.len() - 1));
        }
    }
    summary
}

/// Markdown summary, for example for $GITHUB_STEP_SUMMARY.
pub fn markdown(outcome: &CiOutcome) -> String {
    let mut out = String::from("### RepoDNA analysis\n\n| Signal | Value |\n| --- | --- |\n");
    for (label, value) in &outcome.values {
        out.push_str(&format!(
            "| {} | {} |\n",
            crate::text::escape_markdown(label),
            crate::text::escape_markdown(value)
        ));
    }
    if let Some(changes) = &outcome.changes {
        out.push_str("\n#### Baseline impact\n\n");
        out.push_str(&format!(
            "- Files: {} added, {} removed, {} modified\n",
            changes.files.added.len(),
            changes.files.removed.len(),
            changes.files.modified.len()
        ));
        out.push_str(&format!(
            "- Findings: {} introduced, {} resolved\n",
            changes.introduced.len(),
            changes.resolved.len()
        ));
        if let Some(architecture) = &changes.architecture {
            out.push_str(&format!(
                "- Modules: {} touched, {} immediate dependents\n",
                architecture.touched_modules.len(),
                architecture.direct_dependents.len()
            ));
        } else {
            out.push_str("- Module impact: not analyzed in both snapshots\n");
        }
        markdown_entries(&mut out, "Added files", changes.files.added.iter().cloned());
        markdown_entries(
            &mut out,
            "Removed files",
            changes.files.removed.iter().cloned(),
        );
        markdown_entries(
            &mut out,
            "Modified files",
            changes.files.modified.iter().cloned(),
        );
        markdown_entries(
            &mut out,
            "Introduced findings",
            changes.introduced.iter().map(review_finding_entry),
        );
        markdown_entries(
            &mut out,
            "Resolved findings",
            changes.resolved.iter().map(review_finding_entry),
        );
        if let Some(escalated) = &changes.escalated {
            markdown_entries(
                &mut out,
                "Severity escalations",
                escalated.iter().map(|row| {
                    format!(
                        "{} (baseline severity: {})",
                        review_finding_entry(&row.current),
                        row.baseline_severity.label()
                    )
                }),
            );
        }
        if let Some(architecture) = &changes.architecture {
            markdown_entries(
                &mut out,
                "Touched modules",
                architecture.touched_modules.iter().cloned(),
            );
            markdown_entries(
                &mut out,
                "Changed file module owners",
                architecture.file_owners.iter().map(|owner| {
                    format!(
                        "{}: {} → {}",
                        owner.path,
                        owner.baseline_module.as_deref().unwrap_or("(not mapped)"),
                        owner.current_module.as_deref().unwrap_or("(not mapped)")
                    )
                }),
            );
            markdown_entries(
                &mut out,
                "Immediate dependents",
                architecture.direct_dependents.iter().cloned(),
            );
            markdown_entries(
                &mut out,
                "Added module edges",
                architecture
                    .added_edges
                    .iter()
                    .map(|edge| format!("{} → {}", edge.from, edge.to)),
            );
            markdown_entries(
                &mut out,
                "Removed module edges",
                architecture
                    .removed_edges
                    .iter()
                    .map(|edge| format!("{} → {}", edge.from, edge.to)),
            );
        }
        out.push_str("\n_Impact reflects observed snapshots, not proven causation. Paths and finding titles may contain sensitive repository content._\n");
    }
    if outcome.failed {
        out.push_str(&format!(
            "\n**Failing:** {} finding(s) at or above the configured severity.\n\n",
            outcome.failing.len()
        ));
        for (severity, title) in outcome.failing.iter().take(20) {
            out.push_str(&format!(
                "- {}: {}\n",
                severity.label(),
                crate::text::escape_markdown(title)
            ));
        }
    }
    out.push_str("\n_Findings are analysis signals backed by evidence, not formal guarantees._\n");
    out
}

/// Machine-readable summary.
pub fn json(outcome: &CiOutcome) -> serde_json::Value {
    let values: serde_json::Map<String, serde_json::Value> = outcome
        .values
        .iter()
        .map(|(label, value)| (label.clone(), serde_json::Value::String(value.clone())))
        .collect();
    let mut result = serde_json::json!({
        "summary": values,
        "failed": outcome.failed,
        "failing": outcome.failing.iter().map(|(severity, title)| serde_json::json!({
            "severity": severity.label(),
            "title": title,
        })).collect::<Vec<_>>(),
    });
    if let Some(changes) = &outcome.changes {
        let finding_json = |f: &CiFindingChange| {
            serde_json::json!({
                "id": f.id,
                "rule": f.rule,
                "severity": f.severity,
                "title": f.title,
                "paths": f.paths,
            })
        };
        result["changes"] = serde_json::json!({
            "files": {
                "added": changes.files.added,
                "removed": changes.files.removed,
                "modified": changes.files.modified,
            },
            "findings": {
                "introduced": changes.introduced.iter().map(finding_json).collect::<Vec<_>>(),
                "resolved": changes.resolved.iter().map(finding_json).collect::<Vec<_>>(),
            }
        });
        if let Some(escalated) = &changes.escalated {
            result["changes"]["findings"]["escalated"] = serde_json::json!(
                escalated
                    .iter()
                    .map(|row| {
                        let mut current = finding_json(&row.current);
                        current["baselineSeverity"] = serde_json::json!(row.baseline_severity);
                        current
                    })
                    .collect::<Vec<_>>()
            );
        }
        if let Some(architecture) = &changes.architecture {
            let edge_json = |edge: &CiModuleEdge| {
                serde_json::json!({
                    "from": edge.from,
                    "to": edge.to,
                })
            };
            result["changes"]["architecture"] = serde_json::json!({
                "touchedModules": architecture.touched_modules,
                "fileOwners": architecture.file_owners.iter().map(|owner| serde_json::json!({
                    "path": owner.path,
                    "baselineModule": owner.baseline_module,
                    "currentModule": owner.current_module,
                })).collect::<Vec<_>>(),
                "directDependents": architecture.direct_dependents,
                "moduleEdges": {
                    "added": architecture.added_edges.iter().map(edge_json).collect::<Vec<_>>(),
                    "removed": architecture.removed_edges.iter().map(edge_json).collect::<Vec<_>>(),
                }
            });
        }
    }
    result
}

fn escape_data(text: &str) -> String {
    text.replace('%', "%25")
        .replace('\r', "%0D")
        .replace('\n', "%0A")
}

fn escape_property(text: &str) -> String {
    escape_data(text).replace(':', "%3A").replace(',', "%2C")
}

/// GitHub Actions workflow commands that annotate findings of at least `minimum` severity
/// on the files they concern.
pub fn github_annotations(dna: &RepositoryDna, minimum: Severity) -> Vec<String> {
    github_annotations_for_changes(dna, minimum, None)
}

/// GitHub annotations optionally limited to introduced findings from a baseline comparison.
///
/// `None` preserves the full annotation set; `Some(&[])` deliberately emits no
/// annotations. The limit applies after filtering so unchanged findings cannot
/// consume the annotation budget. Suppressed findings remain excluded.
pub fn github_annotations_for_changes(
    dna: &RepositoryDna,
    minimum: Severity,
    introduced: Option<&[CiFindingChange]>,
) -> Vec<String> {
    let allowed = introduced.map(|changes| {
        changes
            .iter()
            .map(|finding| finding.id.as_str())
            .collect::<HashSet<_>>()
    });
    // When an impact delta is supplied, annotations must describe the same
    // highest-severity record selected for the JSON and failure policy.
    let mut baseline_candidates =
        introduced.map(|_| unique_findings(dna.findings.iter().filter(|f| !f.is_suppressed())));
    if let Some(candidates) = &mut baseline_candidates {
        candidates.sort_by(|a, b| b.severity.cmp(&a.severity).then_with(|| a.id.cmp(&b.id)));
    }
    let candidates = baseline_candidates.unwrap_or_else(|| dna.findings.iter().collect());
    let mut seen = HashSet::new();
    candidates
        .into_iter()
        .filter(|finding| {
            !finding.is_suppressed()
                && finding.severity >= minimum
                && allowed
                    .as_ref()
                    .is_none_or(|ids| ids.contains(finding.id.as_str()))
                && seen.insert(finding.id.as_str())
        })
        .take(50)
        .map(|finding| {
            let command = match finding.severity {
                Severity::Critical | Severity::Warning => "warning",
                Severity::Attention | Severity::Info => "notice",
            };
            let location = finding.evidence.iter().find_map(|evidence| {
                let path = evidence.path()?;
                let line = match evidence {
                    repodna_core::evidence::Evidence::File { line, .. } => *line,
                    repodna_core::evidence::Evidence::Symbol { line, .. } => *line,
                    _ => None,
                };
                Some((path.to_owned(), line))
            });
            let mut properties = vec![format!(
                "title={}",
                escape_property(&format!("RepoDNA: {}", finding.rule))
            )];
            if let Some((path, line)) = location {
                properties.push(format!("file={}", escape_property(&path)));
                if let Some(line) = line {
                    properties.push(format!("line={line}"));
                }
            }
            format!(
                "::{command} {}::{}",
                properties.join(","),
                escape_data(&format!("{}. {}", finding.title, finding.summary))
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use repodna_core::confidence::Confidence;
    use repodna_core::evidence::Evidence;
    use repodna_core::finding::{Finding, FindingCategory};
    use repodna_core::model::SectionStatus;
    use repodna_core::model::architecture::{ModuleEdge, ModuleKind, ModuleRecord};
    use repodna_core::model::identity::RepositoryIdentity;
    use repodna_core::model::metadata::AnalysisMetadata;
    use repodna_core::model::structure::{FileCategory, FileRecord};

    fn finding(subject: &str, severity: Severity) -> Finding {
        Finding::new(
            "architecture.cycle",
            subject,
            FindingCategory::Architecture,
            severity,
            Confidence::High,
            format!("Cycle {subject}"),
        )
        .summary("a, b\ncycle 100%")
        .evidence(Evidence::line("src/a.rs", 7))
    }

    fn artifact(findings: Vec<Finding>, files: &[(&str, &str)]) -> RepositoryDna {
        let mut dna = RepositoryDna::new(
            RepositoryIdentity {
                name: "widget".into(),
                ..RepositoryIdentity::default()
            },
            AnalysisMetadata::default(),
        );
        dna.findings = findings;
        dna.tests.status = SectionStatus::Analyzed;
        dna.tests.test_files = 3;
        dna.structure.files = files
            .iter()
            .map(|(path, hash)| {
                let mut record = FileRecord::new(*path, FileCategory::Source, 1);
                record.hash = Some((*hash).to_owned());
                record
            })
            .collect();
        dna
    }

    #[test]
    fn markdown_baseline_impact_is_bounded_and_escapes_repository_text() {
        let outcome = CiOutcome {
            values: vec![("Repository".to_owned(), "widget".to_owned())],
            failing: Vec::new(),
            failed: false,
            changes: Some(CiChanges {
                files: CiFileChanges {
                    added: (0..12).map(|i| format!("src/file-{i:02}.rs")).collect(),
                    removed: vec!["deleted.rs".to_owned()],
                    modified: vec!["src/changed.rs".to_owned()],
                },
                introduced: vec![CiFindingChange {
                    id: "unstable-id".to_owned(),
                    rule: "quality.long-function".to_owned(),
                    severity: Severity::Warning,
                    title: "name|<img src=x>\n## suspicious".to_owned(),
                    paths: vec!["src/file-00.rs".to_owned()],
                }],
                resolved: Vec::new(),
                escalated: None,
                architecture: Some(CiArchitectureImpact {
                    file_owners: Vec::new(),
                    touched_modules: vec!["core".to_owned()],
                    direct_dependents: vec!["consumer".to_owned()],
                    added_edges: vec![CiModuleEdge {
                        from: "consumer".to_owned(),
                        to: "core".to_owned(),
                    }],
                    removed_edges: Vec::new(),
                }),
            }),
        };
        let report = markdown(&outcome);
        assert!(report.contains("#### Baseline impact"));
        assert!(report.contains("12 added, 1 removed, 1 modified"));
        assert!(report.contains("Introduced findings (1)"));
        assert!(report.contains("Immediate dependents (1)"));
        assert!(report.contains("consumer → core"));
        assert!(report.contains("… and 2 more"));
        assert!(!report.contains("src/file-11.rs"));
        assert!(!report.contains("name|<img"));
        assert!(report.contains(r"name\|\<img src=x\>"));
        assert!(!report.contains("\n## suspicious"));
        assert!(report.contains("not proven causation"));
    }

    #[test]
    fn markdown_finding_deltas_include_bounded_escaped_path_hints() {
        let baseline = artifact(
            vec![finding("resolved", Severity::Attention).path("old/file.rs")],
            &[],
        );
        let current = artifact(
            vec![
                finding("introduced", Severity::Warning)
                    .path("src/[review]|file.rs")
                    .path("src/second.rs"),
                finding("unmapped", Severity::Info),
            ],
            &[],
        );
        let summary = markdown(&evaluate(&current, Some(&baseline), CiPolicy::default()));
        assert!(summary.contains("Introduced findings (2)"));
        assert!(summary.contains("path: src/\\[review\\]\\|file.rs (+1 more paths)"));
        assert!(summary.contains("path: old/file.rs"));
        assert!(!summary.contains("src/second.rs"));
        assert!(summary.contains("Cycle unmapped"));
    }

    #[test]
    fn markdown_without_baseline_keeps_original_summary() {
        let outcome = evaluate(
            &artifact(vec![finding("existing", Severity::Info)], &[]),
            None,
            CiPolicy::default(),
        );
        let report = markdown(&outcome);
        assert!(report.contains("### RepoDNA analysis"));
        assert!(!report.contains("#### Baseline impact"));
        assert!(!report.contains("Touched modules"));
    }

    #[test]
    fn summarizes_and_applies_the_policy() {
        let dna = artifact(
            vec![
                finding("a", Severity::Warning),
                finding("b", Severity::Info),
            ],
            &[],
        );
        let passing = evaluate(&dna, None, CiPolicy::default());
        assert!(!passing.failed);
        let summary = text(&passing);
        assert!(summary.contains("Tests detected"));
        assert!(summary.contains("yes (3 files)"));
        assert!(summary.contains("1 warning"));
        let failing = evaluate(
            &dna,
            None,
            CiPolicy {
                fail_on: Some(Severity::Warning),
                new_only: false,
            },
        );
        assert!(failing.failed);
        assert_eq!(failing.failing.len(), 1);
        assert!(markdown(&failing).contains("**Failing:** 1 finding(s)"));
        assert_eq!(json(&failing)["failed"], true);
    }

    #[test]
    fn counts_recent_files_up_to_the_latest_commit() {
        let mut dna = artifact(Vec::new(), &[]);
        dna.insights.recent_changes = Some(repodna_core::model::insights::RecentChanges {
            window_days: 90,
            files_changed: 12,
            ..Default::default()
        });
        let summary = text(&evaluate(&dna, None, CiPolicy::default()));
        // The window ends at the latest commit, which can be long ago.
        assert!(
            summary.contains("Files changed in the last 90 days of history"),
            "{summary}"
        );
    }

    #[test]
    fn unknown_file_hashes_never_create_false_modified_signals() {
        let mut baseline = artifact(
            Vec::new(),
            &[
                ("src/changed.rs", "old"),
                ("src/known_to_unknown.rs", "old"),
                ("src/unknown_to_known.rs", "missing"),
                ("src/both_unknown.rs", "missing"),
            ],
        );
        let mut current = artifact(
            Vec::new(),
            &[
                ("src/changed.rs", "new"),
                ("src/known_to_unknown.rs", "missing"),
                ("src/unknown_to_known.rs", "new"),
                ("src/both_unknown.rs", "missing"),
            ],
        );
        for path in ["src/unknown_to_known.rs", "src/both_unknown.rs"] {
            baseline
                .structure
                .files
                .iter_mut()
                .find(|file| file.path == path)
                .unwrap()
                .hash = None;
        }
        for path in ["src/known_to_unknown.rs", "src/both_unknown.rs"] {
            current
                .structure
                .files
                .iter_mut()
                .find(|file| file.path == path)
                .unwrap()
                .hash = None;
        }
        let outcome = evaluate(&current, Some(&baseline), CiPolicy::default());
        assert_eq!(
            json(&outcome)["changes"]["files"]["modified"],
            serde_json::json!(["src/changed.rs"])
        );
        assert_eq!(
            json(&outcome)["summary"]["Changed files"],
            "1 (0 added, 0 removed, 1 modified)"
        );
    }

    #[test]
    fn duplicate_file_paths_have_order_independent_conservative_deltas() {
        let before = [
            ("src/ambiguous-baseline.rs", "old"),
            ("src/ambiguous-baseline.rs", "conflicting"),
            ("src/ambiguous-current.rs", "old"),
            ("src/known-duplicate.rs", "old"),
            ("src/known-duplicate.rs", "old"),
            ("src/real-change.rs", "old"),
            ("src/old-name.rs", "same-content"),
        ];
        let after = [
            ("src/ambiguous-baseline.rs", "new"),
            ("src/ambiguous-current.rs", "new"),
            ("src/ambiguous-current.rs", "conflicting"),
            ("src/known-duplicate.rs", "new"),
            ("src/known-duplicate.rs", "new"),
            ("src/real-change.rs", "new"),
            ("src/new-name.rs", "same-content"),
        ];
        let baseline = artifact(Vec::new(), &before);
        let current = artifact(Vec::new(), &after);
        let mut reversed_baseline = artifact(Vec::new(), &before);
        reversed_baseline.structure.files.reverse();
        let mut reversed_current = artifact(Vec::new(), &after);
        reversed_current.structure.files.reverse();

        for (baseline, current) in [
            (&baseline, &current),
            (&reversed_baseline, &reversed_current),
        ] {
            let outcome = evaluate(current, Some(baseline), CiPolicy::default());
            let changes = &json(&outcome)["changes"]["files"];
            assert_eq!(
                changes["modified"],
                serde_json::json!(["src/known-duplicate.rs", "src/real-change.rs"])
            );
            assert_eq!(changes["added"], serde_json::json!(["src/new-name.rs"]));
            assert_eq!(changes["removed"], serde_json::json!(["src/old-name.rs"]));
            assert_eq!(
                json(&outcome)["summary"]["Changed files"],
                "4 (1 added, 1 removed, 2 modified)"
            );
        }
    }

    #[test]
    fn duplicate_file_paths_with_missing_hashes_remain_unknown() {
        let mut baseline = artifact(
            Vec::new(),
            &[
                ("src/uncertain-before.rs", "old"),
                ("src/uncertain-before.rs", "old"),
            ],
        );
        baseline.structure.files[1].hash = None;
        let mut current = artifact(
            Vec::new(),
            &[
                ("src/uncertain-before.rs", "new"),
                ("src/uncertain-after.rs", "new"),
                ("src/uncertain-after.rs", "new"),
            ],
        );
        current.structure.files[2].hash = None;
        let baseline_after = artifact(Vec::new(), &[("src/uncertain-after.rs", "old")]);

        // The missing hash prevents a false modification, whether the
        // duplicate appears in the baseline or in the current artifact.
        let changes = file_changes(&baseline, &current);
        assert!(changes.modified.is_empty());
        let changes = file_changes(&baseline_after, &current);
        assert!(changes.modified.is_empty());
    }

    #[test]
    fn compares_with_a_baseline() {
        let baseline = artifact(
            vec![
                finding("a", Severity::Warning),
                finding("old", Severity::Warning),
            ],
            &[("a.rs", "1"), ("gone.rs", "2")],
        );
        let current = artifact(
            vec![
                finding("a", Severity::Warning),
                finding("new", Severity::Warning),
            ],
            &[("a.rs", "9"), ("added.rs", "3")],
        );
        let outcome = evaluate(
            &current,
            Some(&baseline),
            CiPolicy {
                fail_on: Some(Severity::Warning),
                new_only: true,
            },
        );
        let values: BTreeMap<&str, &str> = outcome
            .values
            .iter()
            .map(|(l, v)| (l.as_str(), v.as_str()))
            .collect();
        assert_eq!(
            values["Changed files"],
            "3 (1 added, 1 removed, 1 modified)"
        );
        assert_eq!(values["New findings"], "1");
        assert_eq!(values["Resolved findings"], "1");
        assert_eq!(
            outcome.failing,
            vec![(Severity::Warning, "Cycle new".to_owned())]
        );
    }

    #[test]
    fn new_only_annotations_skip_known_findings_and_preserve_reactivated_findings() {
        let mut previously_suppressed = finding("reactivated", Severity::Warning);
        previously_suppressed.suppressed = Some(repodna_core::finding::Suppression {
            reason: "Reviewed in baseline".to_owned(),
            source: "repodna.toml".to_owned(),
        });
        let baseline = artifact(
            vec![finding("known", Severity::Warning), previously_suppressed],
            &[],
        );
        let current = artifact(
            vec![
                finding("known", Severity::Warning),
                finding("reactivated", Severity::Warning),
                finding("new", Severity::Critical),
                finding("low", Severity::Attention),
            ],
            &[],
        );
        let impact = evaluate(
            &current,
            Some(&baseline),
            CiPolicy {
                fail_on: Some(Severity::Warning),
                new_only: true,
            },
        );
        let introduced = &impact.changes.as_ref().unwrap().introduced;
        let messages =
            github_annotations_for_changes(&current, Severity::Warning, Some(introduced));
        assert_eq!(messages.len(), 2);
        assert!(
            messages
                .iter()
                .any(|text| text.contains("Cycle reactivated"))
        );
        assert!(messages.iter().any(|text| text.contains("Cycle new")));
        assert!(!messages.iter().any(|text| text.contains("Cycle known")));
        assert!(!messages.iter().any(|text| text.contains("Cycle low")));
        assert_eq!(
            github_annotations_for_changes(&current, Severity::Warning, Some(&[])).len(),
            0
        );
        assert_eq!(github_annotations(&current, Severity::Warning).len(), 3);
    }

    #[test]
    fn newly_introduced_findings_get_the_entire_annotation_budget() {
        let existing: Vec<_> = (0..60)
            .map(|number| finding(&format!("known-{number}"), Severity::Warning))
            .collect();
        let baseline = artifact(existing.clone(), &[]);
        let mut current_findings = existing;
        current_findings
            .extend((0..55).map(|number| finding(&format!("new-{number}"), Severity::Warning)));
        let current = artifact(current_findings, &[]);
        let impact = evaluate(&current, Some(&baseline), CiPolicy::default());
        let introduced = &impact.changes.as_ref().unwrap().introduced;
        let annotations =
            github_annotations_for_changes(&current, Severity::Warning, Some(introduced));
        assert_eq!(annotations.len(), 50);
        assert!(annotations.iter().all(|text| text.contains("Cycle new-")));
    }

    #[test]
    fn escapes_workflow_commands() {
        let dna = artifact(vec![finding("a,b", Severity::Warning)], &[]);
        let annotations = github_annotations(&dna, Severity::Attention);
        assert_eq!(annotations.len(), 1);
        let line = &annotations[0];
        assert!(
            line.starts_with(
                "::warning title=RepoDNA%3A architecture.cycle,file=src/a.rs,line=7::"
            )
        );
        assert!(line.contains("a, b%0Acycle 100%25"));
        assert!(!line.contains('\n'));
    }

    #[test]
    fn machine_readable_baseline_impact_is_stable_and_identifiable() {
        let baseline = artifact(
            vec![
                finding("old", Severity::Attention).path("src/old.rs"),
                finding("same", Severity::Info),
            ],
            &[("z.rs", "1"), ("gone.rs", "2"), ("same.rs", "1")],
        );
        let current = artifact(
            vec![
                finding("same", Severity::Info),
                finding("new-low", Severity::Attention).path("src/new.rs"),
                finding("new-high", Severity::Critical).path("src/important.rs"),
            ],
            &[
                ("new.rs", "1"),
                ("a.rs", "1"),
                ("z.rs", "2"),
                ("same.rs", "1"),
            ],
        );
        let outcome = evaluate(
            &current,
            Some(&baseline),
            CiPolicy {
                fail_on: Some(Severity::Warning),
                new_only: true,
            },
        );
        let report = json(&outcome);
        assert_eq!(
            report["changes"]["files"]["added"],
            serde_json::json!(["a.rs", "new.rs"])
        );
        assert_eq!(
            report["changes"]["files"]["removed"],
            serde_json::json!(["gone.rs"])
        );
        assert_eq!(
            report["changes"]["files"]["modified"],
            serde_json::json!(["z.rs"])
        );
        assert_eq!(report["summary"]["New findings"], "2");
        assert_eq!(report["summary"]["Resolved findings"], "1");
        assert_eq!(
            report["changes"]["findings"]["introduced"][0]["severity"],
            "critical"
        );
        assert_eq!(
            report["changes"]["findings"]["introduced"][0]["paths"][0],
            "src/important.rs"
        );
        assert_eq!(
            report["changes"]["findings"]["introduced"][1]["id"],
            finding("new-low", Severity::Attention).id
        );
        assert_eq!(
            report["changes"]["findings"]["resolved"][0]["id"],
            finding("old", Severity::Attention).id
        );
        assert!(outcome.failed);
        assert_eq!(outcome.failing.len(), 1);
    }

    #[test]
    fn suppressed_baseline_finding_is_introduced_when_reactivated() {
        let mut suppressed = finding("reactivated", Severity::Warning);
        suppressed.suppressed = Some(repodna_core::finding::Suppression {
            reason: "Previously reviewed".to_owned(),
            source: "repodna.toml".to_owned(),
        });
        let baseline = artifact(vec![suppressed], &[]);
        let current = artifact(vec![finding("reactivated", Severity::Warning)], &[]);
        let outcome = evaluate(
            &current,
            Some(&baseline),
            CiPolicy {
                fail_on: Some(Severity::Warning),
                new_only: true,
            },
        );
        assert_eq!(outcome.changes.as_ref().unwrap().introduced.len(), 1);
        assert!(outcome.changes.as_ref().unwrap().resolved.is_empty());
        assert!(outcome.failed);
    }

    #[test]
    fn no_baseline_keeps_existing_json_contract_without_changes() {
        let outcome = evaluate(
            &artifact(vec![finding("single", Severity::Info)], &[]),
            None,
            CiPolicy::default(),
        );
        assert!(outcome.changes.is_none());
        assert!(json(&outcome).get("changes").is_none());
        assert!(json(&outcome).get("summary").is_some());
    }

    #[test]
    fn duplicate_new_ids_select_highest_severity_for_policy_json_and_annotations() {
        let mut low = finding("duplicate", Severity::Info).path("src/low.rs");
        low.title = "Low severity variant".to_owned();
        let mut high = finding("duplicate", Severity::Critical).path("src/high.rs");
        high.title = "Critical variant".to_owned();
        let baseline = artifact(Vec::new(), &[]);
        let policy = CiPolicy {
            fail_on: Some(Severity::Warning),
            new_only: true,
        };

        let first = artifact(vec![low.clone(), high.clone()], &[]);
        let reversed = artifact(vec![high, low], &[]);
        let expected = json(&evaluate(&first, Some(&baseline), policy));
        for current in [&first, &reversed] {
            let outcome = evaluate(current, Some(&baseline), policy);
            assert_eq!(json(&outcome), expected);
            assert!(outcome.failed);
            assert_eq!(
                outcome.failing,
                vec![(Severity::Critical, "Critical variant".to_owned())]
            );
            assert_eq!(outcome.changes.as_ref().unwrap().introduced.len(), 1);
            let messages = github_annotations_for_changes(
                current,
                Severity::Info,
                Some(&outcome.changes.as_ref().unwrap().introduced),
            );
            assert_eq!(messages.len(), 1);
            assert!(messages[0].starts_with("::warning "));
            assert!(messages[0].contains("Critical variant"));
        }
        assert_eq!(
            expected["changes"]["findings"]["introduced"][0]["severity"],
            "critical"
        );
        assert_eq!(
            expected["changes"]["findings"]["introduced"][0]["paths"],
            serde_json::json!(["src/high.rs"])
        );
    }

    #[test]
    fn duplicate_resolved_ids_have_stable_severity_and_tie_breaks() {
        let mut later = finding("duplicate", Severity::Warning);
        later.title = "Z variant".to_owned();
        let mut earlier = later.clone();
        earlier.title = "A variant".to_owned();
        let current = artifact(Vec::new(), &[]);
        let left = artifact(vec![later.clone(), earlier.clone()], &[]);
        let right = artifact(vec![earlier, later], &[]);
        let left_json = json(&evaluate(&current, Some(&left), CiPolicy::default()));
        let right_json = json(&evaluate(&current, Some(&right), CiPolicy::default()));
        assert_eq!(
            left_json["changes"]["findings"]["resolved"],
            right_json["changes"]["findings"]["resolved"]
        );
        assert_eq!(
            left_json["changes"]["findings"]["resolved"][0]["title"],
            "A variant"
        );
    }

    #[test]
    fn repeated_imported_finding_ids_do_not_duplicate_delta_counts() {
        let duplicate = finding("repeat", Severity::Warning);
        let current = artifact(vec![duplicate.clone(), duplicate], &[]);
        let baseline = artifact(Vec::new(), &[]);
        let outcome = evaluate(&current, Some(&baseline), CiPolicy::default());
        assert_eq!(outcome.changes.as_ref().unwrap().introduced.len(), 1);
        assert!(text(&outcome).contains("New findings"));
    }

    #[test]
    fn escalated_policy_compares_maximum_active_severity_and_keeps_legacy_output() {
        let mut suppressed_critical = finding("raised", Severity::Critical);
        suppressed_critical.suppressed = Some(repodna_core::finding::Suppression {
            reason: "Old suppression".to_owned(),
            source: "repodna.toml".to_owned(),
        });
        let baseline = artifact(
            vec![
                finding("raised", Severity::Info),
                finding("raised", Severity::Attention),
                suppressed_critical,
                finding("held", Severity::Warning),
                finding("lowered", Severity::Critical),
                finding("absent", Severity::Warning),
            ],
            &[],
        );
        let current = artifact(
            vec![
                finding("raised", Severity::Info),
                finding("raised", Severity::Warning),
                finding("held", Severity::Info),
                finding("held", Severity::Warning),
                finding("lowered", Severity::Warning),
                finding("new", Severity::Info),
            ],
            &[],
        );
        let policy = CiPolicy {
            fail_on: Some(Severity::Warning),
            new_only: true,
        };
        let old = evaluate(&current, Some(&baseline), policy);
        assert!(!old.failed);
        assert!(json(&old)["changes"]["findings"].get("escalated").is_none());
        assert!(!markdown(&old).contains("Severity escalations"));

        let delta = evaluate_including_escalated(&current, &baseline, policy);
        let data = json(&delta);
        let changes = delta.changes.as_ref().expect("baseline comparison");
        assert_eq!(changes.introduced.len(), 1);
        assert_eq!(changes.resolved.len(), 1);
        assert_eq!(
            delta.failing,
            vec![(Severity::Warning, "Cycle raised".to_owned())]
        );
        assert_eq!(
            data["changes"]["findings"]["escalated"][0]["severity"],
            "warning"
        );
        assert_eq!(
            data["changes"]["findings"]["escalated"][0]["baselineSeverity"],
            "attention"
        );
        assert_eq!(data["summary"]["Severity escalations"], "1");
        assert!(markdown(&delta).contains("baseline severity: Attention"));

        let eligible = changes.eligible_findings();
        assert_eq!(eligible.len(), 2);
        let annotations =
            github_annotations_for_changes(&current, Severity::Warning, Some(eligible.as_ref()));
        assert_eq!(annotations.len(), 1);
        assert!(annotations[0].contains("Cycle raised"));
        let sarif = crate::sarif::sarif_for_eligible_changes(&current, eligible.as_ref());
        let results = sarif["runs"][0]["results"]
            .as_array()
            .expect("SARIF results");
        assert_eq!(results.len(), 2);
        assert_eq!(results[0]["message"]["text"], "Cycle raised");
        assert_eq!(results[0]["level"], "warning");
        assert_eq!(results[1]["message"]["text"], "Cycle new");

        let unscoped = evaluate_including_escalated(
            &current,
            &baseline,
            CiPolicy {
                new_only: false,
                ..policy
            },
        );
        assert_eq!(
            unscoped,
            evaluate(
                &current,
                Some(&baseline),
                CiPolicy {
                    new_only: false,
                    ..policy
                }
            )
        );

        let mut reversed_current = current.clone();
        reversed_current.findings.reverse();
        let mut reversed_baseline = baseline.clone();
        reversed_baseline.findings.reverse();
        assert_eq!(
            data,
            json(&evaluate_including_escalated(
                &reversed_current,
                &reversed_baseline,
                policy
            ))
        );
    }

    #[test]
    fn escalated_policy_handles_empty_delta_and_observed_suppressions() {
        let mut old_suppressed = finding("reactivated", Severity::Critical);
        let mut new_suppressed = finding("suppressed-now", Severity::Critical);
        let suppression = repodna_core::finding::Suppression {
            reason: "Reviewed".to_owned(),
            source: "repodna.toml".to_owned(),
        };
        old_suppressed.suppressed = Some(suppression.clone());
        new_suppressed.suppressed = Some(suppression);
        let baseline = artifact(
            vec![old_suppressed, finding("suppressed-now", Severity::Info)],
            &[],
        );
        let current = artifact(
            vec![finding("reactivated", Severity::Warning), new_suppressed],
            &[],
        );
        let policy = CiPolicy {
            fail_on: Some(Severity::Critical),
            new_only: true,
        };
        let delta = evaluate_including_escalated(&current, &baseline, policy);
        let changes = delta.changes.as_ref().unwrap();
        assert_eq!(changes.escalated, Some(Vec::new()));
        assert_eq!(
            changes.introduced[0].id,
            finding("reactivated", Severity::Warning).id
        );
        assert_eq!(
            changes.resolved[0].id,
            finding("suppressed-now", Severity::Info).id
        );
        assert!(!delta.failed);
        assert_eq!(
            json(&delta)["changes"]["findings"]["escalated"],
            serde_json::json!([])
        );
    }

    fn module(id: &str, path: &str) -> ModuleRecord {
        ModuleRecord {
            id: id.to_owned(),
            name: id.to_owned(),
            path: path.to_owned(),
            kind: ModuleKind::Directory,
            language: None,
            files: 1,
            code_lines: 1,
            fan_in: 0,
            fan_out: 0,
            instability: 0.0,
            centrality: 0.0,
            layer: None,
            inferred: true,
            confidence: Confidence::High,
            importance: Vec::new(),
            external_dependencies: Vec::new(),
            evidence: Vec::new(),
        }
    }

    fn module_edge(from: &str, to: &str) -> ModuleEdge {
        ModuleEdge {
            from: from.to_owned(),
            to: to.to_owned(),
            weight: 1,
            confidence: Confidence::High,
            samples: Vec::new(),
        }
    }

    #[test]
    fn baseline_impact_links_changed_paths_to_closest_modules_and_adjacent_edges() {
        let mut baseline = artifact(
            Vec::new(),
            &[
                ("src/core/a.rs", "a"),
                ("removed/old.rs", "old"),
                ("src2/keep.rs", "same"),
            ],
        );
        let mut current = artifact(
            Vec::new(),
            &[
                ("src/core/a.rs", "b"),
                ("src/core/new.rs", "new"),
                ("src2/keep.rs", "same"),
            ],
        );
        let modules = vec![
            module("src", "src"),
            module("src/core", "src/core"),
            module("src2", "src2"),
            module("removed", "removed"),
            module("consumer", "consumer"),
        ];
        baseline.architecture.status = SectionStatus::Analyzed;
        baseline.architecture.modules.clone_from(&modules);
        baseline.architecture.module_edges = vec![
            module_edge("consumer", "src/core"),
            module_edge("src2", "removed"),
        ];
        current.architecture.status = SectionStatus::Analyzed;
        current.architecture.modules = modules;
        current.architecture.module_edges = vec![
            module_edge("consumer", "src/core"),
            module_edge("src2", "src/core"),
        ];
        let outcome = evaluate(&current, Some(&baseline), CiPolicy::default());
        let report = json(&outcome);
        let architecture = &report["changes"]["architecture"];
        assert_eq!(
            architecture["touchedModules"],
            serde_json::json!(["removed", "src/core"])
        );
        assert_eq!(
            architecture["directDependents"],
            serde_json::json!(["consumer", "src2"])
        );
        assert_eq!(
            architecture["moduleEdges"]["added"],
            serde_json::json!([{"from": "src2", "to": "src/core"}])
        );
        assert_eq!(
            architecture["moduleEdges"]["removed"],
            serde_json::json!([{"from": "src2", "to": "removed"}])
        );
        assert_eq!(
            architecture["fileOwners"],
            serde_json::json!([
                {"path": "removed/old.rs", "baselineModule": "removed", "currentModule": null},
                {"path": "src/core/a.rs", "baselineModule": "src/core", "currentModule": "src/core"},
                {"path": "src/core/new.rs", "baselineModule": null, "currentModule": "src/core"}
            ])
        );
        assert_eq!(
            report["summary"]["Changed files"],
            "3 (1 added, 1 removed, 1 modified)"
        );
    }

    #[test]
    fn changed_file_owners_detect_module_boundary_moves_without_guessing() {
        let mut baseline = artifact(
            Vec::new(),
            &[("src/sub/file.rs", "old"), ("unknown/deep.rs", "old")],
        );
        let mut current = artifact(
            Vec::new(),
            &[("src/sub/file.rs", "new"), ("unknown/deep.rs", "new")],
        );
        baseline.architecture.status = SectionStatus::Analyzed;
        current.architecture.status = SectionStatus::Analyzed;
        baseline.architecture.modules = vec![module("src", "src")];
        current.architecture.modules = vec![module("src/sub", "src/sub")];
        let outcome = evaluate(&current, Some(&baseline), CiPolicy::default());
        let report = json(&outcome);
        assert_eq!(
            report["changes"]["architecture"]["fileOwners"],
            serde_json::json!([
                {"path": "src/sub/file.rs", "baselineModule": "src", "currentModule": "src/sub"},
                {"path": "unknown/deep.rs", "baselineModule": null, "currentModule": null}
            ])
        );
        assert_eq!(
            report["changes"]["architecture"]["touchedModules"],
            serde_json::json!(["src", "src/sub"])
        );
        assert!(markdown(&outcome).contains("Changed file module owners (2)"));
    }

    #[test]
    fn architecture_impact_is_omitted_when_either_snapshot_is_not_analyzed() {
        let mut baseline = artifact(Vec::new(), &[("src/a.rs", "1")]);
        let mut current = artifact(Vec::new(), &[("src/a.rs", "2")]);
        current.architecture.status = SectionStatus::Analyzed;
        current.architecture.modules = vec![module("src", "src")];
        let missing_baseline = json(&evaluate(&current, Some(&baseline), CiPolicy::default()));
        assert!(missing_baseline["changes"].get("architecture").is_none());
        baseline.architecture.status = SectionStatus::Analyzed;
        let fully_analyzed = json(&evaluate(&current, Some(&baseline), CiPolicy::default()));
        assert_eq!(
            fully_analyzed["changes"]["architecture"]["touchedModules"],
            serde_json::json!(["src"])
        );
    }

    #[test]
    fn module_ownership_uses_directory_boundary_and_deepest_match() {
        let mut current = artifact(Vec::new(), &[]);
        current.architecture.modules = vec![
            module("src", "src"),
            module("src2", "src2"),
            module("deep", "src/deep"),
            module("root", ""),
        ];
        assert_eq!(module_for_path(&current, "src2/lib.rs"), Some("src2"));
        assert_eq!(module_for_path(&current, "src/deep/lib.rs"), Some("deep"));
        assert_eq!(module_for_path(&current, "src/other.rs"), Some("src"));
        assert_eq!(module_for_path(&current, "notes.md"), Some("root"));
        assert_eq!(module_for_path(&current, "orphan/deeper.rs"), None);
        assert_eq!(module_for_path(&current, "src2-other/lib.rs"), None);
    }

    #[test]
    fn root_module_never_claims_a_nested_changed_file_without_a_matching_module() {
        let mut baseline = artifact(Vec::new(), &[]);
        let mut current = artifact(Vec::new(), &[("unknown/deep/file.rs", "new")]);
        baseline.architecture.status = SectionStatus::Analyzed;
        current.architecture.status = SectionStatus::Analyzed;
        baseline.architecture.modules = vec![module("(root)", "")];
        current.architecture.modules = vec![module("(root)", "")];

        let report = json(&evaluate(&current, Some(&baseline), CiPolicy::default()));
        assert_eq!(
            report["changes"]["architecture"]["touchedModules"],
            serde_json::json!([])
        );
        assert_eq!(
            report["changes"]["files"]["added"],
            serde_json::json!(["unknown/deep/file.rs"])
        );
    }
}
