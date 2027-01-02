//! Cross-package workspace dependency auditing and constraint risk analysis.
//!
//! Operates purely on a [`DependencyReport`] (no network calls or package-manager
//! execution) to surface monorepo version drift, unpinned or wildcard constraints,
//! mutable VCS/URL dependencies, and lockfile coverage gaps per ecosystem.

use std::collections::{BTreeMap, BTreeSet};

use repodna_core::model::dependencies::{
    DependencyRecord, DependencyReport, DependencyScope, ManifestKind, ParseStatus,
};

/// Structural classification of a declared version requirement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConstraintKind {
    /// Pinned to a single exact version (e.g. `1.2.3`, `=1.2.3`, `==1.2.3`).
    Exact,
    /// Caret-compatible range (e.g. `^1.2.3`).
    Caret,
    /// Tilde-compatible range (e.g. `~1.2.3`, `~=1.2`).
    Tilde,
    /// Explicit bounded or compound range (e.g. `>=1.0, <2.0`, `1.x`, `>=1.2.0 <3.0.0`).
    Range,
    /// Open-ended wildcard or floating tag (e.g. `*`, `latest`, `next`, `>=0`).
    Wildcard,
    /// Mutable remote VCS or direct tarball/URL source.
    VcsOrUrl,
    /// Local filesystem path dependency.
    LocalPath,
    /// Workspace-inherited or workspace-protocol dependency (e.g. `workspace:*`).
    Workspace,
    /// No version constraint was declared.
    Unpinned,
}

/// Risk level assigned to a dependency constraint for reproducibility and supply-chain hygiene.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ConstraintRisk {
    /// Reproducible or standard semver-bounded constraint.
    Safe,
    /// Broad or floating range that may pull unexpected minor/major upgrades.
    Moderate,
    /// Unpinned, wildcard, or mutable VCS/URL dependency without a version bound.
    High,
}

/// A dependency declared with conflicting version requirements across workspace manifests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionDrift {
    /// Ecosystem identifier (e.g. `cargo`, `npm`, `pypi`).
    pub ecosystem: String,
    /// Canonical package name (normalized for ecosystem casing/separator rules).
    pub normalized_name: String,
    /// Representative display name as declared in manifests.
    pub display_name: String,
    /// Distinct version requirements mapped to the sorted manifests declaring each one.
    pub variants: Vec<(String, Vec<String>)>,
    /// Total distinct manifests declaring this dependency.
    pub manifest_count: usize,
}

/// A dependency with a non-reproducible or high-risk constraint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RiskyConstraintFinding {
    /// Ecosystem identifier.
    pub ecosystem: String,
    /// Package name.
    pub name: String,
    /// Usage scope.
    pub scope: DependencyScope,
    /// Declared requirement string, if present.
    pub requirement: Option<String>,
    /// Dependency source (`registry`, `git`, `path`, `workspace`).
    pub source: String,
    /// Classified constraint kind.
    pub kind: ConstraintKind,
    /// Assigned risk level.
    pub risk: ConstraintRisk,
    /// Manifests declaring this constraint.
    pub manifests: Vec<String>,
    /// Concrete remediation guidance.
    pub recommendation: String,
}

/// A lockfile coverage or synchronization gap for an ecosystem.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockfileGap {
    /// Ecosystem identifier.
    pub ecosystem: String,
    /// Manifest paths found for this ecosystem.
    pub manifests: Vec<String>,
    /// Lockfile paths found (empty if no lockfile exists).
    pub lockfiles: Vec<String>,
    /// Direct dependencies missing from a sibling lockfile, if any.
    pub missing_from_lock: Vec<String>,
    /// Human-readable summary of the gap.
    pub summary: String,
}

/// Per-ecosystem dependency hygiene summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EcosystemHealth {
    /// Ecosystem identifier.
    pub ecosystem: String,
    /// Number of manifests parsed (including partial).
    pub manifests: usize,
    /// Number of lockfiles parsed.
    pub lockfiles: usize,
    /// Number of failed manifest or lockfile parses.
    pub failed_files: usize,
    /// Distinct direct dependencies declared.
    pub direct_dependencies: usize,
    /// Direct runtime dependencies.
    pub runtime_dependencies: usize,
    /// Direct development/build/optional/peer dependencies.
    pub non_runtime_dependencies: usize,
    /// Dependencies with cross-manifest version drift.
    pub drift_count: usize,
    /// Dependencies with high-risk constraints.
    pub high_risk_constraints: usize,
    /// Whether at least one parsed lockfile covers this ecosystem.
    pub has_lockfile: bool,
    /// Total dependencies missing from lockfiles.
    pub missing_from_lock_count: usize,
}

/// Complete workspace dependency audit report.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WorkspaceAuditReport {
    /// Per-ecosystem breakdown, sorted by ecosystem identifier.
    pub ecosystems: Vec<EcosystemHealth>,
    /// Dependencies declared with conflicting version requirements across manifests.
    pub version_drift: Vec<VersionDrift>,
    /// High- and moderate-risk dependency constraints, sorted by risk descending then name.
    pub risky_constraints: Vec<RiskyConstraintFinding>,
    /// Ecosystems missing lockfiles or with lockfile drift.
    pub lockfile_gaps: Vec<LockfileGap>,
    /// Total distinct manifests inspected.
    pub total_manifests: usize,
    /// Total distinct lockfiles inspected.
    pub total_lockfiles: usize,
    /// Total direct dependency declarations inspected.
    pub total_dependencies: usize,
}

/// Normalizes a package name according to ecosystem equivalence rules.
///
/// Cargo and PyPI treat hyphens and underscores as equivalent (PEP 503 / Cargo crate rules);
/// npm scoped and unscoped names are compared case-insensitively.
#[must_use]
pub fn normalize_package_name(ecosystem: &str, name: &str) -> String {
    let lower = name.trim().to_ascii_lowercase();
    match ecosystem {
        "cargo" | "pypi" => lower.replace('-', "_"),
        _ => lower,
    }
}

fn looks_like_exact_semver(raw: &str) -> bool {
    let trimmed = raw
        .trim()
        .strip_prefix("==")
        .or_else(|| raw.trim().strip_prefix('='))
        .unwrap_or(raw.trim());
    let trimmed = trimmed.strip_prefix('v').unwrap_or(trimmed);
    if trimmed.is_empty() {
        return false;
    }
    let core = trimmed.split(['-', '+']).next().unwrap_or(trimmed);
    let parts: Vec<&str> = core.split('.').collect();
    !parts.is_empty()
        && parts.len() <= 4
        && parts
            .iter()
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
}

/// Classifies a dependency version requirement and assigns its reproducibility risk.
#[must_use]
pub fn classify_constraint(
    requirement: Option<&str>,
    source: &str,
) -> (ConstraintKind, ConstraintRisk) {
    match source {
        "workspace" => return (ConstraintKind::Workspace, ConstraintRisk::Safe),
        "path" => return (ConstraintKind::LocalPath, ConstraintRisk::Safe),
        "git" => return (ConstraintKind::VcsOrUrl, ConstraintRisk::High),
        _ => {}
    }

    let Some(raw) = requirement.map(str::trim).filter(|s| !s.is_empty()) else {
        return (ConstraintKind::Unpinned, ConstraintRisk::High);
    };
    let lower = raw.to_ascii_lowercase();

    if lower.starts_with("workspace:") {
        return (ConstraintKind::Workspace, ConstraintRisk::Safe);
    }
    if lower.starts_with("file:") || lower.starts_with("link:") || lower.starts_with("portal:") {
        return (ConstraintKind::LocalPath, ConstraintRisk::Safe);
    }
    if lower.starts_with("git+")
        || lower.starts_with("github:")
        || lower.starts_with("gitlab:")
        || lower.starts_with("bitbucket:")
        || lower.contains("://")
    {
        return (ConstraintKind::VcsOrUrl, ConstraintRisk::High);
    }
    if matches!(
        lower.as_str(),
        "*" | "x"
            | "latest"
            | "next"
            | "canary"
            | "nightly"
            | "alpha"
            | "beta"
            | "any"
            | ">=0"
            | ">=0.0.0"
    ) || lower.ends_with(".*")
        || lower.ends_with(".x")
    {
        let risk = if matches!(
            lower.as_str(),
            "*" | "x" | "latest" | "next" | "canary" | "nightly" | "any" | ">=0" | ">=0.0.0"
        ) {
            ConstraintRisk::High
        } else {
            ConstraintRisk::Moderate
        };
        return (ConstraintKind::Wildcard, risk);
    }
    if raw.starts_with('^') {
        return (ConstraintKind::Caret, ConstraintRisk::Safe);
    }
    if raw.starts_with('~') {
        return (ConstraintKind::Tilde, ConstraintRisk::Safe);
    }
    if looks_like_exact_semver(raw) {
        return (ConstraintKind::Exact, ConstraintRisk::Safe);
    }
    if raw.contains(">=") && !raw.contains('<') && !raw.contains("==") {
        return (ConstraintKind::Range, ConstraintRisk::Moderate);
    }
    if raw.contains('>')
        || raw.contains('<')
        || raw.contains("||")
        || raw.contains(" - ")
        || raw.contains(',')
    {
        return (ConstraintKind::Range, ConstraintRisk::Safe);
    }
    (ConstraintKind::Range, ConstraintRisk::Moderate)
}

/// Detects cross-manifest version requirement drift within each ecosystem.
#[must_use]
pub fn detect_version_drift(dependencies: &[DependencyRecord]) -> Vec<VersionDrift> {
    type DriftGroup = (String, BTreeMap<String, BTreeSet<String>>);

    // Key: (ecosystem, normalized_name) -> (display_name, requirement -> sorted manifests)
    let mut grouped: BTreeMap<(String, String), DriftGroup> = BTreeMap::new();

    for dep in dependencies {
        if dep.internal || dep.source == "workspace" || dep.source == "path" {
            continue;
        }
        let norm = normalize_package_name(&dep.ecosystem, &dep.name);
        let req = dep
            .requirement
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("<unpinned>")
            .to_owned();
        let entry = grouped
            .entry((dep.ecosystem.clone(), norm))
            .or_insert_with(|| (dep.name.clone(), BTreeMap::new()));
        let manifests = entry.1.entry(req).or_default();
        for manifest in &dep.manifests {
            manifests.insert(manifest.clone());
        }
    }

    let mut drifts = Vec::new();
    for ((ecosystem, normalized_name), (display_name, req_map)) in grouped {
        if req_map.len() < 2 {
            continue;
        }
        let mut all_manifests: BTreeSet<String> = BTreeSet::new();
        let mut variants = Vec::with_capacity(req_map.len());
        for (req, manifests) in req_map {
            for m in &manifests {
                all_manifests.insert(m.clone());
            }
            variants.push((req, manifests.into_iter().collect()));
        }
        if all_manifests.len() < 2 {
            continue;
        }
        drifts.push(VersionDrift {
            ecosystem,
            normalized_name,
            display_name,
            variants,
            manifest_count: all_manifests.len(),
        });
    }

    drifts.sort_by(|a, b| {
        b.variants
            .len()
            .cmp(&a.variants.len())
            .then_with(|| b.manifest_count.cmp(&a.manifest_count))
            .then_with(|| a.ecosystem.cmp(&b.ecosystem))
            .then_with(|| a.normalized_name.cmp(&b.normalized_name))
    });
    drifts
}

/// Identifies dependencies with unpinned, wildcard, unbounded, or mutable VCS/URL constraints.
#[must_use]
pub fn find_risky_constraints(dependencies: &[DependencyRecord]) -> Vec<RiskyConstraintFinding> {
    let mut findings = Vec::new();
    for dep in dependencies {
        if dep.internal {
            continue;
        }
        let (kind, risk) = classify_constraint(dep.requirement.as_deref(), &dep.source);
        if risk == ConstraintRisk::Safe {
            continue;
        }
        let recommendation = match kind {
            ConstraintKind::Unpinned => format!(
                "Declare an explicit version bound for `{}` so builds remain reproducible across environments.",
                dep.name
            ),
            ConstraintKind::Wildcard => format!(
                "Replace the wildcard or floating constraint on `{}` with a bounded semver range.",
                dep.name
            ),
            ConstraintKind::VcsOrUrl => format!(
                "Pin `{}` to an immutable release version or commit SHA rather than a mutable VCS/URL reference.",
                dep.name
            ),
            ConstraintKind::Range => format!(
                "Add an upper version bound for `{}` to avoid unexpected breaking major releases.",
                dep.name
            ),
            _ => continue,
        };
        let mut manifests = dep.manifests.clone();
        manifests.sort();
        manifests.dedup();
        findings.push(RiskyConstraintFinding {
            ecosystem: dep.ecosystem.clone(),
            name: dep.name.clone(),
            scope: dep.scope,
            requirement: dep.requirement.clone(),
            source: dep.source.clone(),
            kind,
            risk,
            manifests,
            recommendation,
        });
    }
    findings.sort_by(|a, b| {
        b.risk
            .cmp(&a.risk)
            .then_with(|| a.ecosystem.cmp(&b.ecosystem))
            .then_with(|| a.name.cmp(&b.name))
    });
    findings
}

/// Audits a [`DependencyReport`] for workspace version drift, risky constraints, and lockfile gaps.
#[must_use]
pub fn audit_workspace(report: &DependencyReport) -> WorkspaceAuditReport {
    let version_drift = detect_version_drift(&report.dependencies);
    let risky_constraints = find_risky_constraints(&report.dependencies);

    let mut ecosystems_set: BTreeSet<String> = BTreeSet::new();
    for m in &report.manifests {
        ecosystems_set.insert(m.ecosystem.clone());
    }
    for l in &report.lockfiles {
        ecosystems_set.insert(l.ecosystem.clone());
    }
    for d in &report.dependencies {
        ecosystems_set.insert(d.ecosystem.clone());
    }

    let mut ecosystems = Vec::new();
    let mut lockfile_gaps = Vec::new();
    let mut total_manifests = 0usize;
    let mut total_lockfiles = 0usize;

    for eco in ecosystems_set {
        let mut manifest_paths: Vec<String> = report
            .manifests
            .iter()
            .filter(|m| m.ecosystem == eco && m.kind == ManifestKind::Manifest)
            .map(|m| m.path.clone())
            .collect();
        manifest_paths.sort();
        manifest_paths.dedup();

        let mut lockfile_paths: Vec<String> = report
            .lockfiles
            .iter()
            .filter(|l| l.ecosystem == eco && l.status != ParseStatus::Failed)
            .map(|l| l.path.clone())
            .collect();
        for m in report.manifests.iter().filter(|m| {
            m.ecosystem == eco
                && m.kind == ManifestKind::Lockfile
                && m.status != ParseStatus::Failed
        }) {
            lockfile_paths.push(m.path.clone());
        }
        lockfile_paths.sort();
        lockfile_paths.dedup();

        let failed_files = report
            .manifests
            .iter()
            .filter(|m| m.ecosystem == eco && m.status == ParseStatus::Failed)
            .count()
            + report
                .lockfiles
                .iter()
                .filter(|l| l.ecosystem == eco && l.status == ParseStatus::Failed)
                .count();

        let eco_deps: Vec<&DependencyRecord> = report
            .dependencies
            .iter()
            .filter(|d| d.ecosystem == eco)
            .collect();
        let runtime_dependencies = eco_deps
            .iter()
            .filter(|d| d.scope == DependencyScope::Runtime)
            .count();
        let non_runtime_dependencies = eco_deps.len() - runtime_dependencies;

        let drift_count = version_drift.iter().filter(|d| d.ecosystem == eco).count();
        let high_risk_constraints = risky_constraints
            .iter()
            .filter(|r| r.ecosystem == eco && r.risk == ConstraintRisk::High)
            .count();

        let mut missing_from_lock: Vec<String> = report
            .lockfiles
            .iter()
            .filter(|l| l.ecosystem == eco)
            .flat_map(|l| l.missing_from_lock.iter().cloned())
            .collect();
        missing_from_lock.sort();
        missing_from_lock.dedup();

        let has_lockfile = !lockfile_paths.is_empty();
        if !manifest_paths.is_empty() && (!has_lockfile || !missing_from_lock.is_empty()) {
            let summary = if !has_lockfile {
                format!(
                    "{} has {} manifest{} but no parsed lockfile.",
                    eco,
                    manifest_paths.len(),
                    if manifest_paths.len() == 1 { "" } else { "s" }
                )
            } else {
                format!(
                    "{} lockfile is missing {} declared direct dependenc{}.",
                    eco,
                    missing_from_lock.len(),
                    if missing_from_lock.len() == 1 {
                        "y"
                    } else {
                        "ies"
                    }
                )
            };
            lockfile_gaps.push(LockfileGap {
                ecosystem: eco.clone(),
                manifests: manifest_paths.clone(),
                lockfiles: lockfile_paths.clone(),
                missing_from_lock: missing_from_lock.clone(),
                summary,
            });
        }

        total_manifests += manifest_paths.len();
        total_lockfiles += lockfile_paths.len();

        ecosystems.push(EcosystemHealth {
            ecosystem: eco,
            manifests: manifest_paths.len(),
            lockfiles: lockfile_paths.len(),
            failed_files,
            direct_dependencies: eco_deps.len(),
            runtime_dependencies,
            non_runtime_dependencies,
            drift_count,
            high_risk_constraints,
            has_lockfile,
            missing_from_lock_count: missing_from_lock.len(),
        });
    }

    WorkspaceAuditReport {
        ecosystems,
        version_drift,
        risky_constraints,
        lockfile_gaps,
        total_manifests,
        total_lockfiles,
        total_dependencies: report.dependencies.len(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use repodna_core::model::dependencies::{LockfileRecord, ManifestRecord};

    fn dep(
        ecosystem: &str,
        name: &str,
        requirement: Option<&str>,
        manifests: &[&str],
        source: &str,
    ) -> DependencyRecord {
        DependencyRecord {
            name: name.into(),
            ecosystem: ecosystem.into(),
            requirement: requirement.map(str::to_owned),
            scope: DependencyScope::Runtime,
            manifests: manifests.iter().map(|m| (*m).to_owned()).collect(),
            resolved: Vec::new(),
            source: source.into(),
            internal: false,
        }
    }

    fn manifest(ecosystem: &str, path: &str, kind: ManifestKind) -> ManifestRecord {
        ManifestRecord {
            path: path.into(),
            ecosystem: ecosystem.into(),
            kind,
            package_name: None,
            package_version: None,
            description: None,
            entries: 1,
            status: ParseStatus::Parsed,
            message: None,
        }
    }

    #[test]
    fn classifies_constraints_across_ecosystems() {
        assert_eq!(
            classify_constraint(Some("1.2.3"), "registry"),
            (ConstraintKind::Exact, ConstraintRisk::Safe)
        );
        assert_eq!(
            classify_constraint(Some("==2.0.1"), "registry"),
            (ConstraintKind::Exact, ConstraintRisk::Safe)
        );
        assert_eq!(
            classify_constraint(Some("^1.4.0"), "registry"),
            (ConstraintKind::Caret, ConstraintRisk::Safe)
        );
        assert_eq!(
            classify_constraint(Some("~1.4.0"), "registry"),
            (ConstraintKind::Tilde, ConstraintRisk::Safe)
        );
        assert_eq!(
            classify_constraint(Some(">=1.0, <2.0"), "registry"),
            (ConstraintKind::Range, ConstraintRisk::Safe)
        );
        assert_eq!(
            classify_constraint(Some(">=1.0"), "registry"),
            (ConstraintKind::Range, ConstraintRisk::Moderate)
        );
        assert_eq!(
            classify_constraint(Some("*"), "registry"),
            (ConstraintKind::Wildcard, ConstraintRisk::High)
        );
        assert_eq!(
            classify_constraint(Some("latest"), "registry"),
            (ConstraintKind::Wildcard, ConstraintRisk::High)
        );
        assert_eq!(
            classify_constraint(None, "registry"),
            (ConstraintKind::Unpinned, ConstraintRisk::High)
        );
        assert_eq!(
            classify_constraint(Some("main"), "git"),
            (ConstraintKind::VcsOrUrl, ConstraintRisk::High)
        );
        assert_eq!(
            classify_constraint(Some("workspace:*"), "registry"),
            (ConstraintKind::Workspace, ConstraintRisk::Safe)
        );
    }

    #[test]
    fn detects_version_drift_with_ecosystem_name_normalization() {
        let deps = vec![
            dep(
                "cargo",
                "serde_json",
                Some("1.0.120"),
                &["crates/a/Cargo.toml"],
                "registry",
            ),
            dep(
                "cargo",
                "serde-json",
                Some("1.0.140"),
                &["crates/b/Cargo.toml"],
                "registry",
            ),
            dep(
                "npm",
                "react",
                Some("^18.3.0"),
                &["apps/web/package.json"],
                "registry",
            ),
            dep(
                "npm",
                "react",
                Some("^19.0.0"),
                &["apps/admin/package.json"],
                "registry",
            ),
            dep(
                "npm",
                "zod",
                Some("^3.24.0"),
                &["apps/web/package.json", "apps/admin/package.json"],
                "registry",
            ),
        ];
        let drifts = detect_version_drift(&deps);
        assert_eq!(drifts.len(), 2);
        assert!(
            drifts
                .iter()
                .any(|d| d.ecosystem == "cargo" && d.normalized_name == "serde_json")
        );
        assert!(
            drifts
                .iter()
                .any(|d| d.ecosystem == "npm" && d.normalized_name == "react")
        );
    }

    #[test]
    fn audits_lockfile_gaps_and_risky_constraints() {
        let report = DependencyReport {
            manifests: vec![
                manifest("cargo", "Cargo.toml", ManifestKind::Manifest),
                manifest("npm", "apps/web/package.json", ManifestKind::Manifest),
                manifest("pypi", "scripts/pyproject.toml", ManifestKind::Manifest),
            ],
            lockfiles: vec![
                LockfileRecord {
                    path: "Cargo.lock".into(),
                    ecosystem: "cargo".into(),
                    packages: 100,
                    status: ParseStatus::Parsed,
                    missing_from_lock: Vec::new(),
                    message: None,
                },
                LockfileRecord {
                    path: "package-lock.json".into(),
                    ecosystem: "npm".into(),
                    packages: 250,
                    status: ParseStatus::Parsed,
                    missing_from_lock: vec!["left-pad".into()],
                    message: None,
                },
            ],
            dependencies: vec![
                dep("cargo", "serde", Some("^1.0"), &["Cargo.toml"], "registry"),
                dep(
                    "npm",
                    "left-pad",
                    Some("latest"),
                    &["apps/web/package.json"],
                    "registry",
                ),
                dep(
                    "pypi",
                    "requests",
                    None,
                    &["scripts/pyproject.toml"],
                    "registry",
                ),
            ],
            ..DependencyReport::default()
        };

        let audit = audit_workspace(&report);
        assert_eq!(audit.total_manifests, 3);
        assert_eq!(audit.total_lockfiles, 2);
        assert_eq!(audit.risky_constraints.len(), 2);
        assert_eq!(audit.lockfile_gaps.len(), 2);
        assert!(
            audit
                .lockfile_gaps
                .iter()
                .any(|g| g.ecosystem == "pypi" && g.lockfiles.is_empty())
        );
        assert!(
            audit
                .lockfile_gaps
                .iter()
                .any(|g| g.ecosystem == "npm" && g.missing_from_lock == vec!["left-pad"])
        );
    }
}
