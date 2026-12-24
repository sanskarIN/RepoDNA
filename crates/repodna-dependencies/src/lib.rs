//! # repodna-dependencies
//!
//! Reads dependency manifests and lockfiles across ecosystems through pluggable
//! [`EcosystemProvider`]s. Providers only read file contents: they never run package
//! managers or contact registries, so results work offline and are reproducible.
//! Vulnerability data is out of scope unless an advisory provider is added, and the report
//! says so explicitly.

pub mod aggregate;
mod cargo_lock_edges;
pub mod model;
pub mod npm_lock_edges;
mod npm_sibling_evidence;
pub use npm_sibling_evidence::{
    Agreement as NpmPairAgreement, CompetingCoverage as NpmPairCompetingCoverage,
    Coverage as NpmPairCoverage, ObservedPairs, observe_same_scan_npm_pairs,
};
pub mod providers;
pub mod yaml;

pub use aggregate::{
    DeclaredEntrypoint, DependencyAnalysis, DependencyFile, ManifestDeclaration, analyze,
    analyze_with_cargo_declarations, analyze_with_declarations, is_dependency_file,
};
pub use model::{DeclaredDependency, EcosystemProvider, FileMatch, ParsedLockfile, ParsedManifest};
pub use providers::builtin_providers;
