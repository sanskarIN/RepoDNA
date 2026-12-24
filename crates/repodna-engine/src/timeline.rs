//! The evolution stage: snapshots, historical architecture, evolution analysis, and recent
//! changes.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use rayon::ThreadPool;
use rayon::prelude::*;
use repodna_architecture::{ArchitectureInput, SourceFile};
use repodna_core::cancel::CancellationToken;
use repodna_core::config::Config;
use repodna_core::model::dependencies::DependencyReport;
use repodna_core::model::evolution::{
    Snapshot, SnapshotArchitecture, SnapshotDirectory, SnapshotEdge,
};
use repodna_core::model::insights::RecentChanges;
use repodna_core::model::languages::ParserCapability;
use repodna_core::model::structure::FileCategory;
use repodna_core::time::SECONDS_PER_DAY;
use repodna_dependencies::{DependencyFile, analyze, is_dependency_file};
use repodna_discovery::{ClassificationOverrides, classify};
use repodna_evolution::recent::recent_changes;
use repodna_evolution::snapshots::{build_snapshot, plan_snapshots};
use repodna_evolution::{EvolutionInput, EvolutionOutput, LanguageNames};
use repodna_git::{BlobLimits, GitError, GitRunner, TreeEntry, list_tree, read_blobs};
use repodna_parser::{FileAnalysis, LanguageRegistry, LanguageSpec, analyze_source};

use crate::history::GitStage;

#[path = "timeline_complexity.rs"]
mod timeline_complexity;
#[path = "timeline_dependencies.rs"]
mod timeline_dependencies;
use timeline_dependencies::{ManifestCache, ManifestObservation, ReleaseManifestSample};

/// Source files read per historical snapshot (in path order).
const HISTORICAL_MAX_FILES: usize = 5_000;
/// Files larger than this are not read at historical revisions.
const HISTORICAL_MAX_FILE_BYTES: u64 = 512 * 1024;
/// Bytes read per historical snapshot (files unchanged since the previous snapshot are
/// not read again).
const HISTORICAL_MAX_TOTAL_BYTES: u64 = 64 * 1024 * 1024;
/// Module edges kept per snapshot (heaviest first).
const HISTORICAL_MAX_EDGES: usize = 500;

/// Everything the evolution stage needs.
#[derive(Debug, Clone, Copy)]
pub struct TimelineInput<'a> {
    /// Git runner.
    pub git: &'a GitRunner,
    /// Working tree root.
    pub root: &'a Path,
    /// Results of the Git stage.
    pub stage: &'a GitStage,
    /// Current modules as `(module id, member paths)`.
    pub modules: &'a [(String, Vec<String>)],
    /// Paths in the current tree.
    pub current_files: &'a HashSet<&'a str>,
    /// The current working-tree dependency section. Historical comparisons use committed trees instead.
    pub current_dependencies: &'a DependencyReport,
    /// Configuration.
    pub config: &'a Config,
    /// Language registry.
    pub registry: &'a LanguageRegistry,
    /// Reconstruct module structure and dependencies at every snapshot (deep profile).
    pub historical_architecture: bool,
}

/// Results of the evolution stage.
#[derive(Debug)]
pub struct TimelineStage {
    /// Evolution section and findings.
    pub evolution: EvolutionOutput,
    /// What changed in the recent window.
    pub recent: Option<RecentChanges>,
    /// Problems that did not stop the stage.
    pub notes: Vec<String>,
}

/// A first-party source file selected at a historical revision.
struct HistoricalSource<'a> {
    entry: &'a TreeEntry,
    spec: &'a LanguageSpec,
    test: bool,
}

impl HistoricalSource<'_> {
    /// The analysis of a file depends only on its contents and its language.
    fn key(&self) -> AnalysisKey {
        (self.entry.object.clone(), self.spec.id.clone())
    }
}

/// A blob's object name and the language it was analyzed as.
type AnalysisKey = (String, String);

/// Analyses from the previous snapshot. Most files do not change between two snapshots,
/// so only new and changed files are read and analyzed again.
pub type SnapshotAnalyses = HashMap<AnalysisKey, FileAnalysis>;

/// Reconstructs the module structure and the module dependencies at `revision` by reading
/// its manifests and first-party source files and running the architecture analysis on them.
///
/// `analyses` holds the file analyses of the previous snapshot; on return it holds this
/// snapshot's. Files are analyzed on `pool` when one is given.
#[allow(clippy::too_many_arguments)]
pub fn historical_architecture(
    git: &GitRunner,
    root: &Path,
    revision: &str,
    entries: &[TreeEntry],
    registry: &LanguageRegistry,
    analyses: &mut SnapshotAnalyses,
    pool: Option<&ThreadPool>,
    cancel: &CancellationToken,
) -> Result<SnapshotArchitecture, GitError> {
    let overrides = ClassificationOverrides::default();
    let mut manifests: Vec<String> = Vec::new();
    let mut sources: Vec<HistoricalSource<'_>> = Vec::new();
    let mut eligible_sources = 0;
    for entry in entries
        .iter()
        .filter(|entry| entry.mode != "120000" && entry.size <= HISTORICAL_MAX_FILE_BYTES)
    {
        if is_dependency_file(&entry.path) {
            manifests.push(entry.path.clone());
            continue;
        }
        let Some(spec) = registry.detect_path(&entry.path) else {
            continue;
        };
        if spec.capability() != ParserCapability::Lexical {
            continue;
        }
        let classification = classify(&entry.path, Some(spec.kind), &overrides);
        let code = matches!(
            classification.category,
            FileCategory::Source | FileCategory::Test
        ) && !classification.vendored
            && !classification.generated;
        if code {
            eligible_sources += 1;
            if sources.len() < HISTORICAL_MAX_FILES {
                sources.push(HistoricalSource {
                    entry,
                    spec,
                    test: classification.category == FileCategory::Test,
                });
            }
        }
    }
    // Read each new or changed file once, even when several paths have the same contents.
    let mut pending: HashMap<AnalysisKey, &HistoricalSource<'_>> = HashMap::new();
    for source in &sources {
        let key = source.key();
        if !analyses.contains_key(&key) {
            pending.entry(key).or_insert(source);
        }
    }
    let mut pending: Vec<(AnalysisKey, &HistoricalSource<'_>)> = pending.into_iter().collect();
    pending.sort_by(|a, b| a.1.entry.path.cmp(&b.1.entry.path));
    let mut paths = manifests.clone();
    paths.extend(pending.iter().map(|(_, source)| source.entry.path.clone()));
    let texts: HashMap<String, String> = read_blobs(
        git,
        root,
        revision,
        &paths,
        BlobLimits {
            max_blob_bytes: HISTORICAL_MAX_FILE_BYTES,
            max_total_bytes: HISTORICAL_MAX_TOTAL_BYTES,
        },
        cancel,
    )?
    .into_iter()
    .map(|(path, bytes)| (path, String::from_utf8_lossy(&bytes).into_owned()))
    .collect();

    let dependency_files: Vec<DependencyFile<'_>> = manifests
        .iter()
        .filter_map(|path| {
            texts
                .get(path)
                .map(|content| DependencyFile { path, content })
        })
        .collect();
    let dependencies = analyze(&dependency_files);
    let work = || -> Vec<(AnalysisKey, FileAnalysis)> {
        pending
            .into_par_iter()
            .filter_map(|(key, source)| {
                let text = texts.get(&source.entry.path)?;
                Some((key, analyze_source(source.spec, text)))
            })
            .collect()
    };
    let analyzed = match pool {
        Some(pool) => pool.install(work),
        None => work(),
    };
    analyses.extend(analyzed);
    let keys: Vec<AnalysisKey> = sources.iter().map(HistoricalSource::key).collect();
    let lexical_complexity = timeline_complexity::summarize(
        eligible_sources,
        keys.iter().map(|key| analyses.get(key)),
        cancel,
    )?;
    let files: Vec<SourceFile<'_>> = sources
        .iter()
        .zip(&keys)
        .map(|(source, key)| {
            let analysis = analyses.get(key);
            SourceFile {
                path: &source.entry.path,
                language: Some(source.spec.id.as_str()),
                code_lines: analysis.map_or(0, |a| a.lines.code),
                first_party: true,
                test: source.test,
                analysis,
            }
        })
        .collect();
    let declared: Vec<(String, String)> = dependencies
        .report
        .dependencies
        .iter()
        .map(|d| (d.ecosystem.clone(), d.name.clone()))
        .collect();
    let output = repodna_architecture::analyze(
        &ArchitectureInput {
            files: &files,
            packages: &dependencies.packages,
            workspace: dependencies.workspace.as_ref(),
            declared_entrypoints: &dependencies.entrypoints,
            declared_dependencies: &declared,
            max_file_edges: 0,
        },
        cancel,
    )
    .map_err(|_| GitError::Cancelled)?;

    let mut bytes: HashMap<&str, u64> = HashMap::new();
    for (source, module) in sources.iter().zip(&output.module_of) {
        if let Some(module) = module {
            *bytes.entry(module.as_str()).or_default() += source.entry.size;
        }
    }
    let path_of: HashMap<&str, &str> = output
        .report
        .modules
        .iter()
        .map(|module| (module.id.as_str(), module.path.as_str()))
        .collect();
    let modules = output
        .report
        .modules
        .iter()
        .map(|module| SnapshotDirectory {
            path: module.path.clone(),
            files: module.files,
            bytes: bytes.get(module.id.as_str()).copied().unwrap_or(0),
        })
        .collect();
    let mut edges: Vec<SnapshotEdge> = output
        .report
        .module_edges
        .iter()
        .map(|edge| SnapshotEdge {
            from: path_of
                .get(edge.from.as_str())
                .map_or_else(|| edge.from.clone(), |path| (*path).to_owned()),
            to: path_of
                .get(edge.to.as_str())
                .map_or_else(|| edge.to.clone(), |path| (*path).to_owned()),
            weight: edge.weight,
        })
        .collect();
    edges.sort_by(|a, b| {
        b.weight
            .cmp(&a.weight)
            .then_with(|| a.from.cmp(&b.from))
            .then_with(|| a.to.cmp(&b.to))
    });
    edges.truncate(HISTORICAL_MAX_EDGES);
    // Keep only this snapshot's analyses, so memory stays bounded by one snapshot.
    let used: HashSet<AnalysisKey> = keys.into_iter().collect();
    analyses.retain(|key, _| used.contains(key));
    Ok(SnapshotArchitecture {
        modules,
        edges,
        lexical_complexity: Some(lexical_complexity),
    })
}

/// Runs the evolution stage.
pub fn run_timeline(
    input: &TimelineInput<'_>,
    cancel: &CancellationToken,
) -> Result<TimelineStage, GitError> {
    let TimelineInput {
        git,
        root,
        stage,
        modules,
        current_files,
        current_dependencies: _,
        config,
        registry,
        historical_architecture: with_architecture,
    } = *input;
    let mut notes = Vec::new();
    let plans = plan_snapshots(
        &stage.history,
        &stage.releases,
        usize::try_from(config.analysis.snapshots).unwrap_or(usize::MAX),
    );
    let mut snapshots: Vec<Snapshot> = Vec::with_capacity(plans.len());
    let mut analyses = SnapshotAnalyses::new();
    let mut manifests = ManifestCache::default();
    let recent_revisions = stage.history.commits.first().and_then(|latest| {
        let window_start =
            latest.timestamp - i64::from(config.thresholds.recent_days) * SECONDS_PER_DAY;
        stage
            .history
            .commits
            .iter()
            .find(|commit| commit.timestamp <= window_start)
            .map(|base| (base.hash.as_str(), latest.hash.as_str()))
    });
    let mut compared: (
        Option<Arc<ManifestObservation>>,
        Option<Arc<ManifestObservation>>,
    ) = (None, None);
    let release_revisions =
        repodna_evolution::release_windows::recent_release_revisions(&stage.releases);
    let mut release_samples = std::collections::BTreeMap::<String, ReleaseManifestSample>::new();
    let mut release_budget = timeline_dependencies::RELEASE_RETAINED_BYTES;
    let pool = with_architecture
        .then(|| {
            rayon::ThreadPoolBuilder::new()
                .num_threads(config.performance.parallelism.threads())
                .build()
                .ok()
        })
        .flatten();
    for plan in &plans {
        let capture_release = release_revisions.contains(plan.revision.as_str());
        if capture_release {
            // Planned but unavailable is distinct from an endpoint outside the sample.
            release_samples.insert(plan.revision.clone(), ReleaseManifestSample::Unavailable);
        }
        match list_tree(git, root, &plan.revision, cancel) {
            Ok(entries) => {
                let mut snapshot = build_snapshot(plan, &entries, registry);
                match manifests.observe(git, root, &plan.revision, &entries, cancel) {
                    Ok(evidence) => {
                        snapshot.dependencies = evidence.direct_count();
                        if capture_release {
                            release_samples.insert(
                                plan.revision.clone(),
                                timeline_dependencies::retain_release_sample(
                                    &evidence,
                                    &mut release_budget,
                                ),
                            );
                        }
                        if let Some(description) = evidence.notes() {
                            notes.push(format!(
                                "Dependency count at snapshot {} is unavailable: {description}",
                                plan.label
                            ));
                        }
                        if let Some((before, after)) = recent_revisions {
                            if plan.revision == before {
                                compared.0 = Some(Arc::clone(&evidence));
                            }
                            if plan.revision == after {
                                compared.1 = Some(evidence);
                            }
                        }
                    }
                    Err(GitError::Cancelled) => return Err(GitError::Cancelled),
                    Err(error) => notes.push(format!(
                        "Manifests at snapshot {} could not be read: {error}",
                        plan.label
                    )),
                }
                if with_architecture {
                    match historical_architecture(
                        git,
                        root,
                        &plan.revision,
                        &entries,
                        registry,
                        &mut analyses,
                        pool.as_ref(),
                        cancel,
                    ) {
                        Ok(architecture) => snapshot.architecture = Some(architecture),
                        Err(GitError::Cancelled) => return Err(GitError::Cancelled),
                        Err(error) => notes.push(format!(
                            "Architecture at snapshot {} could not be reconstructed: {error}",
                            plan.label
                        )),
                    }
                }
                snapshots.push(snapshot);
            }
            Err(GitError::Cancelled) => return Err(GitError::Cancelled),
            Err(error) => notes.push(format!(
                "Snapshot {} could not be read: {error}",
                plan.label
            )),
        }
    }
    let language_names = LanguageNames::new(
        registry
            .languages()
            .iter()
            .map(|spec| (spec.id.clone(), spec.name.clone())),
    );
    let mut evolution = repodna_evolution::analyze(EvolutionInput {
        history: &stage.history,
        releases: &stage.releases,
        dormant_periods: &stage.report.dormant_periods,
        file_history: &stage.report.file_history,
        snapshots,
        modules,
        language_names: &language_names,
    });

    for window in &mut evolution.report.release_windows {
        cancel.check().map_err(|_| GitError::Cancelled)?;
        window.dependency_comparison = Some(timeline_dependencies::compare_release(
            release_samples.get(&window.from_revision),
            release_samples.get(&window.to_revision),
        ));
    }

    let mut recent = recent_changes(&stage.history, config.thresholds.recent_days, current_files);
    if let (Some(recent), Some((before, after))) = (recent.as_mut(), recent_revisions) {
        let mut observe = |revision, sampled: Option<Arc<ManifestObservation>>| {
            if let Some(sampled) = sampled {
                return Ok(sampled);
            }
            let entries = list_tree(git, root, revision, cancel)?;
            manifests.observe(git, root, revision, &entries, cancel)
        };
        match observe(before, compared.0)
            .and_then(|base| observe(after, compared.1).map(|head| (base, head)))
        {
            Ok((base, head)) => {
                if let Some(changes) = timeline_dependencies::compare(&base, &head) {
                    recent.dependency_changes = changes;
                } else {
                    notes.push("Recent dependency changes are unavailable: at least one committed manifest inventory is incomplete.".to_owned());
                }
            }
            Err(GitError::Cancelled) => return Err(GitError::Cancelled),
            Err(error) => notes.push(format!(
                "Committed manifests could not be compared: {error}"
            )),
        }
    }
    Ok(TimelineStage {
        evolution,
        recent,
        notes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::run_git_stage;
    use repodna_core::time::Timestamp;
    use repodna_testkit::{GitRepo, git_available};
    use std::collections::{BTreeMap, BTreeSet};

    #[test]
    fn builds_snapshots_and_recent_dependency_changes() {
        if !git_available() {
            return;
        }
        let repo = GitRepo::new();
        repo.write(
            "package.json",
            r#"{"name":"app","dependencies":{"react":"^18.0.0"}}"#,
        );
        repo.write("src/a.ts", "export const a = 1;\n");
        repo.commit("initial", "Ana", "ana@example.test", "2023-01-01T10:00:00Z");
        repo.write(
            "package.json",
            r#"{"name":"app","dependencies":{"react":"^19.0.0","zod":"^3.0.0"}}"#,
        );
        repo.write("src/b.ts", "export const b = 2;\n");
        repo.commit("upgrade", "Bo", "bo@example.test", "2024-05-01T10:00:00Z");
        let git = GitRunner::detect().unwrap();
        let cancel = CancellationToken::new();
        let files: BTreeSet<String> = ["package.json", "src/a.ts", "src/b.ts"]
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        let config = Config::default();
        let stage = run_git_stage(
            &git,
            repo.path(),
            &files,
            &config,
            Timestamp::from_ymd(2024, 6, 1).unwrap(),
            &cancel,
        )
        .unwrap();
        let contents: BTreeMap<String, String> = [(
            "package.json".to_owned(),
            std::fs::read_to_string(repo.path().join("package.json")).unwrap(),
        )]
        .into();
        let current = crate::deps::run_dependencies(&contents);
        let current_files: HashSet<&str> = files.iter().map(String::as_str).collect();
        let modules = vec![(
            "src".to_owned(),
            vec!["src/a.ts".to_owned(), "src/b.ts".to_owned()],
        )];
        let timeline = run_timeline(
            &TimelineInput {
                git: &git,
                root: repo.path(),
                stage: &stage,
                modules: &modules,
                current_files: &current_files,
                current_dependencies: &current.report,
                config: &config,
                registry: LanguageRegistry::builtin(),
                historical_architecture: false,
            },
            &cancel,
        )
        .unwrap();
        let report = &timeline.evolution.report;
        assert_eq!(report.snapshots.len(), 2);
        assert_eq!(report.snapshots[0].files, 2);
        assert_eq!(report.snapshots[1].files, 3);
        assert_eq!(report.snapshots[0].dependencies, Some(1));
        assert_eq!(report.snapshots[1].dependencies, Some(2));
        assert_eq!(report.module_ages.len(), 1);
        let recent = timeline.recent.unwrap();
        assert_eq!(recent.commits, 1);
        let changes: Vec<(&str, repodna_core::model::insights::ChangeKind)> = recent
            .dependency_changes
            .iter()
            .map(|c| (c.name.as_str(), c.change))
            .collect();
        assert_eq!(
            changes,
            vec![
                ("react", repodna_core::model::insights::ChangeKind::Changed),
                ("zod", repodna_core::model::insights::ChangeKind::Added)
            ]
        );
        assert!(timeline.notes.is_empty());
        assert!(report.snapshots.iter().all(|s| s.architecture.is_none()));
    }

    fn recent_fixture(repo: &GitRepo, current_paths: &[&str]) -> TimelineStage {
        let git = GitRunner::detect().unwrap();
        let cancel = CancellationToken::new();
        let paths = current_paths.iter().map(|p| (*p).to_owned()).collect();
        let current_files = current_paths.iter().copied().collect();
        let config = Config::default();
        let stage = run_git_stage(
            &git,
            repo.path(),
            &paths,
            &config,
            Timestamp::from_ymd(2025, 2, 1).unwrap(),
            &cancel,
        )
        .unwrap();
        run_timeline(
            &TimelineInput {
                git: &git,
                root: repo.path(),
                stage: &stage,
                modules: &[],
                current_files: &current_files,
                current_dependencies: &DependencyReport::default(),
                config: &config,
                registry: LanguageRegistry::builtin(),
                historical_architecture: false,
            },
            &cancel,
        )
        .unwrap()
    }

    #[test]
    fn compares_exact_committed_workspace_declarations_and_removed_manifest() {
        if !git_available() {
            return;
        }
        let repo = GitRepo::new();
        repo.write(
            "a/package.json",
            r#"{"name":"workspace-a","dependencies":{"same":"1"}}"#,
        );
        repo.write(
            "b/package.json",
            r#"{"name":"workspace-b","dependencies":{"same":"2"}}"#,
        );
        repo.write(
            "old/package.json",
            r#"{"name":"gone","dependencies":{"removed-dep":"4"}}"#,
        );
        repo.write(
            "legacy/Cargo.toml",
            "[package]\nname='moved'\nversion='0.1.0'\n[dependencies]\nregex='1'\n",
        );
        repo.commit("initial", "Ana", "ana@example.test", "2023-01-01T10:00:00Z");
        repo.write(
            "b/package.json",
            r#"{"name":"workspace-b","dependencies":{"same":"3"}}"#,
        );
        repo.remove("old/package.json");
        repo.rename("legacy/Cargo.toml", "new tree/Cargo.toml");
        repo.commit(
            "move, remove and update later workspace",
            "Ana",
            "ana@example.test",
            "2025-01-01T10:00:00Z",
        );
        // Uncommitted changes cannot contaminate revision evidence.
        repo.write(
            "b/package.json",
            r#"{"name":"workspace-b","dependencies":{"same":"9000"}}"#,
        );
        let report = recent_fixture(
            &repo,
            &["a/package.json", "b/package.json", "new tree/Cargo.toml"],
        );
        assert!(report.notes.is_empty(), "{:?}", report.notes);
        assert_eq!(
            report
                .evolution
                .report
                .snapshots
                .iter()
                .map(|s| s.dependencies)
                .collect::<Vec<_>>(),
            vec![Some(3), Some(2)]
        );
        let changes = report.recent.unwrap().dependency_changes;
        assert_eq!(changes.len(), 2);
        assert_eq!(
            (
                changes[0].manifest.as_str(),
                changes[0].from.as_deref(),
                changes[0].to.as_deref()
            ),
            ("b/package.json", Some("2"), Some("3"))
        );
        assert_eq!(
            (
                changes[1].manifest.as_str(),
                changes[1].from.as_deref(),
                changes[1].to.as_deref()
            ),
            ("old/package.json", Some("4"), None)
        );
    }

    #[test]
    fn malformed_historical_manifest_never_generates_dependency_removals() {
        if !git_available() {
            return;
        }
        let repo = GitRepo::new();
        repo.write(
            "package.json",
            r#"{"name":"valid","dependencies":{"same":"1"}}"#,
        );
        repo.commit("valid", "Ana", "ana@example.test", "2023-01-01T10:00:00Z");
        repo.write("package.json", "{invalid");
        repo.commit(
            "broken manifest",
            "Ana",
            "ana@example.test",
            "2025-01-01T10:00:00Z",
        );
        let report = recent_fixture(&repo, &["package.json"]);
        assert_eq!(report.evolution.report.snapshots[0].dependencies, Some(1));
        assert_eq!(report.evolution.report.snapshots[1].dependencies, None);
        assert!(report.recent.unwrap().dependency_changes.is_empty());
        assert!(report.notes.iter().any(|n| n.contains("incomplete")));
    }

    #[test]
    fn reconstructs_architecture_at_each_snapshot() {
        if !git_available() {
            return;
        }
        let repo = GitRepo::new();
        repo.write("lib/util.ts", "export const one = 1;\n");
        repo.write("app/main.ts", "export const main = 1;\n");
        repo.commit("initial", "Ana", "ana@example.test", "2023-01-01T10:00:00Z");
        repo.write(
            "app/main.ts",
            "import { one } from '../lib/util';\nexport const main = one;\n",
        );
        repo.commit(
            "use util",
            "Ana",
            "ana@example.test",
            "2024-01-01T10:00:00Z",
        );
        let git = GitRunner::detect().unwrap();
        let cancel = CancellationToken::new();
        let files: BTreeSet<String> = ["app/main.ts", "lib/util.ts"]
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        let config = Config::default();
        let stage = run_git_stage(
            &git,
            repo.path(),
            &files,
            &config,
            Timestamp::from_ymd(2024, 2, 1).unwrap(),
            &cancel,
        )
        .unwrap();
        let current_files: HashSet<&str> = files.iter().map(String::as_str).collect();
        let timeline = run_timeline(
            &TimelineInput {
                git: &git,
                root: repo.path(),
                stage: &stage,
                modules: &[],
                current_files: &current_files,
                current_dependencies: &DependencyReport::default(),
                config: &config,
                registry: LanguageRegistry::builtin(),
                historical_architecture: true,
            },
            &cancel,
        )
        .unwrap();
        assert!(timeline.notes.is_empty(), "{:?}", timeline.notes);
        let snapshots = &timeline.evolution.report.snapshots;
        assert_eq!(snapshots.len(), 2);
        let first = snapshots[0].architecture.as_ref().unwrap();
        let last = snapshots[1].architecture.as_ref().unwrap();
        let modules: Vec<&str> = last.modules.iter().map(|m| m.path.as_str()).collect();
        assert_eq!(modules, vec!["app", "lib"]);
        assert!(first.edges.is_empty());
        assert_eq!(last.edges.len(), 1);
        assert_eq!(
            (last.edges[0].from.as_str(), last.edges[0].to.as_str()),
            ("app", "lib")
        );
        assert!(last.modules.iter().all(|m| m.bytes > 0));
    }

    #[test]
    fn reuses_analyses_of_unchanged_files_between_snapshots() {
        if !git_available() {
            return;
        }
        let repo = GitRepo::new();
        repo.write("lib/util.ts", "export const one = 1;\n");
        repo.write("app/main.ts", "export const main = 1;\n");
        let first = repo.commit("initial", "Ana", "ana@example.test", "2023-01-01T10:00:00Z");
        repo.write(
            "app/main.ts",
            "import { one } from '../lib/util';\nexport const main = one;\n",
        );
        let second = repo.commit(
            "use util",
            "Ana",
            "ana@example.test",
            "2024-01-01T10:00:00Z",
        );
        let git = GitRunner::detect().unwrap();
        let cancel = CancellationToken::new();
        let registry = LanguageRegistry::builtin();
        let tree = |revision: &str| list_tree(&git, repo.path(), revision, &cancel).unwrap();
        let key = |revision: &str, path: &str| -> AnalysisKey {
            let entry = tree(revision).into_iter().find(|e| e.path == path).unwrap();
            (entry.object, "typescript".to_owned())
        };
        let mut analyses = SnapshotAnalyses::new();
        let entries = tree(&first);
        historical_architecture(
            &git,
            repo.path(),
            &first,
            &entries,
            registry,
            &mut analyses,
            None,
            &cancel,
        )
        .unwrap();
        let util = key(&first, "lib/util.ts");
        let old_main = key(&first, "app/main.ts");
        assert_eq!(analyses.len(), 2);
        assert!(analyses.contains_key(&old_main));
        // Mark the unchanged file's analysis: a file analyzed again would lose the mark.
        analyses.get_mut(&util).unwrap().lines.code = 12_345;

        let entries = tree(&second);
        let architecture = historical_architecture(
            &git,
            repo.path(),
            &second,
            &entries,
            registry,
            &mut analyses,
            None,
            &cancel,
        )
        .unwrap();
        assert_eq!(analyses.len(), 2);
        assert_eq!(analyses[&util].lines.code, 12_345);
        assert!(analyses.contains_key(&key(&second, "app/main.ts")));
        assert!(!analyses.contains_key(&old_main));
        assert_eq!(architecture.edges.len(), 1);
    }
}
