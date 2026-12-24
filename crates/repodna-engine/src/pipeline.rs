//! The analysis pipeline: resolves the input, runs every enabled stage, and assembles the
//! artifact.
//!
//! Stages that cannot run are recorded instead of failing the analysis: a missing Git
//! installation makes the Git section unavailable, and a stage the profile does not enable
//! is recorded as skipped. Only invalid configuration, an unusable input, and cancellation
//! stop an analysis.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use repodna_core::cancel::CancellationToken;
use repodna_core::config::{Config, Stage, StageSet, apply_suppressions};
use repodna_core::finding::{Finding, FindingCategory, normalize_findings};
use repodna_core::hash::StableHasher;
use repodna_core::model::SectionStatus;
use repodna_core::model::artifact::RepositoryDna;
use repodna_core::model::identity::RepositoryIdentity;
use repodna_core::model::metadata::{
    AnalysisMetadata, AnalyzerRun, AnalyzerStatus, DataSource, DataSourceKind, InputKind,
    PlatformInfo, PrivacyInfo,
};
use repodna_core::model::project::{CommandCandidate, CommandPurpose, ExecutionResult};
use repodna_core::text::count;
use repodna_core::time::Timestamp;
use repodna_dependencies::DependencyAnalysis;
use repodna_git::url::parse_remote;
use repodna_git::{GitError, GitRunner};
use repodna_parser::{LanguageRegistry, LanguageSpec};
use repodna_project::execute::{ExecutionOptions, execute};
use repodna_quality::findings::hotspot_findings;

use crate::EngineError;
use crate::code::{
    entrypoints, hotspots, run_architecture, run_project, run_quality, run_security,
    with_architecture_input,
};
use crate::deps::{
    EXTERNAL_CONCENTRATION_SHARE, complete_report, dependency_findings,
    run_dependencies_with_cargo_capture,
};
use crate::fingerprint::{fingerprint, metrics};
use crate::history::{GitStage, git_findings, run_git_stage};
use crate::input::{FetchOptions, InputSpec, prepare_input, source_scope};
use crate::insights::build_insights;
use crate::progress::{Progress, ProgressEvent};
use crate::scan::{AnalysisCache, ScanOptions, scan_files};
use crate::structure::{language_report, structure_findings, structure_report};
use crate::timeline::{TimelineInput, run_timeline};

/// Work that runs after the built-in stages while the input is still on disk, such as
/// plugins.
pub trait Extension: Send + Sync {
    /// Name used in warnings, e.g. `plugin licenses`.
    fn name(&self) -> String;

    /// Runs the extension. It may add findings, metrics, and plugin records to `dna`. An error
    /// is recorded as a warning and never fails the analysis.
    fn run(
        &self,
        root: &Path,
        dna: &mut RepositoryDna,
        cancel: &CancellationToken,
    ) -> Result<(), String>;
}

/// Everything needed to run an analysis.
pub struct AnalysisRequest {
    /// What to analyze.
    pub input: InputSpec,
    /// The effective configuration.
    pub config: Config,
    /// Configuration layers that contributed, recorded in the artifact.
    pub config_sources: Vec<String>,
    /// Warnings raised while loading the configuration.
    pub config_warnings: Vec<String>,
    /// How remote inputs are fetched.
    pub fetch: FetchOptions,
    /// Additional language definitions (declarative language plugins).
    pub languages: Vec<LanguageSpec>,
    /// Work that runs after the built-in stages when the plugins stage is enabled.
    pub extensions: Vec<Box<dyn Extension>>,
    /// Cache of per-file analysis results, used when `performance.cache` is enabled.
    pub cache: Option<Arc<dyn AnalysisCache>>,
    /// Receives progress events.
    pub progress: Progress,
    /// Time the analysis is measured against. Defaults to now, or `SOURCE_DATE_EPOCH` when
    /// it is set.
    pub reference_time: Option<Timestamp>,
    /// Record zero durations so that repeated runs over the same input produce identical
    /// artifacts.
    pub reproducible: bool,
}

impl AnalysisRequest {
    /// A request with default options.
    pub fn new(input: InputSpec, config: Config) -> Self {
        Self {
            input,
            config,
            config_sources: vec!["defaults".to_owned()],
            config_warnings: Vec::new(),
            fetch: FetchOptions::default(),
            languages: Vec::new(),
            extensions: Vec::new(),
            cache: None,
            progress: Progress::default(),
            reference_time: None,
            reproducible: false,
        }
    }
}

/// Records stage outcomes and emits progress events.
struct Recorder<'a> {
    progress: &'a Progress,
    reproducible: bool,
    runs: Vec<AnalyzerRun>,
}

impl Recorder<'_> {
    fn begin(&self, stage: Stage) -> Instant {
        self.progress.emit(ProgressEvent::StageStarted(stage));
        Instant::now()
    }

    fn end(
        &mut self,
        stage: Stage,
        started: Instant,
        status: AnalyzerStatus,
        message: Option<String>,
    ) {
        let duration = started.elapsed();
        self.progress.emit(ProgressEvent::StageFinished {
            stage,
            status,
            duration,
        });
        self.push(stage, status, duration, message);
    }

    fn record(&mut self, stage: Stage, status: AnalyzerStatus, message: impl Into<String>) {
        self.push(stage, status, Duration::ZERO, Some(message.into()));
    }

    fn push(
        &mut self,
        stage: Stage,
        status: AnalyzerStatus,
        duration: Duration,
        message: Option<String>,
    ) {
        self.runs.push(AnalyzerRun {
            stage: stage.id().to_owned(),
            label: stage.label().to_owned(),
            status,
            duration_ms: if self.reproducible {
                0
            } else {
                u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
            },
            message,
        });
    }
}

/// Analyzer status for a finished section.
fn status_of(section: SectionStatus) -> AnalyzerStatus {
    match section {
        SectionStatus::Analyzed => AnalyzerStatus::Completed,
        SectionStatus::Partial => AnalyzerStatus::Partial,
        SectionStatus::Skipped | SectionStatus::Unavailable => AnalyzerStatus::Skipped,
    }
}

fn not_enabled(config: &Config) -> String {
    format!(
        "Not enabled by the {} profile or the configuration.",
        config.analysis.profile
    )
}

/// Runs the first detected command of each purpose, in order, until one fails.
fn run_commands(
    root: &Path,
    candidates: &mut [CommandCandidate],
    purposes: &[CommandPurpose],
    options: &ExecutionOptions,
    cancel: &CancellationToken,
) -> Vec<ExecutionResult> {
    let mut results = Vec::new();
    for purpose in purposes {
        let Some(candidate) = candidates.iter_mut().find(|c| c.purpose == *purpose) else {
            continue;
        };
        let result = execute(root, candidate, options, cancel);
        candidate.verified = result.success;
        let stop = !result.success;
        results.push(result);
        if stop {
            break;
        }
    }
    results
}

/// Module membership as `(module id, member paths)`, sorted by module.
fn module_members(paths: &[&str], module_of: &[Option<String>]) -> Vec<(String, Vec<String>)> {
    let mut members: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for (path, module) in paths.iter().zip(module_of) {
        if let Some(module) = module {
            members.entry(module).or_default().push((*path).to_owned());
        }
    }
    members
        .into_iter()
        .map(|(module, paths)| (module.to_owned(), paths))
        .collect()
}

fn keep_project_finding(finding: &Finding, config: &Config) -> bool {
    let analysis = &config.analysis;
    match finding.category {
        FindingCategory::Tests => analysis.include_tests,
        FindingCategory::Build => analysis.include_build,
        FindingCategory::Documentation => analysis.include_docs,
        _ => true,
    }
}

fn privacy(config: &Config, network_used: bool, git_ran: bool, security_ran: bool) -> PrivacyInfo {
    let mut redactions = vec!["Credentials are removed from remote URLs.".to_owned()];
    if security_ran {
        redactions.push(
            "Secret candidates are stored without their values, as keyed fingerprints.".to_owned(),
        );
    }
    if git_ran {
        redactions.push("Contributor e-mail addresses are not stored.".to_owned());
        if config.privacy.anonymize_contributors {
            redactions.push("Contributor names are replaced with pseudonyms.".to_owned());
        }
        if !config.privacy.include_commit_messages {
            redactions.push("Commit messages are omitted.".to_owned());
        }
    }
    PrivacyInfo {
        telemetry: false,
        network_used,
        remote_ai: false,
        preset: repodna_core::config::PrivacyPreset::Local,
        redactions,
    }
}

/// Absolute forms of the input's location, longest first.
fn location_needles(roots: &[&Path]) -> Vec<String> {
    let mut needles: Vec<String> = Vec::new();
    for root in roots {
        let mut candidates = vec![root.to_path_buf()];
        if let Ok(canonical) = root.canonicalize() {
            candidates.push(canonical);
        }
        if let Ok(absolute) = std::path::absolute(root) {
            candidates.push(absolute);
        }
        for candidate in candidates {
            let text = candidate.display().to_string();
            let text = text.trim_end_matches(['/', '\\']).to_owned();
            if candidate.is_absolute() && text.len() > 1 && !needles.contains(&text) {
                needles.push(text);
            }
        }
    }
    needles.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    needles
}

/// Removes the input's local location from free text (notes, warnings, stage messages, and
/// command output), so artifacts never reveal where the repository lives on disk. Paths
/// below the location become relative; the location itself becomes `.`.
fn scrub_locations(dna: &mut RepositoryDna, needles: &[String]) {
    if needles.is_empty() {
        return;
    }
    let scrub = |text: &mut String| {
        for needle in needles {
            if text.contains(needle.as_str()) {
                *text = text
                    .replace(&format!("{needle}/"), "")
                    .replace(&format!("{needle}\\"), "")
                    .replace(needle.as_str(), ".");
            }
        }
    };
    let metadata = &mut dna.analysis_metadata;
    metadata.warnings.iter_mut().for_each(scrub);
    metadata
        .analyzers
        .iter_mut()
        .filter_map(|run| run.message.as_mut())
        .for_each(scrub);
    for notes in [
        &mut dna.structure.notes,
        &mut dna.languages.notes,
        &mut dna.architecture.notes,
        &mut dna.git.notes,
        &mut dna.code_quality.notes,
        &mut dna.dependencies.notes,
        &mut dna.tests.notes,
        &mut dna.builds.notes,
        &mut dna.docs.notes,
        &mut dna.security.notes,
        &mut dna.evolution.notes,
        &mut dna.similarity.notes,
    ] {
        notes.iter_mut().for_each(scrub);
    }
    for execution in dna
        .builds
        .executions
        .iter_mut()
        .chain(dna.tests.executions.iter_mut())
    {
        execution.output_tail.iter_mut().for_each(scrub);
    }
}

use repodna_dependencies::ManifestDeclaration;

#[derive(Debug)]
pub enum CargoDeclarationCapture {
    NotAnalyzed,
    InputLimitExceeded,
    Captured(Vec<ManifestDeclaration>),
}

/// Why a local graph observation could not be compared.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraphColdReason {
    /// The architecture stage did not execute.
    NotAnalyzed,
    /// This request is remote, imported, or uses external analyzers or cache results.
    ExternalInputs,
    /// Share/Public mode does not allow retaining local graph observations.
    NonLocalPrivacy,
    /// Discovery, source bytes, dependency parsing, or graph edges were incomplete.
    IncompleteInputs,
    /// The observation exceeded its independent work budget.
    ObservationBudget,
    /// Effective configuration could not be encoded losslessly.
    ConfigurationEncoding,
}

/// In-process architecture input identity. Not serialized or exported in a report.
#[derive(Clone, PartialEq, Eq)]
pub struct GraphInputIdentity(String);

impl std::fmt::Debug for GraphInputIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("GraphInputIdentity(<local-only>)")
    }
}

/// Evidence from a completed run, not a cached graph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GraphInputObservation {
    /// No comparison is justified.
    Cold(GraphColdReason),
    /// The bounded set of observed inputs was fingerprinted.
    Complete(GraphInputIdentity),
}

impl GraphInputObservation {
    /// Compares two complete, live captures. Does not authorize graph reuse.
    pub fn same_observed_inputs(&self, other: &Self) -> bool {
        matches!((self, other), (Self::Complete(left), Self::Complete(right)) if left == right)
    }
}

fn observe_graph_inputs(
    request: &AnalysisRequest,
    root: &std::path::Path,
    scan: &crate::scan::ScanResult,
    dependencies: &DependencyAnalysis,
    input: &repodna_architecture::ArchitectureInput<'_>,
    cancel: &CancellationToken,
) -> Result<GraphInputObservation, repodna_core::cancel::Cancelled> {
    use GraphColdReason as Reason;
    let cold = |reason| Ok(GraphInputObservation::Cold(reason));
    let stages = request.config.effective_stages();
    if request.config.report.privacy != repodna_core::config::PrivacyPreset::Local {
        return cold(Reason::NonLocalPrivacy);
    }
    if !matches!(&request.input, InputSpec::Directory(_))
        || !request.languages.is_empty()
        || !request.extensions.is_empty()
        || !request.config_warnings.is_empty()
        || (request.cache.is_some() && request.config.performance.cache)
        || !stages.contains(Stage::Parsing)
        || !root.is_absolute()
    {
        return cold(Reason::ExternalInputs);
    }
    if scan.truncated
        || scan.tokens_truncated
        || !scan.errors.is_empty()
        || scan.symlinks != 0
        || dependencies
            .report
            .manifests
            .iter()
            .any(|entry| entry.status != repodna_core::model::dependencies::ParseStatus::Parsed)
    {
        return cold(Reason::IncompleteInputs);
    }
    if scan.files.len() > 100_000
        || scan.ignore_patterns.len() > 8_192
        || scan.attribute_files.len() > 8_192
    {
        return cold(Reason::ObservationBudget);
    }

    let Ok(config) = request.config.to_toml() else {
        return cold(Reason::ConfigurationEncoding);
    };
    // Avoid lossy Unicode conversion of the local root. Nothing here is serialized.
    let Some(root) = root.to_str() else {
        return cold(Reason::ExternalInputs);
    };
    let mut digest = StableHasher::new();
    digest
        .str_field("repodna-live-graph-observation-v1")
        .str_field(env!("CARGO_PKG_VERSION"))
        .str_field(repodna_core::model::metadata::SCHEMA_VERSION)
        .str_field(&repodna_parser::ANALYZER_VERSION.to_string())
        .str_field(std::env::consts::OS)
        .str_field(std::env::consts::ARCH)
        .str_field(root)
        .str_field(&config);
    digest
        .str_field("prepared-files")
        .field(&(input.files.len() as u64).to_le_bytes())
        .str_field("prepared-packages")
        .field(&(input.packages.len() as u64).to_le_bytes())
        .str_field("prepared-entries")
        .field(&(input.declared_entrypoints.len() as u64).to_le_bytes())
        .str_field("prepared-dependencies")
        .field(&(input.declared_dependencies.len() as u64).to_le_bytes())
        .str_field("prepared-edge-limit")
        .field(&(input.max_file_edges as u64).to_le_bytes());
    for stage in stages.iter() {
        digest.str_field("stage").str_field(stage.id());
    }
    for pattern in &scan.ignore_patterns {
        cancel.check()?;
        if pattern.len() > 16_384 {
            return cold(Reason::ObservationBudget);
        }
        digest.str_field("ignore").str_field(pattern);
    }
    for attribute in &scan.attribute_files {
        cancel.check()?;
        if attribute.len() > 16_384 {
            return cold(Reason::ObservationBudget);
        }
        digest.str_field("attributes").str_field(attribute);
    }
    let mut previous = None;
    for file in &scan.files {
        cancel.check()?;
        let record = &file.record;
        let path = record.path.as_str();
        let Some(bytes) = &file.sha256 else {
            return cold(Reason::IncompleteInputs);
        };
        if record.skipped.is_some() || previous.is_some_and(|p| p >= path) {
            return cold(Reason::IncompleteInputs);
        }
        if path.is_empty() || path.len() > 16_384 {
            return cold(Reason::ObservationBudget);
        }
        previous = Some(path);
        digest
            .str_field("file")
            .str_field(path)
            .field(bytes)
            .field(&record.bytes.to_le_bytes())
            .str_field(&format!("{:?}", record.category))
            .str_field(record.language.as_deref().unwrap_or(""))
            .field(&record.code_lines().to_le_bytes())
            .field(&[
                record.binary.into(),
                record.generated.into(),
                record.vendored.into(),
            ]);
        if let Some(mode) = file.mode {
            digest.field(&mode.to_le_bytes());
        } else {
            digest.field(&[]);
        }
    }
    cancel.check()?;
    Ok(GraphInputObservation::Complete(GraphInputIdentity(
        digest.finish_hex(),
    )))
}

fn qualified_graph_observation(
    observed: GraphInputObservation,
    report: &repodna_core::model::architecture::ArchitectureReport,
) -> GraphInputObservation {
    if matches!(&observed, GraphInputObservation::Complete(_))
        && (report.status != SectionStatus::Analyzed || report.file_edges_truncated)
    {
        GraphInputObservation::Cold(GraphColdReason::IncompleteInputs)
    } else {
        observed
    }
}

#[cfg(test)]
#[test]
fn graph_observation_never_promotes_truncated_or_partial_architecture() {
    use repodna_core::model::architecture::ArchitectureReport;
    let candidate = GraphInputObservation::Complete(GraphInputIdentity("fixture".into()));
    let mut report = ArchitectureReport {
        status: SectionStatus::Analyzed,
        ..ArchitectureReport::default()
    };
    assert_eq!(
        qualified_graph_observation(candidate.clone(), &report),
        candidate
    );
    report.file_edges_truncated = true;
    assert!(matches!(
        qualified_graph_observation(candidate.clone(), &report),
        GraphInputObservation::Cold(GraphColdReason::IncompleteInputs)
    ));
    report.file_edges_truncated = false;
    report.status = SectionStatus::Partial;
    assert!(matches!(
        qualified_graph_observation(candidate, &report),
        GraphInputObservation::Cold(GraphColdReason::IncompleteInputs)
    ));
    let existing = GraphInputObservation::Cold(GraphColdReason::ObservationBudget);
    assert_eq!(
        qualified_graph_observation(existing.clone(), &report),
        existing
    );
}

#[cfg(test)]
#[test]
fn graph_capture_requires_complete_live_inputs_and_binds_configuration_and_source() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("main.rs");
    std::fs::write(&path, "fn main() {}\n").unwrap();
    let config = Config::default();
    let mut request = AnalysisRequest::new(InputSpec::Directory(dir.path().to_path_buf()), config);
    request.config.analysis.profile = repodna_core::config::AnalysisProfile::ArchitectureOnly;
    let cancel = CancellationToken::new();
    let capture = |request: &AnalysisRequest| {
        analyze_with_graph_input_capture(request, &cancel)
            .unwrap()
            .1
    };
    let first = capture(&request);
    assert!(first.same_observed_inputs(&capture(&request)));
    request.config.analysis.max_file_edges += 1;
    let changed_configuration = capture(&request);
    assert!(matches!(
        &changed_configuration,
        GraphInputObservation::Complete(_)
    ));
    assert!(!first.same_observed_inputs(&changed_configuration));
    request.config.analysis.max_file_edges -= 1;
    std::fs::write(&path, "fn main() { }\n").unwrap();
    let changed_source = capture(&request);
    assert!(matches!(
        &changed_source,
        GraphInputObservation::Complete(_)
    ));
    assert!(!first.same_observed_inputs(&changed_source));
    for preset in [
        repodna_core::config::PrivacyPreset::Share,
        repodna_core::config::PrivacyPreset::Public,
    ] {
        request.config.report.privacy = preset;
        let (dna, observation) = analyze_with_graph_input_capture(&request, &cancel).unwrap();
        assert_eq!(dna.architecture.status, SectionStatus::Analyzed);
        assert!(matches!(
            observation,
            GraphInputObservation::Cold(GraphColdReason::NonLocalPrivacy)
        ));
    }
    request.config.report.privacy = repodna_core::config::PrivacyPreset::Local;
    request.config.analysis.max_file_bytes = 1;
    assert!(matches!(
        capture(&request),
        GraphInputObservation::Cold(GraphColdReason::IncompleteInputs)
    ));
}
/// Runs a full analysis and separately captures local architecture input evidence.
/// The normal graph is always built; this is not a cache or a freshness proof.
///
/// # Errors
/// Propagates the normal analysis or cancellation error.
pub fn analyze_with_graph_input_capture(
    request: &AnalysisRequest,
    cancel: &CancellationToken,
) -> Result<(RepositoryDna, GraphInputObservation), EngineError> {
    let mut observation = GraphInputObservation::Cold(GraphColdReason::NotAnalyzed);
    let dna = analyze_inner(request, cancel, None, Some(&mut observation), None, None)?;
    Ok((dna, observation))
}

/// Additional transient observations for a single local analysis.
#[derive(Debug)]
pub struct LocalArchitectureCapture {
    pub cargo: CargoDeclarationCapture,
    pub npm: repodna_dependencies::ObservedPairs,
}

pub fn analyze_with_local_architecture_capture(
    request: &AnalysisRequest,
    cancel: &CancellationToken,
) -> Result<(RepositoryDna, LocalArchitectureCapture), EngineError> {
    let mut cargo = CargoDeclarationCapture::NotAnalyzed;
    let mut npm = repodna_dependencies::ObservedPairs::Unavailable;
    let dna = analyze_inner(
        request,
        cancel,
        Some(&mut cargo),
        None,
        Some(&mut npm),
        None,
    )?;
    Ok((dna, LocalArchitectureCapture { cargo, npm }))
}

// pipeline.rs imports; ref_replay exports only the opaque types/functions required by engine.
use repodna_architecture::reference_replay::{
    CompletedReferenceMemo, ReferenceNamespace, ReferenceRun,
};

/// Opt-in local, in-process reference-resolution session. No disk/cache configuration.
#[derive(Default)]
pub struct LocalArchitectureReferenceSession {
    last: Option<CompletedReferenceMemo>,
}

/// Runs full analysis. Only the bounded file-reference lookup substage may use this session.
///
/// # Errors
/// Returns ordinary analysis/cancellation errors; failed calls leave the prior session intact.
pub fn analyze_with_local_reference_session(
    request: &AnalysisRequest,
    cancel: &CancellationToken,
    session: &mut LocalArchitectureReferenceSession,
) -> Result<RepositoryDna, EngineError> {
    let mut pending = None;
    let replay = PipelineReferenceReplay {
        previous: session.last.as_ref(),
        pending: &mut pending,
    };
    let dna = analyze_inner(request, cancel, None, None, None, Some(replay))?;
    // This final cancellation read is the publication linearization point.
    // Cancellation observed through this point prevents any change. A later cancellation
    // does not retroactively fail an already completed synchronous run.
    cancel.check()?;
    if let Some(completed) = pending {
        session.last = Some(completed);
    }
    Ok(dna)
}

struct PipelineReferenceReplay<'a> {
    previous: Option<&'a CompletedReferenceMemo>,
    pending: &'a mut Option<CompletedReferenceMemo>,
}

fn run_reference_session_architecture(
    request: &AnalysisRequest,
    root: &std::path::Path,
    scan: &crate::scan::ScanResult,
    dependencies: &DependencyAnalysis,
    cancel: &CancellationToken,
    replay: PipelineReferenceReplay<'_>,
) -> Result<repodna_architecture::ArchitectureOutput, repodna_core::cancel::Cancelled> {
    with_architecture_input(scan, dependencies, &request.config, |input| {
        let observed = observe_graph_inputs(request, root, scan, dependencies, input, cancel)?;
        if !matches!(&observed, GraphInputObservation::Complete(_)) {
            return repodna_architecture::analyze(input, cancel);
        }
        let Some(namespace) = reference_replay_namespace(request, root, input, cancel)? else {
            return repodna_architecture::analyze(input, cancel);
        };
        let mut run = ReferenceRun::start(namespace, replay.previous);
        let source_digest = |index: usize| scan.files.get(index).and_then(|file| file.sha256);
        let output = repodna_architecture::analysis::analyze_with_cross_run_reference_memo(
            input,
            cancel,
            &mut run,
            &source_digest,
        )?;
        cancel.check()?;
        if matches!(
            qualified_graph_observation(observed, &output.report),
            GraphInputObservation::Complete(_)
        ) {
            *replay.pending = Some(run.into_complete());
        }
        Ok(output)
    })
}

// Call only on the existing complete, local, fresh-input branch before graph analysis.
// Does not use a recorded artifact or a cache to obtain any inputs.
fn reference_replay_namespace(
    request: &AnalysisRequest,
    root: &std::path::Path,
    input: &repodna_architecture::ArchitectureInput<'_>,
    cancel: &CancellationToken,
) -> Result<Option<ReferenceNamespace>, repodna_core::cancel::Cancelled> {
    const MAX_FILES: usize = 32_768;
    const MAX_PATH_BYTES: usize = 4 * 1024 * 1024;
    if input.files.len() > MAX_FILES {
        return Ok(None);
    }
    let Ok(config) = request.config.to_toml() else {
        return Ok(None);
    };
    let mut hash = StableHasher::new();
    hash.str_field("repodna-file-reference-resolver-v1")
        .str_field(env!("CARGO_PKG_VERSION"))
        .str_field(repodna_core::model::metadata::SCHEMA_VERSION)
        .field(root.as_os_str().as_encoded_bytes())
        .str_field(&config)
        .str_field(std::env::consts::OS)
        .str_field(std::env::consts::ARCH);
    let mut budget = MAX_PATH_BYTES;
    let mut previous = None;
    for file in input.files {
        cancel.check()?;
        let Some(remaining) = budget.checked_sub(file.path.len()) else {
            return Ok(None);
        };
        if file.path.is_empty() || previous.is_some_and(|old| old >= file.path) {
            return Ok(None);
        }
        previous = Some(file.path);
        budget = remaining;
        hash.str_field(file.path);
    }
    Ok(hash
        .finish_hex()
        .as_bytes()
        .try_into()
        .ok()
        .map(ReferenceNamespace))
}
#[cfg(test)]
#[test]
fn local_reference_session_matches_cold_graph_before_and_after_changes() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    let source = base.join("app.py");
    std::fs::write(&source, "path = './assets/data.json'\n").unwrap();
    std::fs::create_dir(base.join("assets")).unwrap();
    let target = base.join("assets/data.json");
    std::fs::write(&target, "{}").unwrap();
    let mut request =
        AnalysisRequest::new(InputSpec::Directory(base.to_path_buf()), Config::default());
    request.config.analysis.profile = repodna_core::config::AnalysisProfile::ArchitectureOnly;
    let mut session = LocalArchitectureReferenceSession::default();
    let cancel = CancellationToken::new();
    let cold = analyze(&request, &cancel).unwrap();
    let initial = analyze_with_local_reference_session(&request, &cancel, &mut session).unwrap();
    assert!(session.last.is_some(), "fixture must exercise publication");
    assert_eq!(initial.architecture, cold.architecture);
    let warm = analyze_with_local_reference_session(&request, &cancel, &mut session).unwrap();
    assert_eq!(warm.architecture, cold.architecture);

    std::fs::remove_file(&target).unwrap();
    let expected = analyze(&request, &cancel).unwrap();
    let changed = analyze_with_local_reference_session(&request, &cancel, &mut session).unwrap();
    assert_eq!(changed.architecture, expected.architecture);
    assert_ne!(
        changed.architecture.file_edges,
        initial.architecture.file_edges
    );

    let already_cancelled = CancellationToken::new();
    already_cancelled.cancel();
    assert!(
        analyze_with_local_reference_session(&request, &already_cancelled, &mut session).is_err()
    );
    assert!(session.last.is_some());
    assert_eq!(
        analyze_with_local_reference_session(&request, &cancel, &mut session)
            .unwrap()
            .architecture,
        expected.architecture,
    );
}

pub fn analyze_with_cargo_capture(
    request: &AnalysisRequest,
    cancel: &CancellationToken,
) -> Result<(RepositoryDna, CargoDeclarationCapture), EngineError> {
    let mut capture = CargoDeclarationCapture::NotAnalyzed;
    let dna = analyze_inner(request, cancel, Some(&mut capture), None, None, None)?;
    Ok((dna, capture))
}

/// Runs an analysis and returns the artifact.
///
/// # Errors
///
/// Returns an error when the configuration is invalid, the input cannot be prepared (it
/// does not exist, cannot be cloned, or cannot be extracted), discovery fails, or the
/// analysis is cancelled. Failures of individual stages are recorded in the artifact.
pub fn analyze(
    request: &AnalysisRequest,
    cancel: &CancellationToken,
) -> Result<RepositoryDna, EngineError> {
    analyze_inner(request, cancel, None, None, None, None)
}

fn analyze_inner(
    request: &AnalysisRequest,
    cancel: &CancellationToken,
    mut capture: Option<&mut CargoDeclarationCapture>,
    observation: Option<&mut GraphInputObservation>,
    npm_capture: Option<&mut repodna_dependencies::ObservedPairs>,
    replay: Option<PipelineReferenceReplay<'_>>,
) -> Result<RepositoryDna, EngineError> {
    let started = Instant::now();
    let config = &request.config;
    let problems = config.validate();
    if !problems.is_empty() {
        return Err(EngineError::Config(problems.join("; ")));
    }
    let now = request
        .reference_time
        .unwrap_or_else(Timestamp::now_or_source_date_epoch);
    let stages: StageSet = config.effective_stages();
    let extended;
    let registry: &LanguageRegistry = if request.languages.is_empty() {
        LanguageRegistry::builtin()
    } else {
        extended = LanguageRegistry::builtin_with(request.languages.clone());
        &extended
    };
    let mut recorder = Recorder {
        progress: &request.progress,
        reproducible: request.reproducible,
        runs: Vec::new(),
    };
    let mut warnings: Vec<String> = request.config_warnings.clone();

    // Git is needed for history and to clone URLs.
    let wants_git = stages.contains(Stage::Git) || matches!(request.input, InputSpec::Url(_));
    let detected_git = wants_git.then(GitRunner::detect);
    let git = detected_git
        .as_ref()
        .and_then(|result| result.as_ref().ok());
    let prepared = prepare_input(&request.input, git, request.fetch.clone(), cancel)?;
    warnings.extend(prepared.notes.iter().cloned());
    let root = prepared.root.as_path();

    // Discovery and the file pass (parsing, tokenizing, and security scanning per file).
    let begun = recorder.begin(Stage::Discovery);
    let mut scan = scan_files(
        root,
        &ScanOptions {
            config,
            stages,
            registry,
            progress: &request.progress,
            cache: request
                .cache
                .as_deref()
                .filter(|_| config.performance.cache),
        },
        cancel,
    )?;
    let discovery_status = if scan.truncated || !scan.errors.is_empty() {
        AnalyzerStatus::Partial
    } else {
        AnalyzerStatus::Completed
    };
    let mut message = count(scan.files.len() as u64, "file", "files");
    if scan.cache_hits > 0 {
        message.push_str(&format!(
            "; {} reused from the cache",
            count(scan.cache_hits, "analysis", "analyses")
        ));
    }
    recorder.end(Stage::Discovery, begun, discovery_status, Some(message));
    if !scan.errors.is_empty() {
        warnings.push(format!(
            "{} paths could not be read during discovery; see the structure notes.",
            scan.errors.len()
        ));
    }
    if stages.contains(Stage::Parsing) {
        let (status, message) = if scan.tokens_truncated {
            (
                AnalyzerStatus::Partial,
                "Parsed during the file pass. The token budget was reached, so duplication and similarity cover only part of the code.",
            )
        } else {
            (
                AnalyzerStatus::Completed,
                "Parsed during the file pass; its time is included in discovery.",
            )
        };
        recorder.record(Stage::Parsing, status, message);
    } else {
        recorder.record(Stage::Parsing, AnalyzerStatus::Skipped, not_enabled(config));
    }

    let mut dna = RepositoryDna::new(RepositoryIdentity::default(), AnalysisMetadata::default());
    dna.structure = structure_report(
        &scan,
        usize::try_from(config.analysis.max_symbols).unwrap_or(usize::MAX),
    );
    dna.languages = language_report(&scan, registry);
    let mut findings: Vec<Finding> = structure_findings(&dna.structure, &config.thresholds);
    let current_files: BTreeSet<String> = scan
        .files
        .iter()
        .map(|file| file.record.path.clone())
        .collect();

    // Git history.
    let mut git_stage: Option<GitStage> = None;
    if stages.contains(Stage::Git) {
        match (&detected_git, &prepared.git_root) {
            (Some(Ok(runner)), Some(git_root)) => {
                let begun = recorder.begin(Stage::Git);
                match run_git_stage(runner, git_root, &current_files, config, now, cancel) {
                    Ok(stage) => {
                        let message = count(stage.report.commit_count, "commit", "commits");
                        recorder.end(Stage::Git, begun, AnalyzerStatus::Completed, Some(message));
                        git_stage = Some(stage);
                    }
                    Err(GitError::Cancelled) => return Err(EngineError::Cancelled),
                    Err(error) => {
                        let message = format!("Git history could not be read: {error}");
                        dna.git.status = SectionStatus::Unavailable;
                        dna.git.notes.push(message.clone());
                        warnings.push(message.clone());
                        recorder.end(Stage::Git, begun, AnalyzerStatus::Failed, Some(message));
                    }
                }
            }
            (Some(Err(error)), _) => {
                let mut message = error.to_string();
                if let Some(hint) = error.hint() {
                    message = format!("{message}. {hint}");
                }
                dna.git.status = SectionStatus::Unavailable;
                dna.git.notes.push(message.clone());
                warnings.push(message.clone());
                recorder.record(Stage::Git, AnalyzerStatus::Skipped, message);
            }
            _ => {
                let message =
                    "The input is not the root of a Git repository, so history was not analyzed.";
                dna.git.status = SectionStatus::Unavailable;
                dna.git.notes.push(message.to_owned());
                recorder.record(Stage::Git, AnalyzerStatus::Skipped, message);
            }
        }
    } else {
        recorder.record(Stage::Git, AnalyzerStatus::Skipped, not_enabled(config));
    }

    if let Some(npm) = npm_capture {
        if matches!(&request.input, InputSpec::Directory(_)) {
            *npm = repodna_dependencies::observe_same_scan_npm_pairs(&scan.contents);
        }
    }

    // Manifests and lockfiles; they also feed architecture and project detection.
    let dependencies = if stages.contains(Stage::Dependencies) {
        let begun = recorder.begin(Stage::Dependencies);
        let dependencies =
            run_dependencies_with_cargo_capture(&scan.contents, capture.as_deref_mut());
        let message = count(
            dependencies.report.manifests.len() as u64,
            "manifest or lockfile",
            "manifests and lockfiles",
        );
        recorder.end(
            Stage::Dependencies,
            begun,
            status_of(dependencies.report.status),
            Some(message),
        );
        dependencies
    } else {
        recorder.record(
            Stage::Dependencies,
            AnalyzerStatus::Skipped,
            not_enabled(config),
        );
        if stages.contains(Stage::Architecture) || stages.contains(Stage::Project) {
            run_dependencies_with_cargo_capture(&scan.contents, capture.as_deref_mut())
        } else {
            DependencyAnalysis::default()
        }
    };
    cancel.check()?;

    // Architecture.
    let architecture = if stages.contains(Stage::Architecture) {
        let begun = recorder.begin(Stage::Architecture);
        let output = if let Some(replay) = replay {
            run_reference_session_architecture(request, root, &scan, &dependencies, cancel, replay)?
        } else if let Some(observation) = observation {
            with_architecture_input(&scan, &dependencies, config, |input| {
                let observed =
                    observe_graph_inputs(request, root, &scan, &dependencies, input, cancel)?;
                let output = if matches!(&observed, GraphInputObservation::Complete(_)) {
                    repodna_architecture::analyze_with_local_reference_memo(input, cancel)?
                } else {
                    repodna_architecture::analyze(input, cancel)?
                };
                cancel.check()?;
                *observation = qualified_graph_observation(observed, &output.report);
                Ok::<_, repodna_core::cancel::Cancelled>(output)
            })?
        } else {
            run_architecture(&scan, &dependencies, config, cancel)?
        };
        let message = format!(
            "{}, {}",
            count(output.report.modules.len() as u64, "module", "modules"),
            count(
                output.report.resolved_imports,
                "resolved import",
                "resolved imports"
            )
        );
        recorder.end(
            Stage::Architecture,
            begun,
            status_of(output.report.status),
            Some(message),
        );
        Some(output)
    } else {
        recorder.record(
            Stage::Architecture,
            AnalyzerStatus::Skipped,
            not_enabled(config),
        );
        None
    };
    match &architecture {
        Some(output) => {
            findings.extend(output.findings.iter().cloned());
            for (record, module) in dna.structure.files.iter_mut().zip(&output.module_of) {
                record.module.clone_from(module);
            }
            dna.structure.entrypoints = output.entrypoints.clone();
            dna.languages.interactions = output.interactions.clone();
        }
        None => dna.structure.entrypoints = entrypoints(&scan, &dependencies),
    }

    // Quality, duplication, and similarity.
    if stages.contains(Stage::Quality) {
        let begun = recorder.begin(Stage::Quality);
        let output = run_quality(
            &scan,
            architecture.as_ref(),
            git_stage.as_ref().map(|stage| &stage.report),
            config,
            stages,
            cancel,
        )?;
        recorder.end(Stage::Quality, begun, status_of(output.report.status), None);
        for (stage, status) in [
            (Stage::Duplication, output.report.duplication.status),
            (Stage::Similarity, output.similarity.status),
        ] {
            if stages.contains(stage) {
                recorder.record(
                    stage,
                    status_of(status),
                    "Runs within the quality stage; its time is included there.",
                );
            } else {
                recorder.record(stage, AnalyzerStatus::Skipped, not_enabled(config));
            }
        }
        dna.code_quality = output.report;
        dna.similarity = output.similarity;
        findings.extend(output.findings);
    } else {
        for stage in [Stage::Quality, Stage::Duplication, Stage::Similarity] {
            recorder.record(stage, AnalyzerStatus::Skipped, not_enabled(config));
        }
    }

    // Hotspots and history findings.
    if let Some(stage) = git_stage.as_mut() {
        let (ranked, candidates) = hotspots(&scan, &stage.report, architecture.as_ref(), config);
        findings.extend(hotspot_findings(&ranked, candidates));
        stage.report.hot_spots = ranked;
        findings.extend(git_findings(&stage.report, &config.thresholds));
    }

    // Tests, build, CI, environment, and documentation.
    if stages.contains(Stage::Project) {
        let begun = recorder.begin(Stage::Project);
        let mut output = run_project(&scan, &dependencies);
        let execution = &config.execution;
        let options = ExecutionOptions {
            timeout: Duration::from_secs(execution.timeout_seconds),
            max_output_lines: usize::try_from(execution.max_output_lines).unwrap_or(usize::MAX),
        };
        if execution.allow_build_commands {
            output.builds.executions = run_commands(
                root,
                &mut output.builds.commands,
                &[CommandPurpose::Install, CommandPurpose::Build],
                &options,
                cancel,
            );
        }
        if execution.allow_test_commands {
            output.tests.executions = run_commands(
                root,
                &mut output.tests.commands,
                &[CommandPurpose::Test],
                &options,
                cancel,
            );
        }
        cancel.check()?;
        let analysis = &config.analysis;
        if analysis.include_tests {
            dna.tests = output.tests;
        }
        if analysis.include_build {
            dna.builds = output.builds;
        }
        if analysis.include_docs {
            dna.docs = output.docs;
        }
        findings.extend(
            output
                .findings
                .into_iter()
                .filter(|finding| keep_project_finding(finding, config)),
        );
        recorder.end(Stage::Project, begun, AnalyzerStatus::Completed, None);
    } else {
        recorder.record(Stage::Project, AnalyzerStatus::Skipped, not_enabled(config));
    }

    // Security.
    let security_ran = stages.contains(Stage::Security);
    if security_ran {
        let begun = recorder.begin(Stage::Security);
        let (report, security) = run_security(&mut scan);
        let message = format!(
            "{}, {}",
            count(
                report.secrets.len() as u64,
                "secret candidate",
                "secret candidates"
            ),
            count(
                report.patterns.len() as u64,
                "pattern candidate",
                "pattern candidates"
            )
        );
        recorder.end(
            Stage::Security,
            begun,
            status_of(report.status),
            Some(message),
        );
        dna.security = report;
        findings.extend(security);
    } else {
        recorder.record(
            Stage::Security,
            AnalyzerStatus::Skipped,
            not_enabled(config),
        );
    }

    // Dependencies completed with import concentration and manifest history.
    if stages.contains(Stage::Dependencies) {
        let mut report = dependencies.report.clone();
        let externals = architecture
            .as_ref()
            .map_or(&[][..], |output| &output.report.external[..]);
        let (history, latest) = git_stage.as_ref().map_or((&[][..], None), |stage| {
            (
                &stage.report.file_history[..],
                stage
                    .report
                    .last_commit
                    .as_ref()
                    .map(|commit| commit.timestamp),
            )
        });
        complete_report(
            &mut report,
            externals,
            history,
            latest,
            config.thresholds.stale_manifest_days,
        );
        findings.extend(dependency_findings(&report, EXTERNAL_CONCENTRATION_SHARE));
        dna.dependencies = report;
    }

    // Evolution and the Time Machine.
    let mut recent = None;
    let historical = stages.contains(Stage::HistoricalArchitecture);
    let mut historical_recorded = false;
    match (&git_stage, git, stages.contains(Stage::Evolution)) {
        (Some(stage), Some(runner), true) => {
            let begun = recorder.begin(Stage::Evolution);
            let paths: Vec<&str> = scan
                .files
                .iter()
                .map(|file| file.record.path.as_str())
                .collect();
            let modules = architecture
                .as_ref()
                .map(|output| module_members(&paths, &output.module_of))
                .unwrap_or_default();
            let current: HashSet<&str> = paths.iter().copied().collect();
            let timeline = run_timeline(
                &TimelineInput {
                    git: runner,
                    root: prepared.git_root.as_deref().unwrap_or(root),
                    stage,
                    modules: &modules,
                    current_files: &current,
                    current_dependencies: &dna.dependencies,
                    config,
                    registry,
                    historical_architecture: historical,
                },
                cancel,
            );
            match timeline {
                Ok(timeline) => {
                    let status = if timeline.notes.is_empty() {
                        status_of(timeline.evolution.report.status)
                    } else {
                        AnalyzerStatus::Partial
                    };
                    let message = format!(
                        "{}, {}",
                        count(
                            timeline.evolution.report.snapshots.len() as u64,
                            "snapshot",
                            "snapshots"
                        ),
                        count(
                            timeline.evolution.report.events.len() as u64,
                            "event",
                            "events"
                        )
                    );
                    recorder.end(Stage::Evolution, begun, status, Some(message));
                    if historical {
                        recorder.record(
                            Stage::HistoricalArchitecture,
                            status,
                            "Runs within the evolution stage; its time is included there.",
                        );
                        historical_recorded = true;
                    }
                    dna.evolution = timeline.evolution.report;
                    dna.evolution.notes.extend(timeline.notes);
                    findings.extend(timeline.evolution.findings);
                    recent = timeline.recent;
                }
                Err(GitError::Cancelled) => return Err(EngineError::Cancelled),
                Err(error) => {
                    let message = format!("Evolution could not be reconstructed: {error}");
                    dna.evolution.status = SectionStatus::Unavailable;
                    dna.evolution.notes.push(message.clone());
                    warnings.push(message.clone());
                    recorder.end(
                        Stage::Evolution,
                        begun,
                        AnalyzerStatus::Failed,
                        Some(message),
                    );
                }
            }
        }
        (_, _, true) => {
            let message = "Git history is not available, so evolution was not reconstructed.";
            dna.evolution.status = SectionStatus::Unavailable;
            dna.evolution.notes.push(message.to_owned());
            recorder.record(Stage::Evolution, AnalyzerStatus::Skipped, message);
        }
        (_, _, false) => recorder.record(
            Stage::Evolution,
            AnalyzerStatus::Skipped,
            not_enabled(config),
        ),
    }
    if !historical_recorded {
        let message = if historical {
            "Evolution did not run, so no historical snapshots were sampled.".to_owned()
        } else {
            not_enabled(config)
        };
        recorder.record(
            Stage::HistoricalArchitecture,
            AnalyzerStatus::Skipped,
            message,
        );
    }
    let git_ran = git_stage.is_some();
    let git_version = git.map(|runner| runner.version().to_owned());
    let remotes = git_stage
        .as_ref()
        .map(|stage| stage.remotes.clone())
        .unwrap_or_default();
    let (revision, dirty) = git_stage.as_ref().map_or((None, None), |stage| {
        (stage.state.head.clone(), stage.state.dirty)
    });
    let revision = revision.or_else(|| prepared.verified_revision.clone());
    if let Some(stage) = git_stage {
        dna.git = stage.report;
    }
    if let Some(output) = architecture {
        dna.architecture = output.report;
    }
    findings.extend(repodna_quality::debt::debt_findings(
        &dna.structure,
        &dna.code_quality,
        &dna.git,
        &dna.architecture,
        &config.thresholds,
        cancel,
    )?);
    dna.findings = findings;

    // Plugins and other extensions.
    if stages.contains(Stage::Plugins) && !request.extensions.is_empty() {
        let begun = recorder.begin(Stage::Plugins);
        let mut failures = Vec::new();
        for extension in &request.extensions {
            cancel.check()?;
            if let Err(error) = extension.run(root, &mut dna, cancel) {
                failures.push(format!("{}: {error}", extension.name()));
            }
        }
        cancel.check()?;
        let status = if failures.is_empty() {
            AnalyzerStatus::Completed
        } else {
            AnalyzerStatus::Partial
        };
        warnings.extend(failures.iter().cloned());
        let message = (!failures.is_empty()).then(|| failures.join("; "));
        recorder.end(Stage::Plugins, begun, status, message);
    } else {
        recorder.record(Stage::Plugins, AnalyzerStatus::Skipped, not_enabled(config));
    }

    // Suppressions, ordering, fingerprint, metrics, and insights.
    let suppressed = apply_suppressions(&mut dna.findings, &config.suppressions);
    normalize_findings(&mut dna.findings);
    dna.fingerprint = fingerprint(&dna);
    dna.metrics = metrics(&dna, &dna.fingerprint);
    if stages.contains(Stage::Insights) {
        let begun = recorder.begin(Stage::Insights);
        dna.insights = build_insights(&dna, recent);
        recorder.end(Stage::Insights, begun, AnalyzerStatus::Completed, None);
    } else {
        recorder.record(
            Stage::Insights,
            AnalyzerStatus::Skipped,
            not_enabled(config),
        );
    }

    // Identity and metadata.
    let origin = remotes
        .iter()
        .find(|remote| remote.name == "origin")
        .or_else(|| remotes.first())
        .map(|remote| parse_remote(&remote.url));
    dna.identity = RepositoryIdentity {
        name: origin
            .as_ref()
            .and_then(|remote| remote.name.clone())
            .unwrap_or_else(|| prepared.name.clone()),
        owner: origin.as_ref().and_then(|remote| remote.owner.clone()),
        remotes,
        default_branch: dna.git.default_branch.clone(),
        revision: revision.clone(),
        license: dna.docs.license.clone(),
        primary_languages: dna.languages.primary.clone(),
        description: dna.docs.description.clone(),
        is_git_repository: prepared.git_root.is_some() || root.join(".git").exists(),
        size_class: dna.structure.size_class,
    };
    let mut data_sources = vec![DataSource {
        kind: DataSourceKind::LocalFiles,
        name: "file system".to_owned(),
        detail: format!(
            "{} discovered",
            count(dna.structure.total_files, "file", "files")
        ),
        accessed_at: now,
    }];
    if prepared.info.kind == InputKind::GitUrl {
        data_sources.push(DataSource {
            kind: DataSourceKind::RemoteClone,
            name: "git clone".to_owned(),
            detail: prepared.info.display.clone(),
            accessed_at: now,
        });
    }
    if git_ran {
        data_sources.push(DataSource {
            kind: DataSourceKind::GitHistory,
            name: git_version.map_or_else(|| "git".to_owned(), |version| format!("git {version}")),
            detail: format!("{} read", count(dna.git.commit_count, "commit", "commits")),
            accessed_at: now,
        });
    }
    let config_hash = config.hash();
    let generated = now.to_rfc3339();
    // A content fingerprint identifies a snapshot, not a particular analysis
    // of that snapshot. Scope the run ID to the source and actual revision.
    let scope = source_scope(&request.input, request.fetch.url_policy);
    let mut identity = StableHasher::new();
    identity
        .str_field("repodna-analysis-v2")
        .str_field(&scope)
        .str_field(&dna.fingerprint.dna_hash)
        .str_field(&generated)
        .str_field(&config_hash)
        .str_field(config.analysis.profile.id())
        .str_field(revision.as_deref().unwrap_or(""))
        .str_field(
            &request
                .fetch
                .clone_depth
                .map_or_else(String::new, |depth| depth.to_string()),
        );
    let run_id = identity.finish_hex()[..32].to_owned();
    let partial = recorder.runs.iter().any(|run| {
        matches!(
            run.status,
            AnalyzerStatus::Failed | AnalyzerStatus::Cancelled
        )
    });
    dna.analysis_metadata = AnalysisMetadata {
        id: run_id,
        generated_at: now,
        profile: config.analysis.profile,
        input: prepared.info.clone(),
        revision,
        dirty,
        analyzers: recorder.runs,
        duration_ms: if request.reproducible {
            0
        } else {
            u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
        },
        platform: PlatformInfo::current(),
        config_hash,
        config_sources: request.config_sources.clone(),
        thresholds: config.thresholds.clone(),
        suppressions: config.suppressions.clone(),
        suppressed_findings: u32::try_from(suppressed).unwrap_or(u32::MAX),
        partial,
        warnings,
        data_sources,
        privacy: privacy(config, prepared.network_used, git_ran, security_ran),
        ai: None,
    };
    let mut roots = vec![prepared.root.as_path()];
    roots.extend(prepared.git_root.as_deref());
    scrub_locations(&mut dna, &location_needles(&roots));
    Ok(dna)
}

#[cfg(test)]
mod tests {
    use super::*;
    use repodna_core::confidence::Confidence;
    use repodna_core::config::{AnalysisProfile, SuppressionRule};
    use repodna_core::severity::Severity;
    use repodna_testkit::{GitRepo, git_available, write_tree};

    const PROJECT: &[(&str, &str)] = &[
        (
            "Cargo.toml",
            "[package]\nname = \"widget\"\nversion = \"0.1.0\"\ndescription = \"A small widget library\"\n\n[dependencies]\nserde = \"1\"\n",
        ),
        (
            "src/main.rs",
            "mod util;\n\nfn main() {\n    util::greet();\n}\n",
        ),
        (
            "src/util.rs",
            "pub fn greet() {\n    if true {\n        println!(\"hi\");\n    }\n}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn works() {}\n}\n",
        ),
        (
            "README.md",
            "# Widget\n\n## Installation\n\ncargo install widget\n",
        ),
    ];

    fn request(root: &Path, profile: AnalysisProfile) -> AnalysisRequest {
        let mut config = Config::default();
        config.analysis.profile = profile;
        let mut request = AnalysisRequest::new(InputSpec::Directory(root.to_path_buf()), config);
        request.reference_time = Timestamp::from_ymd(2024, 6, 1);
        request.reproducible = true;
        request
    }

    fn stage_ids(dna: &RepositoryDna) -> Vec<&str> {
        dna.analysis_metadata
            .analyzers
            .iter()
            .map(|run| run.stage.as_str())
            .collect()
    }

    fn status(dna: &RepositoryDna, stage: Stage) -> AnalyzerStatus {
        dna.analysis_metadata
            .analyzers
            .iter()
            .find(|run| run.stage == stage.id())
            .map(|run| run.status)
            .unwrap()
    }

    #[test]
    fn quick_profile_analyzes_files_without_git() {
        let dir = tempfile::tempdir().unwrap();
        write_tree(dir.path(), PROJECT);
        let dna = analyze(
            &request(dir.path(), AnalysisProfile::Quick),
            &CancellationToken::new(),
        )
        .unwrap();
        let expected: Vec<&str> = Stage::ALL.iter().map(|stage| stage.id()).collect();
        assert_eq!(stage_ids(&dna), expected);
        assert_eq!(status(&dna, Stage::Discovery), AnalyzerStatus::Completed);
        assert_eq!(status(&dna, Stage::Git), AnalyzerStatus::Skipped);
        assert_eq!(dna.structure.total_files, 4);
        assert_eq!(dna.languages.primary, vec!["rust"]);
        assert_eq!(dna.git.status, SectionStatus::Skipped);
        assert_eq!(dna.architecture.status, SectionStatus::Skipped);
        assert_eq!(dna.dependencies.status, SectionStatus::Skipped);
        assert_eq!(dna.tests.status, SectionStatus::Analyzed);
        assert!(
            dna.structure
                .entrypoints
                .iter()
                .any(|e| e.path == "src/main.rs")
        );
        assert_eq!(
            dna.docs.description.as_deref(),
            Some("A small widget library")
        );
        assert_eq!(dna.identity.description, dna.docs.description);
        assert!(!dna.identity.is_git_repository);
        assert_eq!(dna.analysis_metadata.input.kind, InputKind::LocalDirectory);
        assert!(dna.fingerprint.dna_hash.starts_with("rdna1-"));
        assert!(!dna.insights.first_look.is_empty());
        assert!(dna.metrics.get("structure.files").is_some());
        assert!(!dna.analysis_metadata.partial);
        assert!(!dna.analysis_metadata.privacy.network_used);
    }

    #[test]
    fn step_messages_count_in_the_singular_and_plural() {
        let dir = tempfile::tempdir().unwrap();
        write_tree(dir.path(), PROJECT);
        let dna = analyze(
            &request(dir.path(), AnalysisProfile::Standard),
            &CancellationToken::new(),
        )
        .unwrap();
        let message = |stage: Stage| {
            dna.analysis_metadata
                .analyzers
                .iter()
                .find(|run| run.stage == stage.id())
                .and_then(|run| run.message.clone())
                .unwrap_or_default()
        };
        assert_eq!(message(Stage::Dependencies), "1 manifest or lockfile");
        assert_eq!(message(Stage::Architecture), "1 module, 1 resolved import");
        assert_eq!(
            message(Stage::Security),
            "0 secret candidates, 0 pattern candidates"
        );
    }

    #[test]
    fn standard_profile_reads_history_and_dependencies() {
        if !git_available() {
            return;
        }
        let repo = GitRepo::new();
        for (path, content) in PROJECT {
            repo.write(path, content);
        }
        repo.commit("initial", "Ana", "ana@example.test", "2024-01-10T10:00:00Z");
        repo.write("src/util.rs", "pub fn greet() {}\n");
        repo.commit("simplify", "Bo", "bo@example.test", "2024-05-10T10:00:00Z");
        repo.git(&[
            "remote",
            "add",
            "origin",
            "https://github.com/acme/widget.git",
        ]);
        let dna = analyze(
            &request(repo.path(), AnalysisProfile::Standard),
            &CancellationToken::new(),
        )
        .unwrap();
        assert_eq!(status(&dna, Stage::Git), AnalyzerStatus::Completed);
        assert_eq!(dna.git.commit_count, 2);
        assert_eq!(dna.evolution.status, SectionStatus::Analyzed);
        assert!(!dna.evolution.snapshots.is_empty());
        assert_eq!(dna.dependencies.status, SectionStatus::Analyzed);
        assert!(
            dna.dependencies
                .dependencies
                .iter()
                .any(|d| d.name == "serde")
        );
        assert_eq!(dna.architecture.status, SectionStatus::Analyzed);
        assert!(dna.structure.files.iter().any(|f| f.module.is_some()));
        assert_eq!(dna.identity.name, "widget");
        assert_eq!(dna.identity.owner.as_deref(), Some("acme"));
        assert!(dna.identity.is_git_repository);
        assert_eq!(dna.identity.revision, dna.analysis_metadata.revision);
        assert!(dna.identity.revision.is_some());
        assert_eq!(dna.analysis_metadata.input.kind, InputKind::GitRepository);
        assert!(
            dna.analysis_metadata
                .data_sources
                .iter()
                .any(|source| source.kind == DataSourceKind::GitHistory)
        );
        assert!(dna.insights.recent_changes.is_some());
        assert_eq!(
            status(&dna, Stage::HistoricalArchitecture),
            AnalyzerStatus::Skipped
        );
        let mut sorted = dna.findings.clone();
        normalize_findings(&mut sorted);
        assert_eq!(sorted, dna.findings);
    }

    #[test]
    fn identical_content_in_distinct_sources_has_distinct_analysis_ids() {
        let root = tempfile::tempdir().unwrap();
        let first = root.path().join("first").join("widget");
        let second = root.path().join("second").join("widget");
        write_tree(&first, PROJECT);
        write_tree(&second, PROJECT);
        let cancel = CancellationToken::new();
        let a = analyze(&request(&first, AnalysisProfile::Quick), &cancel).unwrap();
        let b = analyze(&request(&second, AnalysisProfile::Quick), &cancel).unwrap();
        assert_eq!(a.fingerprint.dna_hash, b.fingerprint.dna_hash);
        assert_ne!(a.analysis_metadata.id, b.analysis_metadata.id);
        assert_eq!(a.analysis_metadata.id.len(), 32);
        let repeated = analyze(&request(&first, AnalysisProfile::Quick), &cancel).unwrap();
        assert_eq!(a.analysis_metadata.id, repeated.analysis_metadata.id);
    }

    #[test]
    fn reproducible_runs_produce_identical_artifacts() {
        let dir = tempfile::tempdir().unwrap();
        write_tree(dir.path(), PROJECT);
        let run = || {
            let dna = analyze(
                &request(dir.path(), AnalysisProfile::Deep),
                &CancellationToken::new(),
            )
            .unwrap();
            serde_json::to_string(&dna).unwrap()
        };
        assert_eq!(run(), run());
    }

    #[test]
    fn deep_trial_preserves_workspace_boundaries_and_reports_similarity_caps() {
        let dir = tempfile::tempdir().unwrap();
        // A sibling workspace has a different requirement, but no member
        // in that workspace inherits it. Only the active member's root
        // may supply the dependency. An absolute manifest entrypoint
        // must never turn into a plausible nested repository path.
        write_tree(
            dir.path(),
            &[
                (
                    "alpha/Cargo.toml",
                    "[workspace]\n[workspace.dependencies]\nserde = \"1\"\n",
                ),
                (
                    "beta/Cargo.toml",
                    "[workspace]\n[workspace.dependencies]\nserde = \"2\"\n",
                ),
                (
                    "beta/member/Cargo.toml",
                    "[package]\nname = \"member\"\n[dependencies]\nserde.workspace = true\n[lib]\npath = \"/external.rs\"\n",
                ),
                ("beta/member/src/lib.rs", "pub fn greet() -> u32 { 42 }\n"),
                (
                    "beta/member/external.rs",
                    "pub fn unrelated() -> u32 { 0 }\n",
                ),
            ],
        );
        let copies = dir.path().join("src/copies");
        std::fs::create_dir_all(&copies).unwrap();
        let mut source = String::from("def calculate(items):\n    total = 0\n");
        for i in 0..12 {
            source.push_str(&format!("    total += items[{i}] * 2\n"));
        }
        source.push_str("    return total\n");
        for index in 0..53 {
            std::fs::write(copies.join(format!("copy_{index:03}.py")), &source).unwrap();
        }

        let mut deep = request(dir.path(), AnalysisProfile::Deep);
        deep.config.analysis.include_git = false;
        let run = || analyze(&deep, &CancellationToken::new()).unwrap();
        let dna = run();

        let serde = dna
            .dependencies
            .dependencies
            .iter()
            .find(|dependency| dependency.name == "serde")
            .expect("inherited registry dependency");
        assert_eq!(serde.requirement.as_deref(), Some("2"));
        assert_eq!(serde.source, "registry");
        assert_eq!(serde.manifests, vec!["beta/member/Cargo.toml"]);
        assert!(
            dna.structure
                .entrypoints
                .iter()
                .all(|entry| entry.path != "beta/member/external.rs")
        );

        assert_eq!(dna.architecture.status, SectionStatus::Analyzed);
        assert!(
            dna.architecture
                .modules
                .iter()
                .all(|module| module.centrality.is_finite())
        );
        assert_eq!(dna.similarity.status, SectionStatus::Partial);
        assert_eq!(status(&dna, Stage::Similarity), AnalyzerStatus::Partial);
        // A bounded but successful stage is partial at the section level.
        // The artifact-wide flag is reserved for failed/cancelled stages.
        assert!(!dna.analysis_metadata.partial);
        assert_eq!(dna.similarity.similar_files.len(), 100);
        assert!(
            dna.similarity
                .similar_files
                .iter()
                .all(|pair| pair.similarity == 1.0)
        );
        assert!(
            dna.similarity
                .notes
                .iter()
                .any(|note| note.contains("48 bucket memberships"))
        );
        assert!(!dna.analysis_metadata.privacy.network_used);
        assert_eq!(
            serde_json::to_string(&dna).unwrap(),
            serde_json::to_string(&run()).unwrap()
        );

        // The standard profile must not accidentally enable deep-only
        // similarity work, even for the same input and configuration.
        let mut standard = request(dir.path(), AnalysisProfile::Standard);
        standard.config.analysis.include_git = false;
        let dna = analyze(&standard, &CancellationToken::new()).unwrap();
        assert_eq!(dna.similarity.status, SectionStatus::Skipped);
        assert_eq!(status(&dna, Stage::Similarity), AnalyzerStatus::Skipped);
    }

    #[test]
    fn applies_suppressions_and_runs_extensions() {
        struct AddFinding;
        impl Extension for AddFinding {
            fn name(&self) -> String {
                "test extension".to_owned()
            }
            fn run(
                &self,
                _root: &Path,
                dna: &mut RepositoryDna,
                _cancel: &CancellationToken,
            ) -> Result<(), String> {
                dna.findings.push(Finding::new(
                    "plugin.example",
                    "repository",
                    FindingCategory::Plugin,
                    Severity::Warning,
                    Confidence::Low,
                    "Example plugin finding",
                ));
                Ok(())
            }
        }
        struct Fails;
        impl Extension for Fails {
            fn name(&self) -> String {
                "broken extension".to_owned()
            }
            fn run(
                &self,
                _root: &Path,
                _dna: &mut RepositoryDna,
                _cancel: &CancellationToken,
            ) -> Result<(), String> {
                Err("exited with status 2".to_owned())
            }
        }
        let dir = tempfile::tempdir().unwrap();
        write_tree(dir.path(), PROJECT);
        let mut request = request(dir.path(), AnalysisProfile::Standard);
        request.config.plugins.enabled = vec!["example".to_owned()];
        request.config.suppressions = vec![SuppressionRule {
            rule: "docs.license-missing".to_owned(),
            path: None,
            id: None,
            reason: "License is added at release time".to_owned(),
            source: Some("test".to_owned()),
        }];
        request.extensions = vec![Box::new(AddFinding), Box::new(Fails)];
        let dna = analyze(&request, &CancellationToken::new()).unwrap();
        assert_eq!(status(&dna, Stage::Plugins), AnalyzerStatus::Partial);
        assert!(
            dna.analysis_metadata
                .warnings
                .iter()
                .any(|w| w == "broken extension: exited with status 2")
        );
        assert_eq!(dna.findings[0].rule, "plugin.example");
        let license = dna
            .findings
            .iter()
            .find(|f| f.rule == "docs.license-missing")
            .unwrap();
        assert!(license.is_suppressed());
        assert_eq!(dna.analysis_metadata.suppressed_findings, 1);
        assert_eq!(dna.finding_counts().suppressed, 1);
    }

    #[test]
    fn rejects_invalid_configuration_and_honors_cancellation() {
        let dir = tempfile::tempdir().unwrap();
        write_tree(dir.path(), PROJECT);
        let mut invalid = request(dir.path(), AnalysisProfile::Quick);
        invalid.config.analysis.max_file_bytes = 0;
        assert!(matches!(
            analyze(&invalid, &CancellationToken::new()),
            Err(EngineError::Config(_))
        ));
        let cancel = CancellationToken::new();
        cancel.cancel();
        assert!(matches!(
            analyze(&request(dir.path(), AnalysisProfile::Quick), &cancel),
            Err(EngineError::Cancelled)
        ));
        let missing = request(&dir.path().join("missing"), AnalysisProfile::Quick);
        assert!(matches!(
            analyze(&missing, &CancellationToken::new()),
            Err(EngineError::NotFound(_))
        ));
    }

    #[test]
    fn scrubs_local_locations_from_messages() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        std::fs::create_dir(&root).unwrap();
        let needles = location_needles(&[root.as_path()]);
        assert!(!needles.is_empty());
        let mut dna =
            RepositoryDna::new(RepositoryIdentity::default(), AnalysisMetadata::default());
        let shown = needles[needles.len() - 1].clone();
        dna.analysis_metadata.warnings = vec![
            format!("could not read {shown}/src/secret.rs: permission denied"),
            format!("{shown} is not a Git repository"),
            "nothing to hide".to_owned(),
        ];
        dna.structure.notes = vec![format!(
            "IO error for {shown}{}a.txt",
            std::path::MAIN_SEPARATOR
        )];
        scrub_locations(&mut dna, &needles);
        assert_eq!(
            dna.analysis_metadata.warnings,
            vec![
                "could not read src/secret.rs: permission denied",
                ". is not a Git repository",
                "nothing to hide"
            ]
        );
        assert_eq!(dna.structure.notes, vec!["IO error for a.txt"]);
        assert!(location_needles(&[Path::new(".")]).iter().all(|n| n != "."));
    }

    #[test]
    fn records_why_history_is_unavailable() {
        let dir = tempfile::tempdir().unwrap();
        write_tree(dir.path(), PROJECT);
        let dna = analyze(
            &request(dir.path(), AnalysisProfile::Standard),
            &CancellationToken::new(),
        )
        .unwrap();
        assert_eq!(dna.git.status, SectionStatus::Unavailable);
        assert_eq!(dna.evolution.status, SectionStatus::Unavailable);
        assert_eq!(status(&dna, Stage::Git), AnalyzerStatus::Skipped);
        assert!(!dna.git.notes.is_empty());
        let git = dna
            .metrics
            .confidence
            .iter()
            .find(|c| c.section == "git")
            .unwrap();
        assert_eq!(git.confidence, Confidence::Unavailable);
    }
}
