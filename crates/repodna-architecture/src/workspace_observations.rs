//! Recorded workspace declarations joined to existing package and module identities.
//! Exact paths and narrow selector observations; no package-manager resolution.
use std::collections::{BTreeMap, BTreeSet};

use repodna_core::model::{
    SectionStatus,
    architecture::{ArchitectureReport, ModuleKind},
};
use serde::Serialize;

const MAX_ROWS: usize = 8_192;
const MAX_PATH_BYTES: usize = 1_024;
const MAX_PATTERN_PAIRS: usize = 32_768;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkspaceStatus {
    ObservedDeclarations,
    NoWorkspaceObserved,
    ArchitectureUnavailable,
    UnsupportedWorkspaceTool,
    InvalidWorkspaceManifest,
    LimitExceeded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum RootStatus {
    ExactDeclarationWithPackageModule,
    ExactDeclarationWithoutPackageModule,
    ExactDeclarationWithoutPackage,
    ExactDeclarationAmbiguous,
    PackageWithoutExactDeclaration,
    PatternNotEvaluated,
    PatternMatchLimitExceeded,
    PatternMatchesRecordedPackages,
    PatternNoRecordedMatch,
    PatternCandidateWithPackageModule,
    PatternCandidateWithoutPackageModule,
    PatternCandidateAmbiguous,
    InvalidOrUnsupportedSelector,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceRoot {
    pub selector: Option<String>,
    pub root: Option<String>,
    pub package_manifest: Option<String>,
    pub module_id: Option<String>,
    pub status: RootStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cargo_exclusion: Option<CargoExclusionObservation>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceObservations {
    pub schema_version: u8,
    pub architecture_status: SectionStatus,
    pub status: WorkspaceStatus,
    pub tool: Option<String>,
    pub manifest: Option<String>,
    pub roots: Vec<WorkspaceRoot>,
    /// The snapshot carries raw member selectors but not resolved policy/exclusions.
    pub exclusions_evaluated: bool,
    pub method: &'static str,
}

fn valid_relative(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_PATH_BYTES
        && !value.contains(['\\', ':', '*', '?', '[', ']', '{', '}', '!'])
        && !value.chars().any(char::is_control)
        && value
            .split('/')
            .all(|part| !matches!(part, "" | "." | ".."))
}

fn selector_path(selector: &str, parent: &str) -> Result<String, RootStatus> {
    if selector.starts_with('!') {
        return Err(RootStatus::InvalidOrUnsupportedSelector);
    }
    if selector.contains(['*', '?', '[', ']', '{', '}']) {
        return Err(RootStatus::PatternNotEvaluated);
    }
    let selector = selector.strip_prefix("./").unwrap_or(selector);
    let selector = selector.strip_suffix('/').unwrap_or(selector);
    if selector != "." && !valid_relative(selector) {
        return Err(RootStatus::InvalidOrUnsupportedSelector);
    }
    let root = match (parent, selector) {
        (parent, ".") => parent.to_owned(),
        ("", suffix) => suffix.to_owned(),
        (parent, suffix) => format!("{parent}/{suffix}"),
    };
    if root.len() > MAX_PATH_BYTES {
        return Err(RootStatus::InvalidOrUnsupportedSelector);
    }
    Ok(root)
}

/// Recognize just one whole '*' component in a safe workspace-relative path.
/// Repository ignore globs cannot be reused: they also match ancestors.
fn simple_pattern(selector: &str) -> Option<Vec<&str>> {
    let selector = selector.strip_prefix("./").unwrap_or(selector);
    let selector = selector.strip_suffix('/').unwrap_or(selector);
    let parts: Vec<_> = selector.split('/').collect();
    if parts.len() > 32
        || parts.iter().filter(|part| **part == "*").count() != 1
        || parts
            .iter()
            .any(|part| *part != "*" && !valid_relative(part))
    {
        return None;
    }
    Some(parts)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum CargoExclusionObservation {
    Unknown,
    MatchesRecordedExclusion,
    NoMatchAmongRecordedExclusions,
}

fn annotate_cargo_exclusions(
    report: &mut WorkspaceObservations,
    selectors: Option<&[String]>,
    parent: &str,
) {
    let Some(selectors) = selectors else {
        return;
    };
    if selectors.len() > 4_096
        || selectors.len().saturating_mul(report.roots.len()) > MAX_PATTERN_PAIRS
    {
        return;
    }
    let mut exact = BTreeSet::new();
    let mut patterns = Vec::new();
    let mut complete = true;
    for selector in selectors {
        if selector.len() > MAX_PATH_BYTES {
            complete = false;
            continue;
        }
        if let Ok(root) = selector_path(selector, parent) {
            exact.insert(root);
        } else if let Some(pattern) = simple_pattern(selector) {
            patterns.push(pattern);
        } else {
            complete = false;
        }
    }
    report.exclusions_evaluated = complete;
    for row in &mut report.roots {
        let Some(root) = row.root.as_deref() else {
            continue;
        };
        let relative = if parent.is_empty() {
            root
        } else {
            root.strip_prefix(parent)
                .and_then(|suffix| suffix.strip_prefix('/'))
                .unwrap_or("")
        };
        row.cargo_exclusion = Some(
            if exact.contains(root) || patterns.iter().any(|p| matches_pattern(p, relative)) {
                CargoExclusionObservation::MatchesRecordedExclusion
            } else if complete {
                CargoExclusionObservation::NoMatchAmongRecordedExclusions
            } else {
                CargoExclusionObservation::Unknown
            },
        );
    }
}

fn matches_pattern(parts: &[&str], root: &str) -> bool {
    let mut segments = root.split('/');
    for &part in parts {
        let Some(actual) = segments.next() else {
            return false;
        };
        if actual.is_empty()
            || (part == "*" && actual.starts_with('.'))
            || (part != "*" && part != actual)
        {
            return false;
        }
    }
    segments.next().is_none()
}

/// Report workspace selector observations rather than guessing package membership.
/// Neither missing rows nor unmatched packages prove exclusion from a workspace.
pub fn observe_workspace(graph: &ArchitectureReport) -> WorkspaceObservations {
    let mut report = WorkspaceObservations {
        schema_version: 1,
        architecture_status: graph.status,
        status: WorkspaceStatus::ArchitectureUnavailable,
        tool: None,
        manifest: None,
        roots: Vec::new(),
        exclusions_evaluated: false,
        method: "Exact Cargo/npm declarations and single whole-component wildcard matches against captured package roots only. An observed Cargo exclusion takes precedence when interpreting a selector match. Unsupported patterns, implicit memberships and omitted roots are not resolved. A match is not package-manager membership.",
    };
    if !graph.status.has_results() {
        return report;
    }
    let Some(workspace) = &graph.workspace else {
        report.status = WorkspaceStatus::NoWorkspaceObserved;
        return report;
    };
    if workspace
        .members
        .len()
        .saturating_add(graph.modules.len())
        .saturating_add(graph.packages.len())
        > MAX_ROWS
        || workspace.tool.len() > MAX_PATH_BYTES
        || workspace.manifest.len() > MAX_PATH_BYTES
        || workspace.members.iter().any(|s| s.len() > MAX_PATH_BYTES)
    {
        report.status = WorkspaceStatus::LimitExceeded;
        return report;
    }
    report.tool = Some(workspace.tool.clone());
    report.manifest = Some(workspace.manifest.clone());
    let (ecosystem, expected_manifest) = match workspace.tool.as_str() {
        "cargo-workspace" => ("cargo", "Cargo.toml"),
        "npm-workspaces" => ("npm", "package.json"),
        _ => {
            report.status = WorkspaceStatus::UnsupportedWorkspaceTool;
            return report;
        }
    };
    let (parent, name) = workspace
        .manifest
        .rsplit_once('/')
        .unwrap_or(("", &workspace.manifest));
    if name != expected_manifest || !valid_relative(&workspace.manifest) {
        report.status = WorkspaceStatus::InvalidWorkspaceManifest;
        return report;
    }
    let inside = |path: &str| {
        parent.is_empty()
            || path == parent
            || path
                .strip_prefix(parent)
                .is_some_and(|suffix| suffix.starts_with('/'))
    };
    let mut packages = BTreeMap::<&str, Option<&str>>::new();
    for pkg in &graph.packages {
        if pkg.ecosystem != ecosystem
            || !inside(&pkg.path)
            || (!pkg.path.is_empty() && !valid_relative(&pkg.path))
            || !valid_relative(&pkg.manifest)
        {
            continue;
        }
        let (root, name) = pkg.manifest.rsplit_once('/').unwrap_or(("", &pkg.manifest));
        if root != pkg.path || name != expected_manifest {
            continue;
        }
        packages
            .entry(&pkg.path)
            .and_modify(|slot| *slot = None)
            .or_insert(Some(&pkg.manifest));
    }
    let mut modules = BTreeMap::<&str, Option<&str>>::new();
    for module in &graph.modules {
        if module.kind != ModuleKind::Package
            || !inside(&module.path)
            || (!module.path.is_empty() && !valid_relative(&module.path))
            || module.id.is_empty()
            || module.id.len() > MAX_PATH_BYTES
            || module.id.chars().any(char::is_control)
        {
            continue;
        }
        modules
            .entry(&module.path)
            .and_modify(|slot| *slot = None)
            .or_insert(Some(&module.id));
    }

    let selectors: BTreeSet<_> = workspace.members.iter().map(String::as_str).collect();
    let mut declarations = BTreeSet::new();
    let mut pair_budget = MAX_PATTERN_PAIRS;
    let mut extra_rows = MAX_ROWS.saturating_sub(selectors.len() + packages.len());
    for selector in selectors {
        let mut row = WorkspaceRoot {
            selector: Some(selector.into()),
            root: None,
            package_manifest: None,
            module_id: None,
            status: RootStatus::InvalidOrUnsupportedSelector,
            cargo_exclusion: None,
        };
        match selector_path(selector, parent) {
            Err(RootStatus::PatternNotEvaluated) => {
                row.status = RootStatus::PatternNotEvaluated;
                if let Some(pattern) = simple_pattern(selector) {
                    // Charge a complete query before observing any result so that
                    // a limited query never masquerades as a no-match.
                    if packages.len() > pair_budget || packages.len() > extra_rows {
                        row.status = RootStatus::PatternMatchLimitExceeded;
                    } else {
                        pair_budget -= packages.len();
                        row.status = RootStatus::PatternNoRecordedMatch;
                        for (&path, &manifest) in &packages {
                            let relative = if parent.is_empty() {
                                path
                            } else {
                                path.strip_prefix(parent)
                                    .and_then(|suffix| suffix.strip_prefix('/'))
                                    .unwrap_or("")
                            };
                            if !matches_pattern(&pattern, relative) {
                                continue;
                            }
                            extra_rows -= 1;
                            row.status = RootStatus::PatternMatchesRecordedPackages;
                            let (status, module_id) = match (manifest, modules.get(path).copied()) {
                                (None, _) | (_, Some(None)) => {
                                    (RootStatus::PatternCandidateAmbiguous, None)
                                }
                                (Some(_), None) => {
                                    (RootStatus::PatternCandidateWithoutPackageModule, None)
                                }
                                (Some(_), Some(Some(id))) => {
                                    (RootStatus::PatternCandidateWithPackageModule, Some(id))
                                }
                            };
                            report.roots.push(WorkspaceRoot {
                                selector: Some(selector.into()),
                                root: Some(path.into()),
                                package_manifest: manifest.map(str::to_owned),
                                module_id: module_id.map(str::to_owned),
                                status,
                                cargo_exclusion: None,
                            });
                        }
                    }
                }
            }
            Err(status) => row.status = status,
            Ok(root) => {
                declarations.insert(root.clone());
                let pkg = packages.get(root.as_str());
                let module = modules.get(root.as_str());
                row.status = match (pkg, module) {
                    (Some(None), _) | (Some(Some(_)), Some(None)) => {
                        RootStatus::ExactDeclarationAmbiguous
                    }
                    (None, _) => RootStatus::ExactDeclarationWithoutPackage,
                    (Some(Some(_)), None) => RootStatus::ExactDeclarationWithoutPackageModule,
                    (Some(Some(_)), Some(Some(_))) => RootStatus::ExactDeclarationWithPackageModule,
                };
                row.package_manifest = pkg.copied().flatten().map(str::to_owned);
                if row.status == RootStatus::ExactDeclarationWithPackageModule {
                    row.module_id = module.copied().flatten().map(str::to_owned);
                }
                row.root = Some(root);
            }
        }
        report.roots.push(row);
    }
    for (path, manifest) in packages {
        if !declarations.contains(path) {
            let module_id = manifest.and_then(|_| modules.get(path).copied().flatten());
            report.roots.push(WorkspaceRoot {
                selector: None,
                root: Some(path.into()),
                package_manifest: manifest.map(str::to_owned),
                module_id: module_id.map(str::to_owned),
                status: RootStatus::PackageWithoutExactDeclaration,
                cargo_exclusion: None,
            });
        }
    }
    if ecosystem == "cargo" {
        annotate_cargo_exclusions(&mut report, workspace.cargo_excludes.as_deref(), parent);
    }
    report.status = WorkspaceStatus::ObservedDeclarations;
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use repodna_core::{
        confidence::Confidence,
        model::architecture::{ModuleRecord, PackageBoundary, WorkspaceInfo},
    };

    fn package(path: &str, ecosystem: &str, manifest: &str) -> PackageBoundary {
        PackageBoundary {
            name: "non-unique display name".into(),
            path: path.into(),
            ecosystem: ecosystem.into(),
            manifest: manifest.into(),
            internal_dependencies: vec![],
        }
    }

    fn module(id: &str, path: &str) -> ModuleRecord {
        ModuleRecord {
            id: id.into(),
            name: "shared display name".into(),
            path: path.into(),
            kind: ModuleKind::Package,
            language: None,
            files: 1,
            code_lines: 1,
            fan_in: 0,
            fan_out: 0,
            instability: 0.0,
            centrality: 0.0,
            layer: None,
            inferred: false,
            confidence: Confidence::High,
            importance: vec![],
            external_dependencies: vec![],
            evidence: vec![],
        }
    }

    #[test]
    fn joins_nested_exact_roots_preserving_id_and_unknown_membership() {
        let graph = ArchitectureReport {
            status: SectionStatus::Partial,
            workspace: Some(WorkspaceInfo {
                tool: "cargo-workspace".into(),
                manifest: "mono/Cargo.toml".into(),
                members: ["./apps/a", "apps/**", "missing", "../foreign"]
                    .map(str::to_owned)
                    .to_vec(),
                cargo_excludes: None,
            }),
            packages: vec![
                package("mono/apps/a", "cargo", "mono/apps/a/Cargo.toml"),
                package("mono/apps/b", "cargo", "mono/apps/b/Cargo.toml"),
                package("mono/apps/a", "npm", "mono/apps/a/package.json"),
                package("monorepo/foreign", "cargo", "monorepo/foreign/Cargo.toml"),
            ],
            modules: vec![module("stable/a", "mono/apps/a")],
            ..ArchitectureReport::default()
        };
        let report = observe_workspace(&graph);
        assert_eq!(report.roots.len(), 5);
        assert_eq!(report.roots[0].module_id.as_deref(), Some("stable/a"));
        assert_eq!(
            report.roots[0].status,
            RootStatus::ExactDeclarationWithPackageModule
        );
        assert_eq!(
            report.roots[1].status,
            RootStatus::InvalidOrUnsupportedSelector
        );
        assert_eq!(report.roots[2].status, RootStatus::PatternNotEvaluated);
        assert_eq!(
            report.roots[3].status,
            RootStatus::ExactDeclarationWithoutPackage
        );
        assert_eq!(report.roots[4].root.as_deref(), Some("mono/apps/b"));
        assert_eq!(
            report.roots[4].status,
            RootStatus::PackageWithoutExactDeclaration
        );
        assert!(!report.exclusions_evaluated);
    }

    #[test]
    fn wildcard_observes_only_exact_depth_same_ecosystem_candidates() {
        let graph = ArchitectureReport {
            status: SectionStatus::Partial,
            workspace: Some(WorkspaceInfo {
                tool: "cargo-workspace".into(),
                manifest: "mono/Cargo.toml".into(),
                members: ["apps/*", "apps/**", "tools/*", "!apps/a"]
                    .map(str::to_owned)
                    .to_vec(),
                cargo_excludes: None,
            }),
            packages: vec![
                package("mono/apps/a", "cargo", "mono/apps/a/Cargo.toml"),
                package("mono/apps/a/deep", "cargo", "mono/apps/a/deep/Cargo.toml"),
                package("mono/apps/.hidden", "cargo", "mono/apps/.hidden/Cargo.toml"),
                package("mono/apps/web", "npm", "mono/apps/web/package.json"),
            ],
            modules: vec![module("stable/a", "mono/apps/a")],
            ..ArchitectureReport::default()
        };
        let report = observe_workspace(&graph);
        let candidates: Vec<_> = report
            .roots
            .iter()
            .filter(|row| {
                row.status == RootStatus::PatternCandidateWithPackageModule
                    || row.status == RootStatus::PatternCandidateWithoutPackageModule
                    || row.status == RootStatus::PatternCandidateAmbiguous
            })
            .collect();
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].root.as_deref(), Some("mono/apps/a"));
        assert_eq!(candidates[0].module_id.as_deref(), Some("stable/a"));
        for (selector, status) in [
            ("apps/*", RootStatus::PatternMatchesRecordedPackages),
            ("apps/**", RootStatus::PatternNotEvaluated),
            ("tools/*", RootStatus::PatternNoRecordedMatch),
            ("!apps/a", RootStatus::InvalidOrUnsupportedSelector),
        ] {
            assert!(
                report
                    .roots
                    .iter()
                    .any(|row| row.selector.as_deref() == Some(selector) && row.status == status)
            );
        }
        assert!(!report.exclusions_evaluated);
        assert!(report.method.contains("not package-manager membership"));
    }

    #[test]
    fn cargo_exclusions_override_observed_matches_without_guessing_unknowns() {
        let mut graph = ArchitectureReport {
            status: SectionStatus::Partial,
            workspace: Some(WorkspaceInfo {
                tool: "cargo-workspace".into(),
                manifest: "Cargo.toml".into(),
                members: vec!["apps/*".into()],
                cargo_excludes: Some(vec!["apps/a".into(), "other/**".into()]),
            }),
            packages: vec![
                package("apps/a", "cargo", "apps/a/Cargo.toml"),
                package("apps/b", "cargo", "apps/b/Cargo.toml"),
            ],
            ..ArchitectureReport::default()
        };
        fn candidates(r: &WorkspaceObservations) -> Vec<Option<CargoExclusionObservation>> {
            r.roots
                .iter()
                .filter(|v| v.selector.is_some() && v.root.is_some())
                .map(|v| v.cargo_exclusion)
                .collect()
        }
        let r = observe_workspace(&graph);
        assert!(!r.exclusions_evaluated);
        assert_eq!(
            candidates(&r),
            vec![
                Some(CargoExclusionObservation::MatchesRecordedExclusion),
                Some(CargoExclusionObservation::Unknown),
            ]
        );
        graph.workspace.as_mut().unwrap().cargo_excludes = Some(vec![]);
        let r = observe_workspace(&graph);
        assert!(r.exclusions_evaluated);
        assert_eq!(
            candidates(&r),
            vec![Some(CargoExclusionObservation::NoMatchAmongRecordedExclusions); 2]
        );
        graph.workspace.as_mut().unwrap().cargo_excludes = None;
        let r = observe_workspace(&graph);
        assert!(!r.exclusions_evaluated);
        assert_eq!(candidates(&r), vec![None; 2]);
    }

    #[test]
    fn ambiguity_and_unsupported_provider_do_not_pick_an_identity() {
        let mut graph = ArchitectureReport {
            status: SectionStatus::Analyzed,
            workspace: Some(WorkspaceInfo {
                tool: "npm-workspaces".into(),
                manifest: "package.json".into(),
                members: vec!["pkg".into()],
                cargo_excludes: None,
            }),
            packages: vec![package("pkg", "npm", "pkg/package.json")],
            modules: vec![module("one", "pkg"), module("two", "pkg")],
            ..ArchitectureReport::default()
        };
        let report = observe_workspace(&graph);
        assert_eq!(
            report.roots[0].status,
            RootStatus::ExactDeclarationAmbiguous
        );
        assert!(report.roots[0].module_id.is_none());
        graph.workspace.as_mut().unwrap().tool = "go".into();
        let report = observe_workspace(&graph);
        assert_eq!(report.status, WorkspaceStatus::UnsupportedWorkspaceTool);
        assert!(report.roots.is_empty());
    }
}
