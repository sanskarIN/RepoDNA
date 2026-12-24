//! Local-only Cargo direct path dependency observations. Never prints raw locator text.
use std::collections::{BTreeMap, BTreeSet};

use repodna_architecture::workspace_observations::{
    CargoExclusionObservation, RootStatus, WorkspaceObservations,
};
use repodna_core::model::architecture::ArchitectureReport;
use serde::Serialize;

use repodna_engine::ManifestDeclaration;

const MAX_INPUTS: usize = 8_192;
const MAX_OUTPUT: usize = 2_048;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Coverage {
    NoCapturedCargoWorkspace,
    LimitExceeded,
    RecordedCandidates,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum DependencyObservation<'a> {
    RecordedCandidate { manifest: &'a str, module: &'a str },
    AmbiguousTarget,
    TargetIdentityMismatch,
    TargetNotCaptured,
    DirectLocatorUnavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DependencyRow<'a> {
    pub source_manifest: &'a str,
    pub source_module: &'a str,
    pub name: &'a str,
    pub observation: DependencyObservation<'a>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CargoBindings<'a> {
    pub coverage: Coverage,
    pub rows: Vec<DependencyRow<'a>>,
    pub truncated: bool,
    pub declarations_without_observed_source: usize,
}

/// Read-only projection. Input declaration and architecture provenance must be
/// from the same snapshot. An unavailable lookup must not load a mutable tree
/// merely because an older artifact lacks captures.
pub fn observe_cargo_bindings<'a>(
    graph: &'a ArchitectureReport,
    workspace: &'a WorkspaceObservations,
    declarations: &'a [ManifestDeclaration],
) -> CargoBindings<'a> {
    let mut report = CargoBindings {
        coverage: Coverage::NoCapturedCargoWorkspace,
        rows: Vec::new(),
        truncated: false,
        declarations_without_observed_source: 0,
    };
    if !graph.status.has_results() || workspace.tool.as_deref() != Some("cargo-workspace") {
        return report;
    }
    if declarations
        .len()
        .saturating_add(graph.packages.len())
        .saturating_add(workspace.roots.len())
        > MAX_INPUTS
    {
        report.coverage = Coverage::LimitExceeded;
        return report;
    }
    let mut names = BTreeMap::new();
    for pkg in &graph.packages {
        if pkg.ecosystem == "cargo" {
            names
                .entry(pkg.manifest.as_str())
                .and_modify(|value| *value = None)
                .or_insert(Some(pkg.name.as_str()));
        }
    }
    let mut modules = BTreeMap::new();
    let mut targets = CandidateIndex::default();
    for row in &workspace.roots {
        if !matches!(
            row.status,
            RootStatus::ExactDeclarationWithPackageModule
                | RootStatus::PatternCandidateWithPackageModule
        ) || row.cargo_exclusion
            != Some(CargoExclusionObservation::NoMatchAmongRecordedExclusions)
        {
            continue;
        }
        let (Some(manifest), Some(module)) =
            (row.package_manifest.as_deref(), row.module_id.as_deref())
        else {
            continue;
        };
        let Some(Some(name)) = names.get(manifest) else {
            continue;
        };
        targets.add("cargo", name, manifest, module);
        modules
            .entry(manifest)
            .and_modify(|value| {
                if *value != Some(module) {
                    *value = None;
                }
            })
            .or_insert(Some(module));
    }
    report.coverage = Coverage::RecordedCandidates;
    let mut unique = BTreeSet::new();
    for declaration in declarations {
        if declaration.ecosystem != "cargo" || declaration.source != "path" {
            continue;
        }
        let Some(Some(module)) = modules.get(declaration.manifest.as_str()) else {
            report.declarations_without_observed_source += 1;
            continue;
        };
        let locator = direct_locator(
            "cargo",
            "path",
            declaration.direct_cargo_path.as_deref(),
            None,
        );
        let observation = match targets.resolve(locator, &declaration.manifest, &declaration.name) {
            Binding::MatchedRecordedCandidate { manifest, module } => {
                DependencyObservation::RecordedCandidate { manifest, module }
            }
            Binding::Ambiguous => DependencyObservation::AmbiguousTarget,
            Binding::TargetIdentityMismatch => DependencyObservation::TargetIdentityMismatch,
            Binding::PathNotCaptured => DependencyObservation::TargetNotCaptured,
            _ => DependencyObservation::DirectLocatorUnavailable,
        };
        unique.insert(DependencyRow {
            source_manifest: &declaration.manifest,
            source_module: module,
            name: &declaration.name,
            observation,
        });
    }
    report.truncated = unique.len() > MAX_OUTPUT;
    report.rows = unique.into_iter().take(MAX_OUTPUT).collect();
    report
}

pub(crate) enum DirectLocator<'a> {
    CargoPath(&'a str),
    NpmSameName,
    Unavailable,
}

pub(crate) fn direct_locator<'a>(
    ecosystem: &str,
    source: &str,
    target: Option<&'a str>,
    requirement: Option<&str>,
) -> DirectLocator<'a> {
    match (ecosystem, source, target, requirement) {
        ("cargo", "path", Some(path), _) => DirectLocator::CargoPath(path),
        // Alias specs and path-like workspace specs do not denote the same name.
        ("npm", "workspace", _, Some("workspace:*" | "workspace:^" | "workspace:~")) => {
            DirectLocator::NpmSameName
        }
        _ => DirectLocator::Unavailable,
    }
}

pub(crate) fn cargo_manifest(source_manifest: &str, locator: &str) -> Option<String> {
    if locator.is_empty()
        || locator.len() > 1_024
        || locator.starts_with('/')
        || locator.contains(['\\', ':', '*', '?', '[', ']', '{', '}'])
        || locator.chars().any(char::is_control)
    {
        return None;
    }
    let dir = source_manifest.rsplit_once('/').map_or("", |(dir, _)| dir);
    let mut components: Vec<_> = dir.split('/').filter(|p| !p.is_empty()).collect();
    if components.iter().any(|p| matches!(*p, "." | "..")) {
        return None;
    }
    let locator = locator.strip_suffix('/').unwrap_or(locator);
    for part in locator.split('/') {
        match part {
            "." => {}
            ".." => {
                components.pop()?;
            }
            "" => return None,
            child => components.push(child),
        }
    }
    components.push("Cargo.toml");
    let result = components.join("/");
    (result.len() <= 1_024).then_some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cargo_path_is_manifest_relative_and_cannot_escape_repository() {
        assert_eq!(
            cargo_manifest("mono/app/Cargo.toml", "../shared").as_deref(),
            Some("mono/shared/Cargo.toml")
        );
        assert!(cargo_manifest("Cargo.toml", "../shared").is_none());
        assert!(cargo_manifest("sub/Cargo.toml", "C:/external").is_none());
    }
    #[test]
    fn npm_accepts_only_unambiguous_same_name_workspace_protocol() {
        assert!(matches!(
            direct_locator("npm", "workspace", None, Some("workspace:^")),
            DirectLocator::NpmSameName
        ));
        assert!(matches!(
            direct_locator("npm", "workspace", None, Some("workspace:../api")),
            DirectLocator::Unavailable
        ));
        assert!(matches!(
            direct_locator("npm", "registry", None, Some("^1")),
            DirectLocator::Unavailable
        ));
    }
}

// Build indexes once per report from unambiguously joined, observed workspace
// roots. Do not admit unknown or excluded Cargo candidates as confirmed members.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Binding<'a> {
    MatchedRecordedCandidate { manifest: &'a str, module: &'a str },
    PathNotCaptured,
    NameNotCaptured,
    TargetIdentityMismatch,
    Ambiguous,
    LocatorUnavailable,
}

type PackageIdentity<'a> = (&'a str, &'a str, &'a str); // name, manifest, stable module ID

#[derive(Default)]
pub(crate) struct CandidateIndex<'a> {
    cargo: std::collections::BTreeMap<&'a str, Option<PackageIdentity<'a>>>,
    npm: std::collections::BTreeMap<&'a str, Option<PackageIdentity<'a>>>,
}

impl<'a> CandidateIndex<'a> {
    pub(crate) fn add(
        &mut self,
        ecosystem: &str,
        name: &'a str,
        manifest: &'a str,
        module: &'a str,
    ) {
        let (map, key) = match ecosystem {
            "cargo" => (&mut self.cargo, manifest),
            "npm" => (&mut self.npm, name),
            _ => return,
        };
        let identity = (name, manifest, module);
        map.entry(key)
            .and_modify(|value| {
                if *value != Some(identity) {
                    *value = None;
                }
            })
            .or_insert(Some(identity));
    }

    pub(crate) fn resolve(
        &self,
        locator: DirectLocator<'_>,
        source_manifest: &str,
        dependency_name: &str,
    ) -> Binding<'a> {
        let (entry, missing) = match locator {
            DirectLocator::Unavailable => return Binding::LocatorUnavailable,
            DirectLocator::CargoPath(path) => {
                let Some(manifest) = cargo_manifest(source_manifest, path) else {
                    return Binding::LocatorUnavailable;
                };
                (self.cargo.get(manifest.as_str()), Binding::PathNotCaptured)
            }
            DirectLocator::NpmSameName => (self.npm.get(dependency_name), Binding::NameNotCaptured),
        };
        match entry {
            None => missing,
            Some(None) => Binding::Ambiguous,
            Some(Some((name, ..))) if *name != dependency_name => Binding::TargetIdentityMismatch,
            Some(Some((_, manifest, module))) => {
                Binding::MatchedRecordedCandidate { manifest, module }
            }
        }
    }
}

#[cfg(test)]
mod candidate_index_tests {
    use super::*;
    #[test]
    fn cargo_path_requires_exact_manifest_and_name_not_just_another_package_of_same_name() {
        let mut index = CandidateIndex::default();
        index.add(
            "cargo",
            "shared",
            "apps/shared/Cargo.toml",
            "cargo/apps/shared",
        );
        assert_eq!(
            index.resolve(
                DirectLocator::CargoPath("../shared"),
                "apps/a/Cargo.toml",
                "shared"
            ),
            Binding::MatchedRecordedCandidate {
                manifest: "apps/shared/Cargo.toml",
                module: "cargo/apps/shared"
            }
        );
        assert_eq!(
            index.resolve(
                DirectLocator::CargoPath("../unscanned"),
                "apps/a/Cargo.toml",
                "shared"
            ),
            Binding::PathNotCaptured
        );
        assert_eq!(
            index.resolve(
                DirectLocator::CargoPath("../shared"),
                "apps/a/Cargo.toml",
                "other"
            ),
            Binding::TargetIdentityMismatch
        );
    }

    #[test]
    fn npm_duplicate_names_do_not_pick_a_module() {
        let mut index = CandidateIndex::default();
        index.add("npm", "@org/shared", "apps/a/package.json", "npm/a");
        index.add("npm", "@org/shared", "apps/b/package.json", "npm/b");
        assert_eq!(
            index.resolve(
                DirectLocator::NpmSameName,
                "root/package.json",
                "@org/shared"
            ),
            Binding::Ambiguous
        );
    }
}
