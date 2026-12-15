//! Gitignore-aware, parallel repository walking.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use ignore::overrides::OverrideBuilder;
use ignore::{DirEntry, WalkBuilder, WalkState};
use repodna_core::CancellationToken;
use repodna_core::model::languages::LanguageKind;
use repodna_core::paths;
use repodna_parser::LanguageRegistry;

use crate::classify::{Classification, ClassificationOverrides, classify};

/// Version-control metadata directories that are never walked.
const VCS_DIRECTORIES: &[&str] = &[".git", ".hg", ".svn", ".jj", ".bzr", "_darcs", ".fossil"];

/// Maximum pending files in each walk worker before acquiring the shared lock.
const FILE_BATCH: usize = 128;

/// Options for [`discover`].
#[derive(Debug, Clone)]
pub struct DiscoveryOptions {
    /// Respect `.gitignore`, `.ignore`, and `.git/info/exclude`.
    pub respect_gitignore: bool,
    /// Additional gitignore-style patterns to exclude.
    pub ignore_patterns: Vec<String>,
    /// Classification overrides.
    pub overrides: ClassificationOverrides,
    /// Stop after this many files and mark the result truncated.
    pub max_files: usize,
    /// Worker threads.
    pub threads: usize,
}

impl Default for DiscoveryOptions {
    fn default() -> Self {
        Self {
            respect_gitignore: true,
            ignore_patterns: Vec::new(),
            overrides: ClassificationOverrides::default(),
            max_files: 1_000_000,
            threads: std::thread::available_parallelism().map_or(1, usize::from),
        }
    }
}

/// A file found during discovery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredFile {
    /// Repository-relative path.
    pub path: String,
    /// Absolute path on disk.
    pub absolute: PathBuf,
    /// Size in bytes.
    pub bytes: u64,
    /// Path-based classification.
    pub classification: Classification,
    /// Language detected from the path, if any.
    pub language: Option<String>,
    /// Kind of the detected language.
    pub language_kind: Option<LanguageKind>,
    /// Unix permission bits, when available.
    pub mode: Option<u32>,
}

/// The result of walking a repository.
#[derive(Debug, Clone, Default)]
pub struct Discovery {
    /// Files sorted by path.
    pub files: Vec<DiscoveredFile>,
    /// Symbolic links encountered (never followed).
    pub symlinks: u64,
    /// `true` when `max_files` was reached.
    pub truncated: bool,
    /// Non-fatal problems, e.g. unreadable directories.
    pub errors: Vec<String>,
    /// Ignore patterns applied in addition to gitignore rules.
    pub ignore_patterns: Vec<String>,
}

/// Errors that stop discovery.
#[derive(Debug, thiserror::Error)]
pub enum DiscoveryError {
    /// The root does not exist.
    #[error("{0} does not exist")]
    NotFound(PathBuf),
    /// The root is not a directory.
    #[error("{0} is not a directory")]
    NotADirectory(PathBuf),
    /// An ignore pattern is invalid.
    #[error("invalid ignore pattern {pattern:?}: {message}")]
    InvalidPattern {
        /// The pattern.
        pattern: String,
        /// Why it is invalid.
        message: String,
    },
    /// The walk was cancelled.
    #[error("discovery was cancelled")]
    Cancelled,
}

#[cfg(unix)]
fn permission_mode(metadata: &std::fs::Metadata) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt;
    Some(metadata.permissions().mode() & 0o7777)
}

#[cfg(not(unix))]
fn permission_mode(_metadata: &std::fs::Metadata) -> Option<u32> {
    None
}

/// What a walk has found so far; shared by the walker's threads.
struct Collector<'a> {
    root: PathBuf,
    options: &'a DiscoveryOptions,
    registry: &'a LanguageRegistry,
    cancel: &'a CancellationToken,
    files: Mutex<Vec<DiscoveredFile>>,
    errors: Mutex<Vec<String>>,
    symlinks: AtomicU64,
    count: AtomicUsize,
    truncated: AtomicBool,
}

impl<'a> Collector<'a> {
    fn new(
        root: &Path,
        options: &'a DiscoveryOptions,
        registry: &'a LanguageRegistry,
        cancel: &'a CancellationToken,
    ) -> Self {
        Self {
            root: root.to_path_buf(),
            options,
            registry,
            cancel,
            files: Mutex::new(Vec::new()),
            errors: Mutex::new(Vec::new()),
            symlinks: AtomicU64::new(0),
            count: AtomicUsize::new(0),
            truncated: AtomicBool::new(false),
        }
    }
}

struct Visitor<'a, 'b> {
    collector: &'a Collector<'b>,
    files: Vec<DiscoveredFile>,
}

impl<'a, 'b> Visitor<'a, 'b> {
    fn new(collector: &'a Collector<'b>) -> Self {
        Self {
            collector,
            files: Vec::new(),
        }
    }

    fn flush(&mut self) {
        if !self.files.is_empty()
            && let Ok(mut files) = self.collector.files.lock()
        {
            files.append(&mut self.files);
        }
    }

    fn report_error(&self, message: String) {
        if let Ok(mut errors) = self.collector.errors.lock() {
            errors.push(message);
        }
    }

    /// Records one entry of the walk and says whether the walk goes on.
    fn visit(&mut self, result: Result<DirEntry, ignore::Error>) -> WalkState {
        let collector = self.collector;
        if collector.cancel.is_cancelled() {
            return WalkState::Quit;
        }
        let entry = match result {
            Ok(entry) => entry,
            Err(error) => {
                self.report_error(error.to_string());
                return WalkState::Continue;
            }
        };
        if entry.error().is_some() {
            // Dependency errors may include absolute paths. Report the location
            // the walker supplied, without embedding a local directory layout.
            let location = paths::relative_to(&collector.root, entry.path())
                .filter(|path| !path.is_empty())
                .unwrap_or_else(|| ".".to_owned());
            self.report_error(format!("{location}: could not apply all ignore rules"));
        }
        let Some(file_type) = entry.file_type() else {
            return WalkState::Continue;
        };
        if file_type.is_symlink() {
            collector.symlinks.fetch_add(1, Ordering::Relaxed);
            return WalkState::Continue;
        }
        if !file_type.is_file() {
            return WalkState::Continue;
        }
        let Some(path) = paths::relative_to(&collector.root, entry.path()) else {
            let relative = entry.path().strip_prefix(&collector.root).ok();
            self.report_error(format!(
                "skipped file with an unrepresentable repository-relative path: {relative:?}"
            ));
            return WalkState::Continue;
        };
        let metadata = match entry.metadata() {
            Ok(metadata) => metadata,
            Err(error) => {
                self.report_error(format!("{path}: could not read metadata: {error}"));
                return WalkState::Continue;
            }
        };
        if collector.count.fetch_add(1, Ordering::Relaxed) >= collector.options.max_files {
            collector.truncated.store(true, Ordering::Relaxed);
            return WalkState::Quit;
        }
        let language = collector.registry.detect_path(&path);
        let language_kind = language.map(|spec| spec.kind);
        let classification = classify(&path, language_kind, &collector.options.overrides);
        let file = DiscoveredFile {
            absolute: entry.path().to_path_buf(),
            bytes: metadata.len(),
            classification,
            language: language.map(|spec| spec.id.clone()),
            language_kind,
            mode: permission_mode(&metadata),
            path,
        };
        self.files.push(file);
        if self.files.len() == FILE_BATCH {
            self.flush();
        }
        WalkState::Continue
    }
}

impl Drop for Visitor<'_, '_> {
    fn drop(&mut self) {
        self.flush();
    }
}

/// Walks `root` and classifies every file.
///
/// Symbolic links are counted but never followed, version-control directories are
/// skipped, and results are sorted by path. When a stable tree exceeds the file
/// cap, selection follows a sorted per-directory walk rather than worker scheduling.
pub fn discover(
    root: &Path,
    options: &DiscoveryOptions,
    registry: &LanguageRegistry,
    cancel: &CancellationToken,
) -> Result<Discovery, DiscoveryError> {
    if !root.exists() {
        return Err(DiscoveryError::NotFound(root.to_path_buf()));
    }
    if !root.is_dir() {
        return Err(DiscoveryError::NotADirectory(root.to_path_buf()));
    }

    let mut overrides = OverrideBuilder::new(root);
    for pattern in &options.ignore_patterns {
        overrides
            .add(&format!("!{pattern}"))
            .map_err(|error| DiscoveryError::InvalidPattern {
                pattern: pattern.clone(),
                message: error.to_string(),
            })?;
    }
    let overrides = overrides
        .build()
        .map_err(|error| DiscoveryError::InvalidPattern {
            pattern: options.ignore_patterns.join(", "),
            message: error.to_string(),
        })?;

    let mut builder = WalkBuilder::new(root);
    builder
        .hidden(false)
        .parents(false)
        .git_global(false)
        .git_ignore(options.respect_gitignore)
        .git_exclude(options.respect_gitignore)
        .ignore(options.respect_gitignore)
        .require_git(false)
        .follow_links(false)
        .overrides(overrides)
        .threads(options.threads.max(1))
        .filter_entry(|entry| {
            let name = entry.file_name().to_string_lossy();
            !(entry.file_type().is_some_and(|t| t.is_dir())
                && VCS_DIRECTORIES.contains(&name.as_ref()))
        });

    let sequential = |builder: &WalkBuilder, collector: &Collector<'_>| {
        let mut visitor = Visitor::new(collector);
        for result in builder.build() {
            if matches!(visitor.visit(result), WalkState::Quit) {
                break;
            }
        }
    };
    let mut collector = Collector::new(root, options, registry, cancel);
    if options.threads <= 1 {
        // Preserve the no-thread path for targets like WASI.
        sequential(&builder, &collector);
    } else {
        builder.build_parallel().run(|| {
            let mut visitor = Visitor::new(&collector);
            Box::new(move |result| visitor.visit(result))
        });
    }
    if cancel.is_cancelled() {
        return Err(DiscoveryError::Cancelled);
    }
    if collector.truncated.load(Ordering::Relaxed) {
        // A capped subset depends on directory enumeration or worker scheduling.
        // Drop that pass before the ordered rewalk, so only one result is kept.
        collector = Collector::new(root, options, registry, cancel);
        builder.sort_by_file_path(|a, b| a.cmp(b));
        sequential(&builder, &collector);
    }
    let Collector {
        files,
        errors,
        symlinks,
        truncated,
        ..
    } = collector;

    if cancel.is_cancelled() {
        return Err(DiscoveryError::Cancelled);
    }
    let mut files = files.into_inner().unwrap_or_default();
    files.sort_by(|a, b| a.path.cmp(&b.path));
    files.truncate(options.max_files);
    let mut errors = errors.into_inner().unwrap_or_default();
    errors.sort();
    Ok(Discovery {
        files,
        symlinks: symlinks.into_inner(),
        truncated: truncated.into_inner(),
        errors,
        ignore_patterns: options.ignore_patterns.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use repodna_core::model::structure::FileCategory;
    use std::fs;

    fn write(root: &Path, path: &str, contents: &str) {
        let full = root.join(path);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(full, contents).unwrap();
    }

    fn walk(root: &Path, options: &DiscoveryOptions) -> Discovery {
        discover(
            root,
            options,
            LanguageRegistry::builtin(),
            &CancellationToken::new(),
        )
        .unwrap()
    }

    #[test]
    fn walks_sorted_and_respects_gitignore() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "src/main.rs", "fn main() {}\n");
        write(root, "src/lib.rs", "");
        write(root, ".gitignore", "build/\n*.log\n");
        write(root, "build/out.txt", "x");
        write(root, "debug.log", "x");
        write(root, ".github/workflows/ci.yml", "on: push\n");
        write(root, ".git/config", "[core]\n");
        write(root, "node_modules/x/index.js", "x");
        let options = DiscoveryOptions {
            ignore_patterns: vec!["node_modules/".into()],
            ..DiscoveryOptions::default()
        };
        let discovery = walk(root, &options);
        let paths: Vec<_> = discovery.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(
            paths,
            vec![
                ".github/workflows/ci.yml",
                ".gitignore",
                "src/lib.rs",
                "src/main.rs"
            ]
        );
        let main = discovery
            .files
            .iter()
            .find(|f| f.path == "src/main.rs")
            .unwrap();
        assert_eq!(main.language.as_deref(), Some("rust"));
        assert_eq!(main.classification.category, FileCategory::Source);
        assert_eq!(main.bytes, 13);
        assert!(!discovery.truncated);
    }

    #[test]
    fn one_thread_walks_like_many() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, ".gitignore", "*.log\nout/\n");
        write(root, "src/a.rs", "fn a() {}\n");
        write(root, "src/nested/.gitignore", "skip.rs\n");
        write(root, "src/nested/skip.rs", "");
        write(root, "src/nested/keep.rs", "");
        write(root, "out/x.txt", "x");
        write(root, "notes.log", "x");
        write(root, ".git/HEAD", "ref: refs/heads/main\n");
        write(root, "vendor/lib.js", "x");
        let options = |threads| DiscoveryOptions {
            ignore_patterns: vec!["vendor/".into()],
            threads,
            ..DiscoveryOptions::default()
        };
        let one = walk(root, &options(1));
        let many = walk(root, &options(4));
        let paths = |discovery: &Discovery| -> Vec<String> {
            discovery.files.iter().map(|f| f.path.clone()).collect()
        };
        assert_eq!(
            paths(&one),
            vec![
                ".gitignore",
                "src/a.rs",
                "src/nested/.gitignore",
                "src/nested/keep.rs"
            ]
        );
        assert_eq!(paths(&one), paths(&many));
        assert_eq!(one.files, many.files);
    }

    #[test]
    fn reports_incomplete_ignore_file_but_keeps_valid_rules() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join(".gitignore"), b"*.log\ndangling\\\n").unwrap();
        write(root, "debug.log", "excluded by valid prefix");
        write(root, "kept.txt", "included");
        for threads in [1, 4] {
            let discovery = walk(
                root,
                &DiscoveryOptions {
                    threads,
                    ..DiscoveryOptions::default()
                },
            );
            assert!(discovery.files.iter().any(|f| f.path == "kept.txt"));
            assert!(!discovery.files.iter().any(|f| f.path == "debug.log"));
            assert_eq!(discovery.errors, [".: could not apply all ignore rules"]);
        }
    }

    #[test]
    fn gitignore_can_be_disabled() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), ".gitignore", "*.log\n");
        write(dir.path(), "debug.log", "x");
        let options = DiscoveryOptions {
            respect_gitignore: false,
            ..DiscoveryOptions::default()
        };
        assert_eq!(walk(dir.path(), &options).files.len(), 2);
    }

    #[test]
    fn truncates_at_max_files() {
        let dir = tempfile::tempdir().unwrap();
        for index in 0..20 {
            write(dir.path(), &format!("f{index:02}.txt"), "x");
        }
        let options = DiscoveryOptions {
            max_files: 5,
            threads: 1,
            ..DiscoveryOptions::default()
        };
        let discovery = walk(dir.path(), &options);
        assert!(discovery.truncated);
        assert_eq!(discovery.files.len(), 5);
    }

    #[test]
    fn capped_selection_and_metadata_match_across_thread_counts() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for folder in (0..12).rev() {
            for file in (0..30).rev() {
                write(root, &format!("d{folder:02}/f{file:02}.rs"), "fn f() {}");
            }
            write(root, &format!("d{folder:02}/ignored.txt"), "not counted");
        }
        let options = |threads| DiscoveryOptions {
            max_files: 147,
            threads,
            ignore_patterns: vec!["*.txt".into()],
            ..DiscoveryOptions::default()
        };
        let one = walk(root, &options(1));
        assert!(one.truncated);
        assert_eq!(one.files.len(), 147);
        assert_eq!(one.files[0].path, "d00/f00.rs");
        assert_eq!(one.files[146].path, "d04/f26.rs");
        for threads in [2, 4, 8] {
            for _ in 0..3 {
                let many = walk(root, &options(threads));
                assert!(many.truncated);
                assert_eq!(many.files, one.files);
                assert_eq!(many.errors, one.errors);
                assert_eq!(many.symlinks, one.symlinks);
            }
        }
    }

    #[test]
    fn retains_partial_worker_batches_without_truncating_at_exact_cap() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for file in 0..333 {
            write(root, &format!("d{}/f{file:03}.rs", file % 13), "fn f() {}");
        }
        let options = |threads| DiscoveryOptions {
            max_files: 333,
            threads,
            ..DiscoveryOptions::default()
        };
        let one = walk(root, &options(1));
        let many = walk(root, &options(8));
        assert_eq!(many.files.len(), 333);
        assert_eq!(one.files, many.files);
        assert!(!many.truncated);
        assert!(!one.truncated);
    }

    // The Linux CI filesystem accepts non-UTF-8 byte names. APFS rejects our
    // fixture before discovery runs; core path tests exercise it in memory.
    #[cfg(target_os = "linux")]
    #[test]
    fn rejects_unrepresentable_paths_without_aliasing_valid_names() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for name in [&b"src\xff.rs"[..], b"src\xfe.rs"] {
            fs::write(root.join(OsStr::from_bytes(name)), "fn invalid() {}").unwrap();
        }
        write(root, "src�.rs", "fn valid() {}");
        let run = |threads| {
            walk(
                root,
                &DiscoveryOptions {
                    threads,
                    ..DiscoveryOptions::default()
                },
            )
        };
        let one = run(1);
        let many = run(4);
        assert_eq!(one.files, many.files);
        assert_eq!(one.errors, many.errors);
        assert_eq!(one.files.len(), 1);
        assert_eq!(one.files[0].path, "src�.rs");
        assert_eq!(one.errors.len(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn counts_but_does_not_follow_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        write(outside.path(), "secret.txt", "outside");
        write(dir.path(), "real.txt", "inside");
        std::os::unix::fs::symlink(outside.path(), dir.path().join("escape")).unwrap();
        std::os::unix::fs::symlink(dir.path().join("real.txt"), dir.path().join("alias.txt"))
            .unwrap();
        let discovery = walk(dir.path(), &DiscoveryOptions::default());
        let paths: Vec<_> = discovery.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, vec!["real.txt"]);
        assert_eq!(discovery.symlinks, 2);
    }

    #[test]
    fn reports_missing_roots_and_cancellation() {
        let missing = discover(
            Path::new("/definitely/missing/root"),
            &DiscoveryOptions::default(),
            LanguageRegistry::builtin(),
            &CancellationToken::new(),
        );
        assert!(matches!(missing, Err(DiscoveryError::NotFound(_))));
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "a.txt", "x");
        let token = CancellationToken::new();
        token.cancel();
        let cancelled = discover(
            dir.path(),
            &DiscoveryOptions::default(),
            LanguageRegistry::builtin(),
            &token,
        );
        assert!(matches!(cancelled, Err(DiscoveryError::Cancelled)));
    }
}
