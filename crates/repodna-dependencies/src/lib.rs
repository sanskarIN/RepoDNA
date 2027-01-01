//! # repodna-dependencies
//!
//! Reads dependency manifests and lockfiles across ecosystems through pluggable
//! [`EcosystemProvider`]s. Providers only read file contents: they never run package
//! managers or contact registries, so results work offline and are reproducible.
//! Vulnerability data is out of scope unless an advisory provider is added, and the report
//! says so explicitly.

pub mod aggregate;
pub mod model;
pub mod providers;
pub mod workspace_audit;
pub mod yaml;

pub use aggregate::{
    DeclaredEntrypoint, DependencyAnalysis, DependencyFile, ManifestDeclaration, analyze,
    analyze_with_declarations, is_dependency_file,
};
pub use model::{DeclaredDependency, EcosystemProvider, FileMatch, ParsedLockfile, ParsedManifest};
pub use providers::builtin_providers;
pub use workspace_audit::{
    ConstraintKind, ConstraintRisk, EcosystemHealth, LockfileGap, RiskyConstraintFinding,
    VersionDrift, WorkspaceAuditReport, audit_workspace, classify_constraint, detect_version_drift,
    find_risky_constraints, normalize_package_name,
};
