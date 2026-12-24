//! `repodna compare`.

use repodna_app::AppError;
use repodna_report::compare::{blocks, html_comparison, json_comparison, markdown_comparison};
use repodna_report::{apply_privacy, compare};

use super::{Ctx, to_json};
use crate::cli::{CompareCmd, CompareFormat, PrivacyArg};
use crate::render::terminal;
use crate::term::width;

/// Runs `repodna compare`.
pub fn run(ctx: &Ctx, cmd: &CompareCmd) -> Result<(), AppError> {
    if cmd.architecture_edges {
        return run_architecture_edges(ctx, cmd);
    }
    let mut artifacts = Vec::with_capacity(cmd.targets.len());
    for target in &cmd.targets {
        let loaded = ctx.load(target, &cmd.analysis)?;
        artifacts.push(apply_privacy(&loaded.dna, cmd.privacy.into()));
    }
    let comparison = compare(&artifacts);
    let text = match cmd.format {
        CompareFormat::Text => terminal(&blocks(&comparison, false), ctx.out, width()),
        CompareFormat::Markdown => markdown_comparison(&comparison),
        CompareFormat::Json => to_json(&json_comparison(&comparison))?,
        CompareFormat::Html => html_comparison(&comparison, cmd.theme.into(), true),
    };
    ctx.emit(cmd.output.as_ref(), &text, cmd.force)
}

const GRAPH_ARTIFACT_MAX_BYTES: u64 = 32 * 1024 * 1024;
const GRAPH_OUTPUT_ROWS: usize = 1_000;

fn read_graph_snapshot(
    ctx: &Ctx,
    target: &str,
) -> Result<repodna_core::model::artifact::RepositoryDna, AppError> {
    use std::{fs, io::Read, path::Path};

    let path = Path::new(target);
    let invalid = || {
        AppError::input(
            "architecture-edge comparison requires readable local regular artifact files",
        )
    };
    if target.contains("://") {
        return Err(invalid());
    }
    #[cfg(windows)]
    if let Some(std::path::Component::Prefix(prefix)) = path.components().next() {
        // Permit drive letters, not UNC, device or verbatim path namespaces.
        if !matches!(prefix.kind(), std::path::Prefix::Disk(_)) {
            return Err(invalid());
        }
    }
    let entry = fs::symlink_metadata(path).map_err(|_| invalid())?;
    if !entry.file_type().is_file() {
        return Err(invalid());
    }
    if entry.len() > GRAPH_ARTIFACT_MAX_BYTES {
        return Err(AppError::input(
            "architecture artifact exceeds the 32 MiB input limit",
        ));
    }
    let file = fs::File::open(path).map_err(|_| invalid())?;
    let opened = file.metadata().map_err(|_| invalid())?;
    if !opened.is_file() {
        return Err(invalid());
    }
    let mut text = String::new();
    file.take(GRAPH_ARTIFACT_MAX_BYTES + 1)
        .read_to_string(&mut text)
        .map_err(|_| AppError::input("could not read a UTF-8 local architecture artifact"))?;
    if text.len() as u64 > GRAPH_ARTIFACT_MAX_BYTES {
        return Err(AppError::input(
            "architecture artifact exceeds the 32 MiB input limit",
        ));
    }
    let snapshot = repodna_core::io::parse_artifact(&text)
        .map_err(|error| AppError::input(format!("invalid architecture artifact: {error}")))?;
    for warning in snapshot.warnings {
        ctx.warn(&warning);
    }
    Ok(snapshot.artifact)
}

fn run_architecture_edges(ctx: &Ctx, cmd: &CompareCmd) -> Result<(), AppError> {
    use repodna_architecture::compare::{CompareError, compare_recorded_edges};

    let [before, after] = cmd.targets.as_slice() else {
        return Err(AppError::usage(
            "--architecture-edges requires exactly two artifact files",
        ));
    };
    if !matches!(cmd.format, CompareFormat::Json) {
        return Err(AppError::usage(
            "--architecture-edges requires --format json",
        ));
    }
    if cmd.privacy != PrivacyArg::Local {
        return Err(AppError::usage(
            "--architecture-edges includes recorded endpoint names and supports only --privacy local",
        ));
    }
    let before = read_graph_snapshot(ctx, before)?;
    let after = read_graph_snapshot(ctx, after)?;
    let comparison =
        compare_recorded_edges(&before, &after, GRAPH_OUTPUT_ROWS).map_err(|error| {
            AppError::input(match error {
                CompareError::TooManyEdges => {
                    "architecture comparison exceeds 100,000 edges per artifact"
                }
                CompareError::EndpointBudgetExceeded => {
                    "architecture comparison exceeds the endpoint size budget"
                }
            })
        })?;
    ctx.emit(cmd.output.as_ref(), &to_json(&comparison)?, cmd.force)
}
