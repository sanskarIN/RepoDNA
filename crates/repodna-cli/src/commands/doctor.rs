//! `repodna doctor`: checks the installation, storage, tools, and configuration, and with
//! `--export` writes a diagnostics bundle for bug reports. It never uses the network.

use repodna_app::{AppError, ErrorKind, load_config};
use repodna_core::config::AiProviderKind;
use repodna_core::model::metadata::SCHEMA_VERSION;
use repodna_git::GitRunner;
use repodna_parser::builtin_languages;
use repodna_plugin::discover;
use serde::Serialize;

use super::{Ctx, diagnostics, print, to_json};
use crate::cli::{AnalysisArgs, DoctorCmd};

/// Outcome of one check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Status {
    Ok,
    Warn,
    Fail,
}

#[derive(Debug, Serialize)]
struct Check {
    name: &'static str,
    status: Status,
    detail: String,
    #[serde(skip)]
    kind: ErrorKind,
}

fn check(name: &'static str, status: Status, detail: impl Into<String>, kind: ErrorKind) -> Check {
    Check {
        name,
        status,
        detail: detail.into(),
        kind,
    }
}

const MAX_PATH_ENTRIES: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PackageLayout {
    Other,
    MatchingNpm,
    DifferentNpm,
}

fn npm_layout(exe: &std::path::Path, os: &str, arch: &str) -> PackageLayout {
    let bin = exe.parent();
    let package = bin.and_then(std::path::Path::parent);
    if bin.and_then(std::path::Path::file_name) != Some(std::ffi::OsStr::new("bin"))
        || package
            .and_then(std::path::Path::parent)
            .and_then(std::path::Path::file_name)
            != Some(std::ffi::OsStr::new("@sanskarin"))
    {
        return PackageLayout::Other;
    }
    let package = package.and_then(std::path::Path::file_name);
    let Some((_, package_os, package_arch)) = [
        ("repodna-win32-x64", "windows", "x86_64"),
        ("repodna-win32-arm64", "windows", "aarch64"),
        ("repodna-linux-x64", "linux", "x86_64"),
        ("repodna-linux-arm64", "linux", "aarch64"),
        ("repodna-darwin-x64", "macos", "x86_64"),
        ("repodna-darwin-arm64", "macos", "aarch64"),
    ]
    .into_iter()
    .find(|(name, _, _)| package == Some(std::ffi::OsStr::new(name))) else {
        return PackageLayout::Other;
    };
    if (package_os, package_arch) == (os, arch) {
        PackageLayout::MatchingNpm
    } else {
        PackageLayout::DifferentNpm
    }
}

fn executable_context(
    exe: &std::path::Path,
    path: Option<&std::ffi::OsStr>,
    os: &str,
    arch: &str,
) -> (Status, String) {
    let (status, layout) = match npm_layout(exe, os, arch) {
        PackageLayout::Other => (Status::Ok, "no recognized npm package layout"),
        PackageLayout::MatchingNpm => (Status::Ok, "npm package layout matches compiled platform"),
        PackageLayout::DifferentNpm => (
            Status::Warn,
            "npm package layout differs from compiled platform",
        ),
    };
    let path_detail = if let Some(path) = path {
        let mut first = None;
        let mut count = 0;
        let mut entries = std::env::split_paths(path);
        for (index, entry) in entries.by_ref().take(MAX_PATH_ENTRIES).enumerate() {
            // Compare native path spellings without case-folding, canonicalizing,
            // traversing symlinks, or inspecting arbitrary PATH directories.
            if entry.is_absolute()
                && exe
                    .parent()
                    .is_some_and(|parent| entry.as_os_str() == parent.as_os_str())
            {
                first.get_or_insert(index + 1);
                count += 1;
            }
        }
        let truncated = if entries.next().is_some() {
            "; inspection capped at 1024 entries"
        } else {
            ""
        };
        match first {
            Some(index) => format!(
                "exact containing-directory spelling first at PATH entry {index} ({count} matches){truncated}"
            ),
            None => format!("no exact containing-directory spelling found on PATH{truncated}"),
        }
    } else {
        "PATH unavailable".to_owned()
    };
    (
        status,
        format!(
            "{os}/{arch}; {layout}; {path_detail}. Shell precedence and alternative binaries not checked"
        ),
    )
}

fn executable_check() -> Check {
    match std::env::current_exe() {
        Ok(exe) => {
            let path = std::env::var_os("PATH");
            let (status, detail) = executable_context(
                &exe,
                path.as_deref(),
                std::env::consts::OS,
                std::env::consts::ARCH,
            );
            check("executable context", status, detail, ErrorKind::External)
        }
        Err(_) => check(
            "executable context",
            Status::Warn,
            "running executable path unavailable; no discovery performed",
            ErrorKind::External,
        ),
    }
}

fn checks(ctx: &Ctx) -> Vec<Check> {
    let mut checks = vec![check(
        "version",
        Status::Ok,
        format!(
            "RepoDNA {} (artifact schema {SCHEMA_VERSION}, plugin api {})",
            env!("CARGO_PKG_VERSION"),
            repodna_plugin::PLUGIN_API
        ),
        ErrorKind::Internal,
    )];

    checks.push(executable_check());

    match ctx.paths.open_store() {
        Ok(store) => {
            match store.check() {
                Ok(problems) if problems.is_empty() => checks.push(check(
                    "storage",
                    Status::Ok,
                    format!(
                        "{} is readable and consistent",
                        ctx.paths.data_home.display()
                    ),
                    ErrorKind::Storage,
                )),
                Ok(problems) => {
                    let mut detail = problems.join(" ");
                    if !detail.contains("cache repair") {
                        detail.push_str(" Run `repodna cache repair`.");
                    }
                    checks.push(check("storage", Status::Warn, detail, ErrorKind::Storage));
                }
                Err(error) => checks.push(check(
                    "storage",
                    Status::Fail,
                    format!("{error}; run `repodna cache repair`"),
                    ErrorKind::Storage,
                )),
            }
            if let Ok(stats) = store.cache_stats() {
                checks.push(check(
                    "cache",
                    Status::Ok,
                    format!(
                        "{} file analyses cached ({})",
                        stats.entries,
                        repodna_report::text::bytes(stats.bytes)
                    ),
                    ErrorKind::Storage,
                ));
            }
        }
        Err(error) => checks.push(check(
            "storage",
            Status::Fail,
            format!("{}: {}", ctx.paths.data_home.display(), error.message),
            ErrorKind::Storage,
        )),
    }

    match GitRunner::detect() {
        Ok(git) => checks.push(check(
            "git",
            Status::Ok,
            git.version().to_owned(),
            ErrorKind::External,
        )),
        Err(error) => checks.push(check(
            "git",
            Status::Warn,
            format!("{error}; history analysis and cloning URLs are unavailable"),
            ErrorKind::External,
        )),
    }

    checks.push(check(
        "languages",
        Status::Ok,
        format!(
            "{} built-in language definitions",
            builtin_languages().len()
        ),
        ErrorKind::Internal,
    ));

    let options = ctx.config_options(&AnalysisArgs::default());
    let user = load_config(&ctx.paths, None, &options);
    match &user {
        Ok(loaded) => checks.push(check(
            "configuration",
            if loaded.warnings.is_empty() {
                Status::Ok
            } else {
                Status::Warn
            },
            if loaded.warnings.is_empty() {
                format!("valid ({})", loaded.sources.join(", "))
            } else {
                loaded.warnings.join("; ")
            },
            ErrorKind::Config,
        )),
        Err(error) => checks.push(check(
            "configuration",
            Status::Fail,
            error.message.clone(),
            ErrorKind::Config,
        )),
    }
    let cwd = std::path::Path::new(".");
    if repodna_core::config::PROJECT_CONFIG_FILES
        .iter()
        .any(|name| cwd.join(name).is_file())
    {
        match load_config(&ctx.paths, Some(cwd), &options) {
            Ok(loaded) => checks.push(check(
                "repository configuration",
                if loaded.warnings.is_empty() {
                    Status::Ok
                } else {
                    Status::Warn
                },
                if loaded.warnings.is_empty() {
                    "valid".to_owned()
                } else {
                    loaded.warnings.join("; ")
                },
                ErrorKind::Config,
            )),
            Err(error) => checks.push(check(
                "repository configuration",
                Status::Fail,
                error.message,
                ErrorKind::Config,
            )),
        }
    }

    if let Ok(loaded) = &user {
        let config = &loaded.config;
        if config.ai.provider == AiProviderKind::None {
            checks.push(check(
                "ai",
                Status::Ok,
                "off (optional; every other feature works without it)",
                ErrorKind::Config,
            ));
        } else {
            match repodna_app::explain::provider(config, false) {
                Ok(provider) => checks.push(check(
                    "ai",
                    Status::Ok,
                    format!(
                        "{} / {} at {} ({}; not contacted by this check)",
                        provider.id(),
                        provider.model(),
                        provider.destination(),
                        if provider.remote() { "remote" } else { "local" }
                    ),
                    ErrorKind::Config,
                )),
                Err(error) => {
                    checks.push(check("ai", Status::Warn, error.message, ErrorKind::Config))
                }
            }
        }
        let dirs = ctx.paths.plugin_dirs(&config.plugins.directories, &[]);
        let discovery = discover(&dirs);
        let mut problems = Vec::new();
        for name in &config.plugins.enabled {
            match discovery.get(name) {
                None => problems.push(format!("`{name}` is enabled but was not found")),
                Some(plugin) if !plugin.problems.is_empty() => {
                    problems.push(format!("`{name}`: {}", plugin.problems.join("; ")));
                }
                Some(_) => {}
            }
        }
        checks.push(check(
            "plugins",
            if problems.is_empty() {
                Status::Ok
            } else {
                Status::Warn
            },
            if problems.is_empty() {
                format!(
                    "{} found, {} enabled",
                    discovery.plugins.len(),
                    config.plugins.enabled.len()
                )
            } else {
                problems.join("; ")
            },
            ErrorKind::Config,
        ));
    }

    checks.push(check(
        "network",
        Status::Ok,
        "not checked: RepoDNA uses the network only to clone URLs you pass and to reach AI providers you configure",
        ErrorKind::External,
    ));
    checks
}

/// Runs `repodna doctor`.
pub fn run(ctx: &Ctx, cmd: &DoctorCmd) -> Result<(), AppError> {
    let checks = checks(ctx);
    if cmd.json {
        print(&to_json(&checks)?)?;
    } else {
        let mut out = String::new();
        for c in &checks {
            let symbol = match c.status {
                Status::Ok => ctx.out.green("✓"),
                Status::Warn => ctx.out.yellow("!"),
                Status::Fail => ctx.out.red("✗"),
            };
            out.push_str(&format!("{symbol} {:<26}{}\n", c.name, c.detail));
        }
        print(&out)?;
    }
    if let Some(path) = &cmd.export {
        let results =
            serde_json::to_value(&checks).map_err(|error| AppError::internal(error.to_string()))?;
        diagnostics::export(ctx, results, path, cmd.force)?;
        ctx.note(&format!(
            "Wrote diagnostics to {}. They contain no source code, and your home directory is shown as ~; read them before you share them.",
            path.display()
        ));
    }
    let failed: Vec<&Check> = checks.iter().filter(|c| c.status == Status::Fail).collect();
    match failed.first() {
        Some(first) => Err(AppError::new(
            first.kind,
            format!(
                "{} check{} failed: {}",
                failed.len(),
                if failed.len() == 1 { "" } else { "s" },
                failed.iter().map(|c| c.name).collect::<Vec<_>>().join(", ")
            ),
        )),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn executable_context_is_lexical_bounded_and_redacted() {
        let root = if cfg!(windows) { "C:\\" } else { "/" };
        let exe = PathBuf::from(root)
            .join("private folder 雪")
            .join("@sanskarin")
            .join("repodna-win32-arm64")
            .join("bin")
            .join("repodna.exe");
        let parent = exe.parent().unwrap();
        let other = PathBuf::from(root).join("other");
        let path = std::env::join_paths([other.as_path(), parent, parent]).unwrap();
        let (status, detail) = executable_context(&exe, Some(&path), "windows", "aarch64");
        assert_eq!(status, Status::Ok);
        assert!(detail.contains("matches compiled platform"));
        assert!(detail.contains("PATH entry 2 (2 matches)"));
        assert!(detail.contains("Shell precedence"));
        assert!(!detail.contains("private folder"));
        assert!(!detail.contains('雪'));

        let (status, detail) = executable_context(&exe, None, "windows", "x86_64");
        assert_eq!(status, Status::Warn);
        assert!(detail.contains("differs from compiled platform"));
        assert!(detail.contains("PATH unavailable"));

        let path = std::env::join_paths(
            std::iter::repeat_n(other.as_path(), MAX_PATH_ENTRIES).chain([parent]),
        )
        .unwrap();
        let (_, detail) = executable_context(&exe, Some(&path), "windows", "aarch64");
        assert!(detail.contains("no exact containing-directory spelling"));
        assert!(detail.contains("capped at 1024"));
    }
}
