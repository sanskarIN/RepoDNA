//! Declared dependencies: manifests, lockfiles, and consistency signals.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{SectionStatus, is_false};
use crate::time::Timestamp;

/// The scope in which a dependency is used.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "kebab-case")]
pub enum DependencyScope {
    /// Needed at runtime.
    Runtime,
    /// Needed only for development or tests.
    Development,
    /// Needed only to build the project.
    Build,
    /// Optional feature dependency.
    Optional,
    /// Expected to be provided by the consumer (npm peer dependency).
    Peer,
}

/// Role of a dependency file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum ManifestKind {
    /// Declares dependencies (e.g. `package.json`).
    Manifest,
    /// Pins resolved versions (e.g. `package-lock.json`).
    Lockfile,
}

/// Outcome of parsing a dependency file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum ParseStatus {
    /// Parsed completely.
    Parsed,
    /// Parsed with some entries skipped.
    Partial,
    /// Could not be parsed; see the message.
    Failed,
}

/// A manifest or lockfile.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ManifestRecord {
    /// Repository-relative path.
    pub path: String,
    /// Ecosystem identifier, e.g. `cargo`, `npm`, or `pypi`.
    pub ecosystem: String,
    /// Manifest or lockfile.
    pub kind: ManifestKind,
    /// Declared package name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package_name: Option<String>,
    /// Declared package version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package_version: Option<String>,
    /// Declared package description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Number of dependencies declared (manifests) or packages pinned (lockfiles).
    pub entries: u32,
    /// Parse outcome.
    pub status: ParseStatus,
    /// Explanation when parsing was partial or failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// A direct dependency declared in one or more manifests.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DependencyRecord {
    /// Package name.
    pub name: String,
    /// Ecosystem identifier.
    pub ecosystem: String,
    /// Declared version requirement, as written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requirement: Option<String>,
    /// Usage scope.
    pub scope: DependencyScope,
    /// Manifests declaring the dependency.
    pub manifests: Vec<String>,
    /// Versions resolved in lockfiles.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resolved: Vec<String>,
    /// Source kind: `registry`, `git`, `path`, or `workspace`.
    pub source: String,
    /// `true` when the dependency is another package of the same repository.
    #[serde(default, skip_serializing_if = "is_false")]
    pub internal: bool,
}

/// A lockfile and its consistency with the manifests it belongs to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LockfileRecord {
    /// Repository-relative path.
    pub path: String,
    /// Ecosystem identifier.
    pub ecosystem: String,
    /// Packages pinned.
    pub packages: u32,
    /// Parse outcome.
    pub status: ParseStatus,
    /// Direct registry dependencies of the sibling manifest that the lockfile does not contain.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing_from_lock: Vec<String>,
    /// Optional offline relationship evidence from a Cargo lockfile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cargo_provenance: Option<CargoLockProvenance>,
    /// Optional literal npm lockfile relationship evidence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub npm_provenance: Option<NpmLockProvenance>,
    /// Optional observation of Go checksum records, not version selection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub go_checksums: Option<GoChecksumEvidence>,
    /// Local, environment-unresolved Python lock package inventory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub python_lock: Option<PyLockEvidence>,
    /// Explanation when parsing was partial or failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum PyLockEvidence {
    /// Literal alternatives; no environment, installed set, dependency graph or version resolution.
    Observed { packages: Vec<PyLockPackage> },
    /// No inventory could be supported safely.
    Unavailable { reason: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PyLockPackage {
    /// Normalized package name.
    pub name: String,
    /// Literal version token, not parsed or selected; absent for unpinned entries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Whether a package-level environment/Python-version constraint is present but unevaluated.
    pub has_unresolved_constraints: bool,
}

/// An observed Cargo lockfile package occurrence, identified by its row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CargoLockNode {
    /// One-based package row in this lockfile.
    pub row: u32,
    /// Package name as written.
    pub name: String,
    /// Pinned version as written.
    pub version: String,
}

/// Outcome of an exact lockfile reference lookup; not a manifest resolution.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum CargoLockTarget {
    /// Exactly one observed package row matched the reference.
    Resolved { row: u32 },
    /// More than one package row matched.
    Ambiguous,
    /// No observed package row matched.
    Unobserved,
}

/// An edge explicitly declared by a pinned package in a Cargo lockfile.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CargoLockEdge {
    /// One-based row declaring the reference.
    pub from_row: u32,
    /// Package name in the reference.
    pub name: String,
    /// Exact version if the lockfile supplied it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// True when the reference also constrained package source; the source is never exported.
    pub source_qualified: bool,
    /// Result of matching literal qualifiers against this lockfile's package rows.
    pub target: CargoLockTarget,
}

/// Offline observation of directed package edges, or why observation was withheld.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "status", rename_all = "kebab-case")]
pub enum CargoLockProvenance {
    /// Observed graph; unresolved or ambiguous references remain explicit.
    Observed {
        /// Package occurrences in lockfile order.
        nodes: Vec<CargoLockNode>,
        /// Declared edges in lockfile order.
        edges: Vec<CargoLockEdge>,
        /// Scope of the observation.
        note: String,
    },
    /// Graph withheld because input was incomplete, malformed, legacy, or over budget.
    Unavailable {
        /// Bounded diagnostic without raw lockfile values.
        reason: String,
    },
}

/// Literal npm installed-location observation, not a semver or manifest solution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", content = "location", rename_all = "kebab-case")]
pub enum NpmLockPlacement {
    /// Nearest literal location listed in the lockfile.
    Observed(String),
    /// A linked package was encountered; its physical target was not followed.
    LinkedUnknown(String),
    /// No candidate location was listed.
    Unobserved,
    /// The name occurs in several ordinary dependency scopes.
    ConflictingScopes,
    /// npm peer placement rules are outside this observation.
    PeerNotEvaluated,
}

/// A relationship from an npm lockfile's own package metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct NpmLockEdge {
    /// Literal lockfile package location, empty for the root.
    pub from: String,
    /// Declared dependency alias.
    pub name: String,
    /// Declaration scope.
    pub scope: DependencyScope,
    /// Nearest location evidence or reason it was withheld.
    pub placement: NpmLockPlacement,
}

/// Optional provenance from npm package-lock or shrinkwrap version 2/3.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "status", rename_all = "kebab-case")]
pub enum NpmLockProvenance {
    /// Observed relationships, including explicitly unresolved placements.
    Observed {
        /// Bounded relationships in deterministic location and declaration order.
        edges: Vec<NpmLockEdge>,
        /// Limits and meaning of the observation.
        note: String,
    },
    /// No relationships are asserted for a malformed, unsupported or capped observation.
    Unavailable {
        /// Redacted reason.
        reason: String,
    },
}

/// Which Go checksum record kinds were observed for a literal module and version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct GoChecksumRecord {
    /// Module path as written.
    pub module: String,
    /// Version as written, without the go.mod suffix.
    pub version: String,
    /// Module archive checksum row exists (not verified).
    pub archive: bool,
    /// Module manifest checksum row exists (not verified).
    pub manifest: bool,
}

/// Optional record-kind evidence, not a selected dependency graph.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "status", rename_all = "kebab-case")]
pub enum GoChecksumEvidence {
    /// Observed bounded syntax evidence.
    Observed {
        /// Observed module/version pairs in literal sorted order.
        records: Vec<GoChecksumRecord>,
        /// Meaning and limitations of the observation.
        note: String,
    },
    /// Evidence withheld.
    Unavailable {
        /// Redacted reason.
        reason: String,
    },
}

/// A package resolved at several versions in one lockfile.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateVersions {
    /// Ecosystem identifier.
    pub ecosystem: String,
    /// Package name.
    pub name: String,
    /// Distinct resolved versions, sorted.
    pub versions: Vec<String>,
    /// Lockfile containing the duplicates.
    pub lockfile: String,
}

/// A manifest whose dependency declarations have not changed for a long time.
///
/// Without an advisory or registry provider RepoDNA cannot know whether newer versions exist;
/// this signal only reports how long the declarations have been unchanged.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct StaleSignal {
    /// Manifest path.
    pub manifest: String,
    /// Latest commit that changed the manifest.
    pub last_changed: Timestamp,
    /// Days between that change and the latest commit in the repository.
    pub days_unchanged: i64,
    /// Neutral description.
    pub description: String,
}

/// Counts per ecosystem.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EcosystemSummary {
    /// Ecosystem identifier.
    pub ecosystem: String,
    /// Manifests found.
    pub manifests: u32,
    /// Lockfiles found.
    pub lockfiles: u32,
    /// Direct runtime dependencies.
    pub runtime: u32,
    /// Direct development, build, optional, and peer dependencies.
    pub other: u32,
    /// Packages pinned across lockfiles (direct and transitive).
    pub locked_packages: u32,
}

/// Status of vulnerability-advisory integration.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AdvisoryStatus {
    /// Advisory provider used, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// When the advisory data was retrieved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked_at: Option<Timestamp>,
    /// Explanation, e.g. that no provider was configured.
    pub note: String,
}

/// How often an external package is imported by repository code.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DependencyConcentration {
    /// Package name.
    pub name: String,
    /// Files importing it.
    pub importers: u32,
    /// Share of all external-import sites (0–1).
    pub share: f64,
}

/// Dependency analysis.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DependencyReport {
    /// Whether this section was analyzed.
    pub status: SectionStatus,
    /// Notes about limitations or partial results.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    /// Manifests and lockfiles found.
    #[serde(default)]
    pub manifests: Vec<ManifestRecord>,
    /// Direct dependencies, sorted by ecosystem and name.
    #[serde(default)]
    pub dependencies: Vec<DependencyRecord>,
    /// Lockfiles with consistency information.
    #[serde(default)]
    pub lockfiles: Vec<LockfileRecord>,
    /// Packages resolved at multiple versions.
    #[serde(default)]
    pub duplicates: Vec<DuplicateVersions>,
    /// Long-unchanged manifests.
    #[serde(default)]
    pub stale_signals: Vec<StaleSignal>,
    /// Counts per ecosystem.
    #[serde(default)]
    pub ecosystems: Vec<EcosystemSummary>,
    /// Most frequently imported external packages.
    #[serde(default)]
    pub concentration: Vec<DependencyConcentration>,
    /// Number of distinct direct dependencies.
    pub direct_count: u64,
    /// Number of distinct packages pinned in lockfiles (direct and transitive).
    pub locked_count: u64,
    /// Advisory integration status.
    #[serde(default)]
    pub advisories: AdvisoryStatus,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serializes_dependency_records() {
        let record = DependencyRecord {
            name: "serde".into(),
            ecosystem: "cargo".into(),
            requirement: Some("1.0".into()),
            scope: DependencyScope::Runtime,
            manifests: vec!["Cargo.toml".into()],
            resolved: vec!["1.0.229".into()],
            source: "registry".into(),
            internal: false,
        };
        let json = serde_json::to_value(&record).unwrap();
        assert_eq!(json["scope"], "runtime");
        assert!(json.get("internal").is_none());
        assert_eq!(
            serde_json::from_value::<DependencyRecord>(json).unwrap(),
            record
        );
    }
}
