//! Native CLI adapter for snapshot-bound static impact.

use std::io::Read;
use std::path::{Path, PathBuf};

use repodna_app::{AppError, Source};
use repodna_architecture::impact::{
    Dependent, ImpactError, ImpactOptions, ImpactReport, MAX_CHANGES, Projection, analyze_impact,
};
use repodna_core::CancellationToken;
use repodna_engine::EngineError;
use repodna_git::{GitError, GitRunner, repository_root, runner::validate_revision};
use repodna_report::doc::Blocks;
use repodna_report::markdown;
use serde::Serialize;

use super::{Ctx, print, to_json};
use crate::cli::{ImpactCmd, ViewFormat};
use crate::render::terminal;
use crate::term::width;

const MAX_GIT_OUTPUT: u64 = 8 * 1024 * 1024;
const EXPLICIT_HINT: &str =
    "Use repeatable --changed paths for an explicitly selected artifact or worktree snapshot.";

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
enum Changes {
    Explicit,
    #[serde(rename_all = "camelCase")]
    Git {
        base_commit: String,
        head_commit: String,
    },
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Output {
    change_source: Changes,
    #[serde(flatten)]
    impact: ImpactReport,
}

struct GitSnapshot {
    runner: GitRunner,
    root: PathBuf,
    base: String,
    head: String,
    paths: Vec<String>,
}

fn git_error(error: GitError) -> AppError {
    EngineError::Git(error).into()
}

fn fully_qualified(text: &str) -> bool {
    matches!(text.len(), 40 | 64) && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn resolve_commit(
    runner: &GitRunner,
    root: &Path,
    name: &str,
    cancel: &CancellationToken,
) -> Result<String, AppError> {
    validate_revision(name).map_err(|_| AppError::usage("invalid Git base revision"))?;
    let revision = format!("{name}^{{commit}}");
    let oid = runner
        .text(
            root,
            &["rev-parse", "--verify", "--end-of-options", &revision],
            cancel,
        )
        .map_err(git_error)?;
    if !fully_qualified(&oid) {
        return Err(AppError::input(
            "Git did not return an exact commit identifier",
        ));
    }
    Ok(oid)
}

fn verify_clean(
    runner: &GitRunner,
    root: &Path,
    head: &str,
    cancel: &CancellationToken,
) -> Result<(), AppError> {
    let before = resolve_commit(runner, root, "HEAD", cancel)?;
    let mut any = [0];
    let mut dirty = false;
    runner
        .stream(
            Some(root),
            &[
                "status",
                "--porcelain=v1",
                "-z",
                "--untracked-files=normal",
                "--ignore-submodules=none",
            ],
            cancel,
            |reader| {
                dirty = reader.read(&mut any).map_err(GitError::Io)? != 0;
                Ok(())
            },
        )
        .map_err(git_error)?;
    if dirty || before != head || resolve_commit(runner, root, "HEAD", cancel)? != head {
        return Err(AppError::input(
            "Git impact requires a clean worktree at the analyzed HEAD at both verification checkpoints",
        )
        .with_hint(EXPLICIT_HINT));
    }
    Ok(())
}

fn decode_paths(bytes: &[u8]) -> Result<Vec<String>, GitError> {
    let malformed =
        || GitError::Parse("invalid or unsupported Git change path encoding".to_owned());
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    let b = bytes.strip_suffix(&[0]).ok_or_else(malformed)?;
    let mut paths = Vec::new();
    for path in b.split(|&byte| byte == 0) {
        let path = std::str::from_utf8(path).map_err(|_| malformed())?;
        // Git names may contain literal backslashes on Unix; a portable artifact
        // cannot distinguish these from separators. Never silently alias one.
        if path.is_empty()
            || path.len() > 4096
            || path.contains('\\')
            || path.chars().any(char::is_control)
        {
            return Err(malformed());
        }
        if paths.len() == MAX_CHANGES {
            return Err(GitError::Parse(
                "too many changed paths for one impact query".to_owned(),
            ));
        }
        paths.push(path.to_owned());
    }
    Ok(paths)
}

fn git_snapshot(
    target: &str,
    base: &str,
    cancel: &CancellationToken,
) -> Result<GitSnapshot, AppError> {
    let path = Path::new(target);
    if !path.is_dir() {
        return Err(AppError::usage(
            "--git-base accepts only a local Git worktree directory",
        ));
    }
    let runner = GitRunner::detect().map_err(git_error)?;
    let root = repository_root(&runner, path, cancel)
        .map_err(git_error)?
        .ok_or_else(|| AppError::input("no Git worktree found for --git-base"))?;
    let canonical = |path: &Path| {
        path.canonicalize()
            .map_err(|_| AppError::input("could not canonicalize the selected Git root"))
    };
    if canonical(path)? != canonical(&root)? {
        return Err(AppError::input(
            "--git-base requires the top-level Git worktree directory",
        ));
    }
    let head = resolve_commit(&runner, &root, "HEAD", cancel)?;
    let base = resolve_commit(&runner, &root, base, cancel)?;
    verify_clean(&runner, &root, &head, cancel)?;
    let mut paths = Vec::new();
    runner
        .stream(
            Some(&root),
            &[
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--no-renames",
                "--no-relative",
                "--name-only",
                "-z",
                &base,
                &head,
                "--",
            ],
            cancel,
            |reader| {
                let mut bytes = Vec::new();
                reader
                    .take(MAX_GIT_OUTPUT + 1)
                    .read_to_end(&mut bytes)
                    .map_err(GitError::Io)?;
                if bytes.len() as u64 > MAX_GIT_OUTPUT {
                    return Err(GitError::Parse(
                        "Git change list exceeds impact byte limit".to_owned(),
                    ));
                }
                paths = decode_paths(&bytes)?;
                Ok(())
            },
        )
        .map_err(git_error)?;
    Ok(GitSnapshot {
        runner,
        root,
        base,
        head,
        paths,
    })
}

fn format_dependent(row: &Dependent) -> String {
    let marker = if row.potential_test {
        "; potential test"
    } else {
        ""
    };
    let mut path = row.id.clone();
    for step in &row.witness {
        let line = step
            .line
            .map_or_else(String::new, |line| format!(", line {line}"));
        path.push_str(&format!(" -> {} ({:?}{line})", step.to, step.confidence));
    }
    format!(
        "{}: {:?}, {} hop(s), {:?}{marker}. {path}",
        row.id, row.kind, row.distance, row.confidence
    )
}

fn projection(blocks: &mut Blocks, title: &str, rows: &Projection) {
    blocks.heading(3, title, None);
    blocks.text(format!(
        "{} seed(s), {} observed dependent(s), {} potential test file(s); {} omitted{}.",
        rows.seeds,
        rows.matched,
        rows.potential_tests,
        rows.omitted,
        if rows.depth_limited {
            "; a captured edge extends beyond the depth limit"
        } else {
            ""
        },
    ));
    if rows.byte_limited {
        blocks.text("Witness or cycle output reached its byte budget.");
    }
    for row in &rows.dependents {
        blocks.text(format_dependent(row));
    }
    for cycle in &rows.cycles {
        blocks.text(format!(
            "Cyclic component ({}): {}",
            cycle.member_count,
            cycle.members.join(", ")
        ));
    }
    if rows.cycles_omitted != 0 {
        blocks.text(format!(
            "{} additional cyclic component(s) omitted.",
            rows.cycles_omitted
        ));
    }
}

/// Runs the native impact command without changing the analyzed repository.
pub fn run(ctx: &Ctx, cmd: &ImpactCmd) -> Result<(), AppError> {
    let git = cmd
        .git_base
        .as_ref()
        .map(|base| git_snapshot(&cmd.target, base, &ctx.cancel))
        .transpose()?;
    let loaded = ctx.load(&cmd.target, &cmd.analysis)?;
    if let Some(snapshot) = &git {
        if !matches!(loaded.source, Source::Fresh(_))
            || loaded.dna.analysis_metadata.revision.as_deref() != Some(snapshot.head.as_str())
            || loaded.dna.analysis_metadata.dirty != Some(false)
        {
            return Err(AppError::input(
                "analysis metadata does not identify the selected clean Git HEAD",
            )
            .with_hint(EXPLICIT_HINT));
        }
        verify_clean(
            &snapshot.runner,
            &snapshot.root,
            &snapshot.head,
            &ctx.cancel,
        )?;
    }
    let impact = analyze_impact(
        &loaded.dna,
        git.as_ref()
            .map_or(cmd.changed.as_slice(), |git| git.paths.as_slice()),
        ImpactOptions {
            max_depth: cmd.max_depth as usize,
            max_results: cmd.max_results as usize,
        },
        &ctx.cancel,
    )
    .map_err(|error| match error {
        ImpactError::Cancelled => AppError::cancelled(),
        ImpactError::GraphLimit => AppError::input(error.to_string()),
        _ => AppError::usage(error.to_string()),
    })?;
    let change_source = git.map_or(Changes::Explicit, |git| Changes::Git {
        base_commit: git.base,
        head_commit: git.head,
    });
    if cmd.format == ViewFormat::Json {
        return print(&to_json(&Output {
            change_source,
            impact,
        })?);
    }
    let mut blocks = Blocks::default();
    blocks.heading(2, "Potential change impact", None);
    if let Changes::Git {
        base_commit,
        head_commit,
    } = &change_source
    {
        blocks.text(format!(
            "Committed Git changes: {base_commit} to {head_commit}."
        ));
    }
    blocks.text(impact.methodology);
    blocks.text(format!(
        "Architecture: {}; structure: {}; file edges truncated: {}; structure truncated: {}; rejected records: {}.",
        impact.architecture_status.label(), impact.structure_status.label(),
        impact.file_edges_truncated, impact.structure_truncated, impact.rejected_records,
    ));
    for row in &impact.changes {
        let module = row.module.as_deref().unwrap_or("unmapped");
        blocks.text(format!(
            "Changed: {} ({:?}; module: {module})",
            row.path, row.observation
        ));
    }
    projection(&mut blocks, "File impact", &impact.files);
    projection(&mut blocks, "Module impact", &impact.modules);
    match cmd.format {
        ViewFormat::Markdown => print(&markdown::render(&blocks)),
        _ => print(&terminal(&blocks, ctx.out, width())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nul_path_reader_preserves_spaces_and_unicode_without_aliasing() {
        let raw = "src/with space.ts\0src/नमस्ते.ts\0";
        assert_eq!(
            decode_paths(raw.as_bytes()).expect("valid"),
            ["src/with space.ts", "src/नमस्ते.ts"]
        );
        assert!(decode_paths(&[]).expect("empty").is_empty());
        for invalid in [
            b"no-ending".as_slice(),
            b"bad\\path\0",
            b"bad\npath\0",
            b"\xff\0",
            b"\0",
        ] {
            assert!(decode_paths(invalid).is_err());
        }
    }
}
