//! Running analyses with configuration, plugins, the per-file cache, and local storage,
//! and loading earlier analyses from artifact files or the store.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use repodna_core::CancellationToken;
use repodna_core::io::read_artifact;
use repodna_core::model::artifact::RepositoryDna;
use repodna_core::model::metadata::InputKind;
use repodna_core::time::Timestamp;
use repodna_engine::{AnalysisCache, AnalysisRequest, FetchOptions, InputSpec, Progress, analyze};
use repodna_git::url::{
    UrlPolicy, looks_like_url, resolve_clone_target, sanitize_url, validate_clone_url,
};
use repodna_plugin::load_enabled;
use repodna_store::{FindingChanges, RepositoryLocation, ScanRecord, Store};

use crate::config::{ConfigOptions, load_config};
use crate::error::AppError;
use crate::paths::AppPaths;

/// How to run an analysis.
#[derive(Debug, Clone, Default)]
pub struct AnalyzeOptions {
    /// A directory, archive, or Git URL.
    pub input: String,
    /// Configuration layers and overrides.
    pub config: ConfigOptions,
    /// How URLs are fetched.
    pub fetch: FetchOptions,
    /// Do not record the analysis in local storage (and do not use the cache).
    pub no_store: bool,
    /// Record zero durations; with `SOURCE_DATE_EPOCH` set, repeated runs produce identical
    /// artifacts.
    pub reproducible: bool,
    /// Time the analysis is measured against (defaults to now or `SOURCE_DATE_EPOCH`).
    pub reference_time: Option<Timestamp>,
}

impl AnalyzeOptions {
    /// Display the submitted input without disclosing remote credentials.
    /// Invalid URLs are represented by a fixed label rather than partially
    /// sanitized text, which could contain another pasted URL's authority.
    pub fn display_input(&self) -> String {
        if looks_like_url(&self.input) {
            match validate_clone_url(&self.input, self.fetch.url_policy) {
                Ok(url) => sanitize_url(&url),
                Err(_) => "invalid remote repository URL".to_owned(),
            }
        } else {
            self.input.clone()
        }
    }
}

/// A finished analysis.
#[derive(Debug)]
pub struct AnalysisOutcome {
    /// The artifact.
    pub dna: RepositoryDna,
    /// The stored scan, when the analysis was stored.
    pub scan: Option<ScanRecord>,
    /// The previous stored scan of the same repository.
    pub previous: Option<ScanRecord>,
    /// Findings added and resolved since the previous scan.
    pub changes: Option<FindingChanges>,
    /// Plugins that ran.
    pub plugins: Vec<String>,
    /// Problems that did not stop the analysis (storage, plugins).
    pub warnings: Vec<String>,
}

fn canonical(path: &Path) -> String {
    path.canonicalize()
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

/// The identity under which an analysis of `spec` is stored.
pub fn repository_location(spec: &InputSpec, dna: &RepositoryDna) -> RepositoryLocation {
    let location = match spec {
        InputSpec::Directory(path) | InputSpec::Archive(path) => canonical(path),
        InputSpec::Url(url) => {
            // Analysis already enforced the configured network policy. Here we
            // only parse the accepted source to group its stored history.
            let policy = UrlPolicy {
                allow_private_hosts: true,
                allow_insecure: true,
            };
            resolve_clone_target(url, policy).map_or_else(
                |_| sanitize_url(url),
                |target| sanitize_url(&target.repository_url),
            )
        }
    };
    RepositoryLocation {
        kind: dna.analysis_metadata.input.kind,
        location,
    }
}

/// Opens the store, turning failure into a warning so analysis can continue without it.
fn open_store(paths: &AppPaths, warnings: &mut Vec<String>) -> Option<Arc<Store>> {
    match paths.open_store() {
        Ok(store) => Some(Arc::new(store)),
        Err(error) => {
            warnings.push(format!(
                "Local storage is unavailable, so this analysis is not stored and the cache is off: {}. Run `repodna cache repair`.",
                error.message
            ));
            None
        }
    }
}

/// Records `dna` and compares it with the previous scan of the same repository.
fn record(
    store: &Store,
    location: &RepositoryLocation,
    dna: &RepositoryDna,
) -> Result<(ScanRecord, Option<ScanRecord>, Option<FindingChanges>), AppError> {
    let previous = store.scans(&location.id(), 1)?.into_iter().next();
    let scan = store.record(dna, location)?;
    let previous = previous.filter(|p| p.id != scan.id);
    let changes = previous
        .as_ref()
        .map(|p| store.finding_changes(&p.id, &scan.id))
        .transpose()?;
    Ok((scan, previous, changes))
}

pub fn run_local_architecture_analysis(
    paths: &AppPaths,
    options: &AnalyzeOptions,
    progress: Progress,
    cancel: &CancellationToken,
) -> Result<(AnalysisOutcome, repodna_engine::CargoDeclarationCapture), AppError> {
    if !matches!(InputSpec::detect(&options.input), InputSpec::Directory(_)) {
        return Err(AppError::usage(
            "Cargo architecture capture requires a local directory",
        ));
    }
    let mut options = options.clone();
    options.no_store = true;
    let mut capture = repodna_engine::CargoDeclarationCapture::NotAnalyzed;
    let outcome = run_analysis_inner(
        paths,
        &options,
        progress,
        cancel,
        Some(&mut capture),
        None,
        None,
    )?;
    Ok((outcome, capture))
}

/// Run a local, ephemeral architecture analysis with both transient lanes.
pub fn run_local_architecture_observations(
    paths: &AppPaths,
    options: &AnalyzeOptions,
    progress: Progress,
    cancel: &CancellationToken,
) -> Result<(AnalysisOutcome, repodna_engine::LocalArchitectureCapture), AppError> {
    if !matches!(InputSpec::detect(&options.input), InputSpec::Directory(_)) {
        return Err(AppError::usage(
            "Architecture observations require a local directory",
        ));
    }
    let mut options = options.clone();
    options.no_store = true;
    let mut capture = repodna_engine::LocalArchitectureCapture {
        cargo: repodna_engine::CargoDeclarationCapture::NotAnalyzed,
        npm: repodna_engine::ObservedPairs::Unavailable,
    };
    let outcome = run_analysis_inner(
        paths,
        &options,
        progress,
        cancel,
        None,
        Some(&mut capture),
        None,
    )?;
    Ok((outcome, capture))
}

/// Runs a fresh local directory analysis with an opt-in in-memory reference memo.
/// The caller owns the session and may retain it across explicit analyses.
/// Artifacts and file-cache entries are never written to the local store.
pub fn run_local_analysis_with_reference_session(
    paths: &AppPaths,
    options: &AnalyzeOptions,
    progress: Progress,
    cancel: &CancellationToken,
    session: &mut repodna_engine::LocalArchitectureReferenceSession,
) -> Result<AnalysisOutcome, AppError> {
    if !matches!(InputSpec::detect(&options.input), InputSpec::Directory(_)) {
        return Err(AppError::usage(
            "Reference reuse requires a local directory",
        ));
    }
    let mut options = options.clone();
    options.no_store = true;
    run_analysis_inner(paths, &options, progress, cancel, None, None, Some(session))
}
/// Analyzes `options.input`.
pub fn run_analysis(
    paths: &AppPaths,
    options: &AnalyzeOptions,
    progress: Progress,
    cancel: &CancellationToken,
) -> Result<AnalysisOutcome, AppError> {
    run_analysis_inner(paths, options, progress, cancel, None, None, None)
}

fn run_analysis_inner(
    paths: &AppPaths,
    options: &AnalyzeOptions,
    progress: Progress,
    cancel: &CancellationToken,
    capture: Option<&mut repodna_engine::CargoDeclarationCapture>,
    local_capture: Option<&mut repodna_engine::LocalArchitectureCapture>,
    reference_session: Option<&mut repodna_engine::LocalArchitectureReferenceSession>,
) -> Result<AnalysisOutcome, AppError> {
    let spec = InputSpec::detect(&options.input);
    if options.fetch.revision.is_some() && !matches!(&spec, InputSpec::Url(_)) {
        return Err(AppError::input(
            "explicit branch, tag and commit selection requires a remote Git URL",
        ));
    }
    if options.fetch.revision.is_some() && !matches!(spec, InputSpec::Url(_)) {
        return Err(AppError::input(
            "branch, tag, and commit selection require a remote Git URL",
        ));
    }
    let project_root = match &spec {
        InputSpec::Directory(path) => Some(path.as_path()),
        _ => None,
    };
    let loaded = load_config(paths, project_root, &options.config)?;
    let mut warnings = Vec::new();
    let store = if options.no_store {
        None
    } else {
        open_store(paths, &mut warnings)
    };
    let plugin_dirs = paths.plugin_dirs(
        &loaded.config.plugins.directories,
        &options.config.overrides.plugin_dirs,
    );
    let plugins = load_enabled(&loaded.config.plugins, &plugin_dirs, options.reproducible);
    let mut config_warnings = loaded.warnings;
    config_warnings.extend(plugins.warnings.iter().cloned());
    let request = AnalysisRequest {
        input: spec.clone(),
        config: loaded.config,
        config_sources: loaded.sources,
        config_warnings,
        fetch: options.fetch.clone(),
        languages: plugins.languages,
        extensions: plugins.extensions,
        cache: store.clone().map(|store| store as Arc<dyn AnalysisCache>),
        progress,
        reference_time: options.reference_time,
        reproducible: options.reproducible,
    };
    let dna = if let Some(session) = reference_session {
        repodna_engine::analyze_with_local_reference_session(&request, cancel, session)?
    } else if let Some(local) = local_capture {
        let (dna, evidence) =
            repodna_engine::analyze_with_local_architecture_capture(&request, cancel)?;
        *local = evidence;
        dna
    } else if let Some(capture) = capture {
        let (dna, evidence) = repodna_engine::analyze_with_cargo_capture(&request, cancel)?;
        *capture = evidence;
        dna
    } else {
        analyze(&request, cancel)?
    };

    let mut outcome = AnalysisOutcome {
        scan: None,
        previous: None,
        changes: None,
        plugins: plugins.active,
        warnings,
        dna,
    };
    if let Some(store) = store {
        let location = repository_location(&spec, &outcome.dna);
        match record(&store, &location, &outcome.dna) {
            Ok((scan, previous, changes)) => {
                outcome.scan = Some(scan);
                outcome.previous = previous;
                outcome.changes = changes;
            }
            Err(error) => outcome.warnings.push(format!(
                "The analysis finished but could not be stored: {}. Run `repodna cache repair`.",
                error.message
            )),
        }
    }
    Ok(outcome)
}

/// The identity under which an imported artifact is stored: its origin remote when it has
/// one, so imports of the same project group together.
fn imported_location(dna: &RepositoryDna) -> RepositoryLocation {
    let remote = dna
        .identity
        .remotes
        .iter()
        .find(|remote| remote.name == "origin")
        .or_else(|| dna.identity.remotes.first());
    RepositoryLocation {
        kind: InputKind::Artifact,
        location: remote.map_or_else(
            || format!("imported:{}", dna.identity.name),
            |remote| sanitize_url(&remote.url),
        ),
    }
}

/// Stores an artifact file (for example one a teammate exported) so it can be explored
/// without access to the repository. Returns the stored scan and compatibility notes.
pub fn import_artifact(
    paths: &AppPaths,
    file: &Path,
) -> Result<(RepositoryDna, ScanRecord, Vec<String>), AppError> {
    let loaded = read_artifact(file)?;
    let store = paths.open_store()?;
    let id = &loaded.artifact.analysis_metadata.id;
    if !id.is_empty()
        && let Some(existing) = store.scan(id)?.filter(|scan| &scan.id == id)
    {
        // A matching ID is not proof that two imported artifacts are identical.
        // Do not silently return a different repository's stored result.
        if existing.dna_hash != loaded.artifact.fingerprint.dna_hash
            || existing.generated_at != loaded.artifact.analysis_metadata.generated_at
            || existing.profile != loaded.artifact.analysis_metadata.profile
            || existing.revision != loaded.artifact.analysis_metadata.revision
        {
            return Err(AppError::input(
                "An analysis with this identifier but different metadata is already stored.",
            ));
        }
        let mut warnings = loaded.warnings;
        warnings.push("This analysis is already stored, so nothing was imported.".to_owned());
        return Ok((loaded.artifact, existing, warnings));
    }
    let scan = store.record(&loaded.artifact, &imported_location(&loaded.artifact))?;
    Ok((loaded.artifact, scan, loaded.warnings))
}

/// What a command should read an analysis from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// Analyze a directory, archive, or URL now.
    Analyze(String),
    /// Read an artifact file (`.json` or `.repodna`).
    Artifact(PathBuf),
    /// Read the latest stored analysis of a repository (by identifier, path, or name).
    Stored(String),
}

/// Returns `true` when `path` holds an artifact rather than an archive.
fn is_artifact_file(path: &Path) -> bool {
    let extension = path
        .extension()
        .map(|ext| ext.to_string_lossy().to_ascii_lowercase());
    matches!(extension.as_deref(), Some("json" | "repodna"))
}

/// Interprets a command-line target.
pub fn resolve_target(target: &str) -> Target {
    if looks_like_url(target) {
        return Target::Analyze(target.to_owned());
    }
    let path = Path::new(target);
    if path.is_dir() {
        Target::Analyze(target.to_owned())
    } else if path.is_file() {
        if is_artifact_file(path) {
            Target::Artifact(path.to_path_buf())
        } else {
            Target::Analyze(target.to_owned())
        }
    } else {
        Target::Stored(target.to_owned())
    }
}

/// Where a loaded analysis came from.
#[derive(Debug)]
pub enum Source {
    /// Analyzed now.
    Fresh(Box<AnalysisOutcome>),
    /// Read from an artifact file.
    Artifact {
        /// The file.
        path: PathBuf,
        /// Compatibility notes.
        warnings: Vec<String>,
    },
    /// Read from local storage.
    Stored(Box<ScanRecord>),
}

/// An analysis ready to display.
#[derive(Debug)]
pub struct Loaded {
    /// The artifact.
    pub dna: RepositoryDna,
    /// Where it came from.
    pub source: Source,
}

/// Loads the latest stored analysis matching `query`.
pub fn load_stored(paths: &AppPaths, query: &str) -> Result<(RepositoryDna, ScanRecord), AppError> {
    let store = paths.open_store()?;
    let query_path = Path::new(query);
    let canonical_query = if query_path.exists() {
        canonical(query_path)
    } else {
        query.to_owned()
    };
    let repository = store.find_repository(&canonical_query)?.ok_or_else(|| {
        AppError::input(format!(
            "`{query}` is not a directory, archive, artifact file, URL, or stored repository"
        ))
        .with_hint("Run `repodna list` to see stored repositories, or pass a path to analyze.")
    })?;
    let scan = store
        .scans(&repository.id, 1)?
        .into_iter()
        .next()
        .ok_or_else(|| AppError::input(format!("`{query}` has no stored analyses")))?;
    let dna = store.load(&scan)?;
    Ok((dna, scan))
}

/// Loads `target`, analyzing it when it is a directory, archive, or URL.
pub fn load_target(
    paths: &AppPaths,
    target: &str,
    template: &AnalyzeOptions,
    progress: Progress,
    cancel: &CancellationToken,
) -> Result<Loaded, AppError> {
    match resolve_target(target) {
        Target::Analyze(input) => {
            let options = AnalyzeOptions {
                input,
                ..template.clone()
            };
            let outcome = run_analysis(paths, &options, progress, cancel)?;
            Ok(Loaded {
                dna: outcome.dna.clone(),
                source: Source::Fresh(Box::new(outcome)),
            })
        }
        Target::Artifact(path) => {
            let loaded = read_artifact(&path)?;
            Ok(Loaded {
                dna: loaded.artifact,
                source: Source::Artifact {
                    path,
                    warnings: loaded.warnings,
                },
            })
        }
        Target::Stored(query) => {
            let (dna, scan) = load_stored(paths, &query)?;
            Ok(Loaded {
                dna,
                source: Source::Stored(Box::new(scan)),
            })
        }
    }
}

#[cfg(test)]
mod input_display_tests {
    use super::*;

    #[test]
    fn github_browser_references_share_the_same_stored_repository_identity() {
        let mut dna = RepositoryDna::new(Default::default(), Default::default());
        dna.analysis_metadata.input.kind = InputKind::GitUrl;
        let plain =
            repository_location(&InputSpec::Url("https://github.com/org/repo".into()), &dna);
        for input in [
            "https://github.com/org/repo/tree/feature/runtime",
            "https://github.com/org/repo/tree/main/src",
            "https://github.com/org/repo/commit/0123456789abcdef0123456789abcdef01234567",
            "https://user:synthetic-secret@github.com/org/repo/tree/main",
        ] {
            let location = repository_location(&InputSpec::Url(input.into()), &dna);
            assert_eq!(location, plain);
            assert_eq!(location.id(), plain.id());
        }
        assert_eq!(plain.location, "https://github.com/org/repo");
    }

    #[test]
    fn display_input_preserves_local_paths_and_redacts_remote_authorities() {
        for (input, expected) in [
            (
                "C:\\Users\\developer\\project",
                "C:\\Users\\developer\\project",
            ),
            ("/home/dev/my repository", "/home/dev/my repository"),
            (
                "https://user:synthetic-secret@github.com/org/repo?token=hidden#private",
                "https://github.com/org/repo",
            ),
            (
                "https://github.com/org/repohttps://user:synthetic-secret@github.com/a/b",
                "invalid remote repository URL",
            ),
            (
                "https://%6cocalhost/org/repo",
                "invalid remote repository URL",
            ),
            ("git@github.com:org/repo.git", "git@github.com:org/repo.git"),
        ] {
            let options = AnalyzeOptions {
                input: input.to_owned(),
                ..AnalyzeOptions::default()
            };
            assert_eq!(options.display_input(), expected);
            assert_eq!(options.input, input);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_remote_revision_cannot_be_silently_ignored_for_a_local_directory() {
        let home = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        let mut options = options(repo.path());
        options.fetch.revision = Some(repodna_git::url::RequestedRevision::Branch("main".into()));
        let result = run_analysis(
            &AppPaths::in_directory(home.path()),
            &options,
            Progress::default(),
            &CancellationToken::new(),
        );
        let error = result.unwrap_err();
        assert_eq!(error.kind, crate::ErrorKind::Input);
        assert!(error.message.contains("requires a remote Git URL"));
    }

    use repodna_testkit::write_tree;

    fn options(input: &Path) -> AnalyzeOptions {
        AnalyzeOptions {
            input: input.to_string_lossy().into_owned(),
            config: ConfigOptions {
                ignore_user_config: true,
                ..ConfigOptions::default()
            },
            reproducible: true,
            reference_time: Some(Timestamp::from_unix(1_790_000_000)),
            ..AnalyzeOptions::default()
        }
    }

    #[test]
    fn analyzes_stores_and_reloads() {
        let home = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        write_tree(
            repo.path(),
            &[
                ("README.md", "# Widget\n\nA small widget library.\n"),
                ("src/lib.rs", "pub fn widget() -> u32 {\n    42\n}\n"),
            ],
        );
        let paths = AppPaths::in_directory(home.path());
        let cancel = CancellationToken::new();
        let first =
            run_analysis(&paths, &options(repo.path()), Progress::default(), &cancel).unwrap();
        assert!(first.warnings.is_empty(), "{:?}", first.warnings);
        let scan = first.scan.as_ref().unwrap();
        assert!(first.previous.is_none());
        assert_eq!(scan.files, 2);

        write_tree(repo.path(), &[("src/extra.rs", "pub fn extra() {}\n")]);
        let second =
            run_analysis(&paths, &options(repo.path()), Progress::default(), &cancel).unwrap();
        assert_eq!(second.previous.as_ref().unwrap().id, scan.id);
        assert!(second.changes.is_some());

        let name = second.dna.identity.name.clone();
        let loaded = load_target(
            &paths,
            &name,
            &AnalyzeOptions::default(),
            Progress::default(),
            &cancel,
        )
        .unwrap();
        assert!(matches!(loaded.source, Source::Stored(_)));
        assert_eq!(loaded.dna.structure.total_files, 3);

        let artifact = home.path().join("scan.repodna");
        std::fs::write(&artifact, serde_json::to_string(&second.dna).unwrap()).unwrap();
        let other_home = tempfile::tempdir().unwrap();
        let other = AppPaths::in_directory(other_home.path());
        let (imported, scan, notes) = import_artifact(&other, &artifact).unwrap();
        assert!(notes.is_empty());
        assert_eq!(imported, second.dna);
        let (reloaded, _) = load_stored(&other, &format!("imported:{name}")).unwrap();
        assert_eq!(reloaded.analysis_metadata.id, scan.id);
        // Importing an analysis that is already stored changes nothing.
        let (_, existing, notes) = import_artifact(&paths, &artifact).unwrap();
        assert_eq!(
            existing.repository_id,
            second.scan.as_ref().unwrap().repository_id
        );
        assert!(notes[0].contains("already stored"));
        assert_eq!(
            resolve_target(&artifact.to_string_lossy()),
            Target::Artifact(artifact.clone())
        );
        let from_file = load_target(
            &paths,
            &artifact.to_string_lossy(),
            &AnalyzeOptions::default(),
            Progress::default(),
            &cancel,
        )
        .unwrap();
        assert_eq!(from_file.dna, second.dna);

        let missing = load_target(
            &paths,
            "no-such-repository",
            &AnalyzeOptions::default(),
            Progress::default(),
            &cancel,
        )
        .unwrap_err();
        assert_eq!(missing.exit_code(), 3);
    }

    #[test]
    fn importing_conflicting_analysis_identity_never_replaces_the_original() {
        let home = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        write_tree(repo.path(), &[("main.py", "print('hello')\n")]);
        let paths = AppPaths::in_directory(home.path());
        let first = run_analysis(
            &paths,
            &options(repo.path()),
            Progress::default(),
            &CancellationToken::new(),
        )
        .unwrap();
        let original = first.scan.unwrap();
        let mut changed = first.dna.clone();
        changed.fingerprint.dna_hash.push_str("-different");
        let file = home.path().join("different.repodna");
        std::fs::write(&file, serde_json::to_string(&changed).unwrap()).unwrap();
        let error = import_artifact(&paths, &file).unwrap_err();
        assert_eq!(error.kind, crate::ErrorKind::Input);
        assert!(error.message.contains("different metadata"));
        let store = paths.open_store().unwrap();
        assert_eq!(store.scan(&original.id).unwrap().unwrap(), original);
        assert_eq!(store.load(&original).unwrap(), first.dna);
    }

    #[test]
    fn analyzes_without_storage() {
        let home = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        write_tree(repo.path(), &[("main.py", "print('hi')\n")]);
        let paths = AppPaths::in_directory(home.path());
        let mut options = options(repo.path());
        options.no_store = true;
        let outcome = run_analysis(
            &paths,
            &options,
            Progress::default(),
            &CancellationToken::new(),
        )
        .unwrap();
        assert!(outcome.scan.is_none());
        assert!(!home.path().join("repodna.db").exists());
        assert_eq!(
            resolve_target("https://github.com/sanskarIN/RepoDNA"),
            Target::Analyze("https://github.com/sanskarIN/RepoDNA".into())
        );
    }
}
