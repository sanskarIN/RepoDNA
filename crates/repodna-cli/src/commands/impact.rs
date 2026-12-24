//! Native CLI adapter for snapshot-bound static impact.

use std::collections::BTreeSet;
use std::io::Read;
use std::path::{Path, PathBuf};

use repodna_app::{AppError, Source};
use repodna_architecture::impact::{
    ChangeObservation, Dependent, ImpactError, ImpactOptions, ImpactReport, MAX_CHANGES,
    Projection, analyze_impact,
};
use repodna_core::CancellationToken;
use repodna_core::config::ReportTheme;
use repodna_core::model::architecture::EdgeKind;
use repodna_core::paths::normalize_relative;
use repodna_engine::EngineError;
use repodna_git::{GitError, GitRunner, repository_root, runner::validate_revision};
use repodna_report::doc::{Blocks, Inline};
use repodna_report::text::csv_field;
use repodna_report::{html, markdown};
use serde::Serialize;

use super::{Ctx, print, to_json};
use crate::cli::{ImpactCmd, ImpactFormat};
use crate::render::terminal;
use crate::term::width;

const MAX_GIT_OUTPUT: u64 = 8 * 1024 * 1024;
// Limit Git's quadratic inexact rename/copy matching on large commits. Exact
// matches may still be reported after the inexact budget is exceeded.
const GIT_RENAME_THRESHOLD_PERCENT: u8 = 50;
const GIT_RENAME_INEXACT_LIMIT: u16 = 256;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RenameDetection {
    similarity_threshold_percent: u8,
    inexact_candidate_limit: u16,
    inexact_phase_completion: &'static str,
    absence_proves_no_rename: bool,
}

const RENAME_DETECTION: RenameDetection = RenameDetection {
    similarity_threshold_percent: GIT_RENAME_THRESHOLD_PERCENT,
    inexact_candidate_limit: GIT_RENAME_INEXACT_LIMIT,
    inexact_phase_completion: "unknown",
    absence_proves_no_rename: false,
};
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
        records: Vec<GitChange>,
        rename_detection: RenameDetection,
    },
}

#[derive(Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
enum GitChange {
    Added {
        path: String,
    },
    Deleted {
        path: String,
    },
    Modified {
        path: String,
    },
    TypeChanged {
        path: String,
    },
    Renamed {
        old_path: String,
        new_path: String,
        similarity: u8,
    },
    Copied {
        old_path: String,
        new_path: String,
        similarity: u8,
    },
}

impl GitChange {
    // Both rename endpoints are observations of the selected HEAD graph, not
    // baseline identities. A copy source is not itself a change.
    fn head_query_paths(&self) -> [Option<&str>; 2] {
        match self {
            Self::Added { path }
            | Self::Deleted { path }
            | Self::Modified { path }
            | Self::TypeChanged { path } => [Some(path), None],
            Self::Renamed {
                old_path, new_path, ..
            } => [Some(new_path), Some(old_path)],
            Self::Copied { new_path, .. } => [Some(new_path), None],
        }
    }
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
    records: Vec<GitChange>,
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

fn malformed_change() -> GitError {
    GitError::Parse("invalid or unsupported Git name-status record".to_owned())
}

fn git_path(field: Option<&[u8]>) -> Result<String, GitError> {
    let path =
        std::str::from_utf8(field.ok_or_else(malformed_change)?).map_err(|_| malformed_change())?;
    // Never treat literal backslashes or normalized aliases as Git path identity.
    if path.is_empty()
        || path.len() > 4096
        || path.contains('\\')
        || path.chars().any(char::is_control)
        || normalize_relative(path).as_deref() != Some(path)
    {
        return Err(malformed_change());
    }
    Ok(path.to_owned())
}

fn decode_changes(bytes: &[u8]) -> Result<Vec<GitChange>, GitError> {
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    let body = bytes.strip_suffix(&[0]).ok_or_else(malformed_change)?;
    let mut fields = body.split(|&byte| byte == 0);
    let mut records = Vec::new();
    while let Some(status) = fields.next() {
        if records.len() == MAX_CHANGES {
            return Err(GitError::Parse(
                "too many Git change records for one impact query".to_owned(),
            ));
        }
        let path = git_path(fields.next())?;
        let record = match status {
            b"A" => GitChange::Added { path },
            b"D" => GitChange::Deleted { path },
            b"M" => GitChange::Modified { path },
            b"T" => GitChange::TypeChanged { path },
            [kind @ (b'R' | b'C'), digits @ ..]
                if digits.len() == 3 && digits.iter().all(u8::is_ascii_digit) =>
            {
                let similarity = (digits[0] - b'0') as u16 * 100
                    + (digits[1] - b'0') as u16 * 10
                    + (digits[2] - b'0') as u16;
                let new_path = git_path(fields.next())?;
                if similarity > 100 || path == new_path {
                    return Err(malformed_change());
                }
                if *kind == b'R' {
                    GitChange::Renamed {
                        old_path: path,
                        new_path,
                        similarity: similarity as u8,
                    }
                } else {
                    GitChange::Copied {
                        old_path: path,
                        new_path,
                        similarity: similarity as u8,
                    }
                }
            }
            _ => return Err(malformed_change()),
        };
        records.push(record);
    }
    records.sort_unstable();
    Ok(records)
}

fn git_query_paths(records: &[GitChange]) -> Result<Vec<String>, GitError> {
    let paths = records
        .iter()
        .flat_map(GitChange::head_query_paths)
        .flatten()
        .collect::<BTreeSet<_>>();
    if paths.len() > MAX_CHANGES {
        return Err(GitError::Parse(
            "too many changed endpoints for one impact query".to_owned(),
        ));
    }
    Ok(paths.into_iter().map(str::to_owned).collect())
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
    let runner = GitRunner::detect()
        .map_err(git_error)?
        .with_local_objects_only();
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
    let mut records = Vec::new();
    runner
        .stream(
            Some(&root),
            &[
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                &format!("--find-renames={GIT_RENAME_THRESHOLD_PERCENT}%"),
                &format!("-l{GIT_RENAME_INEXACT_LIMIT}"),
                "--no-relative",
                "--ignore-submodules=none",
                "--name-status",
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
                records = decode_changes(&bytes)?;
                Ok(())
            },
        )
        .map_err(git_error)?;
    let paths = git_query_paths(&records).map_err(git_error)?;
    Ok(GitSnapshot {
        runner,
        root,
        base,
        head,
        paths,
        records,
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

const IMPACT_CSV_BYTE_LIMIT: usize = 32 * 1024 * 1024;
const IMPACT_CSV_HEADER: [&str; 14] = [
    "record",
    "view",
    "dependent",
    "distance",
    "confidence",
    "seed",
    "edge_index",
    "from",
    "to",
    "edge_confidence",
    "edge_kind",
    "line",
    "supporting_file_edges",
    "message",
];

fn safe_impact_csv_field(value: &str) -> String {
    // The common helper protects immediate formula prefixes. Also guard prefixes
    // that a spreadsheet might expose when it strips leading whitespace or BOMs.
    let trimmed = value.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    if trimmed.len() < value.len() && trimmed.starts_with(['=', '+', '-', '@']) {
        csv_field(&format!("'{value}"))
    } else {
        csv_field(value)
    }
}

struct ImpactCsv {
    text: String,
    byte_limit: usize,
}

impl ImpactCsv {
    fn row(&mut self, fields: [&str; 14]) -> Result<(), AppError> {
        let row = fields.map(safe_impact_csv_field).join(",");
        let exceeds_limit =
            self.text.len().saturating_add(row.len()).saturating_add(2) > self.byte_limit;
        if exceeds_limit {
            return Err(AppError::input(
                "impact CSV exceeds the 32 MiB output limit; decrease --max-results or --max-depth",
            ));
        }
        self.text.push_str(&row);
        self.text.push_str("\r\n");
        Ok(())
    }

    fn message(&mut self, view: &str, message: &str) -> Result<(), AppError> {
        self.row([
            "message", view, "", "", "", "", "", "", "", "", "", "", "", message,
        ])
    }
}

fn csv_edge_kind(kind: Option<EdgeKind>) -> &'static str {
    match kind {
        Some(EdgeKind::Import) => "import",
        Some(EdgeKind::Include) => "include",
        Some(EdgeKind::Module) => "module",
        Some(EdgeKind::Reference) => "reference",
        Some(EdgeKind::Package) => "package",
        None => "",
    }
}

fn impact_csv(
    impact: &ImpactReport,
    source: &Changes,
    cancel: &CancellationToken,
) -> Result<String, AppError> {
    let mut csv = ImpactCsv {
        text: String::new(),
        byte_limit: IMPACT_CSV_BYTE_LIMIT,
    };
    csv.row(IMPACT_CSV_HEADER)?;
    let scope = match source {
        Changes::Explicit => "Explicit changed paths on the selected snapshot.".to_owned(),
        Changes::Git {
            base_commit,
            head_commit,
            ..
        } => format!(
            "Git commit range {base_commit} to {head_commit}; witnesses describe HEAD only, not baseline dependents. Rename detection is heuristic and its inexact coverage is unknown."
        ),
    };
    csv.message("", &scope)?;
    csv.message("", impact.methodology)?;
    let unobserved = impact
        .changes
        .iter()
        .filter(|row| row.observation == ChangeObservation::Unobserved)
        .count();
    csv.message("", &format!(
        "Architecture: {}; inventory: {}; file-edge truncation: {}; inventory truncation: {}; rejected records: {}; unobserved changed paths: {} of {}; depth limit: {}; result limit per view: {}. Empty or partial results are not proof of no impact.",
        impact.architecture_status.label(), impact.structure_status.label(),
        impact.file_edges_truncated, impact.structure_truncated, impact.rejected_records,
        unobserved, impact.changes.len(), impact.options.max_depth, impact.options.max_results,
    ))?;

    for (view, projection) in [("file", &impact.files), ("module", &impact.modules)] {
        csv.message(view, &format!(
            "{} matched dependents; {} omitted; depth limited: {}; output-byte limited: {}. CSV contains witness edges, not cycle member inventories or undiscovered dependencies.",
            projection.matched, projection.omitted, projection.depth_limited, projection.byte_limited,
        ))?;
        for dependent in &projection.dependents {
            let distance = dependent.distance.to_string();
            for (index, edge) in dependent.witness.iter().enumerate() {
                cancel.check().map_err(|_| AppError::cancelled())?;
                let edge_index = (index + 1).to_string();
                let line = edge.line.map_or_else(String::new, |x| x.to_string());
                let supporting_edges = edge
                    .supporting_file_edges
                    .map_or_else(String::new, |x| x.to_string());
                csv.row([
                    "witness",
                    view,
                    &dependent.id,
                    &distance,
                    dependent.confidence.label(),
                    &dependent.seed,
                    &edge_index,
                    &edge.from,
                    &edge.to,
                    edge.confidence.label(),
                    csv_edge_kind(edge.kind),
                    &line,
                    &supporting_edges,
                    "",
                ])?;
            }
        }
    }
    cancel.check().map_err(|_| AppError::cancelled())?;
    Ok(csv.text)
}

fn impact_html(blocks: &Blocks) -> String {
    let version = env!("CARGO_PKG_VERSION");
    html::render(
        blocks,
        &html::Page {
            title: "Potential change impact - RepoDNA".to_owned(),
            theme: ReportTheme::Professional,
            footer: vec![Inline::Text(format!("Generated by RepoDNA {version}."))],
            signature: serde_json::json!({
                "generatedBy": "RepoDNA",
                "toolVersion": version,
                "reportKind": "change-impact",
                "impactSchemaVersion": 1,
            })
            .to_string(),
            version: version.to_owned(),
        },
    )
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
        records: git.records,
        rename_detection: RENAME_DETECTION,
    });
    if cmd.format == ImpactFormat::Csv {
        return print(&impact_csv(&impact, &change_source, &ctx.cancel)?);
    }
    if cmd.format == ImpactFormat::Json {
        return print(&to_json(&Output {
            change_source,
            impact,
        })?);
    }
    let mut blocks = Blocks::default();
    let html_output = cmd.format == ImpactFormat::Html;
    blocks.heading(
        if html_output { 1 } else { 2 },
        "Potential change impact",
        html_output.then_some("impact"),
    );
    if html_output {
        blocks.caution(
            "Static recorded evidence only. Missing or partial observations do not establish no impact, and witnesses do not predict runtime behavior. This local report can contain repository-relative paths.",
        );
        match &change_source {
            Changes::Explicit => blocks.note("Explicit changed paths on the selected snapshot; there is no baseline comparison."),
            Changes::Git { .. } => blocks.note(
                "Git range describes committed changes. Witnesses come from HEAD only; baseline dependents are not included.",
            ),
        }
    }
    if let Changes::Git {
        base_commit,
        head_commit,
        records,
        rename_detection,
    } = &change_source
    {
        blocks.text(format!(
            "Committed Git changes: {base_commit} to {head_commit}."
        ));
        blocks.text(format!(
            "Git rename detection uses a {}% similarity threshold and a {}-candidate limit. Inexact matching completion is unknown; no reported rename does not prove no rename occurred.",
            rename_detection.similarity_threshold_percent, rename_detection.inexact_candidate_limit,
        ));
        let mut has_old_endpoint = false;
        for record in records {
            match record {
                GitChange::Renamed {
                    old_path,
                    new_path,
                    similarity,
                }
                | GitChange::Copied {
                    old_path,
                    new_path,
                    similarity,
                } => {
                    has_old_endpoint = true;
                    let kind = if matches!(record, GitChange::Renamed { .. }) {
                        "Renamed"
                    } else {
                        "Copied"
                    };
                    blocks.text(format!(
                        "{kind}: {old_path} -> {new_path} (Git similarity {similarity}%)."
                    ));
                }
                GitChange::Added { path } => blocks.text(format!("Added: {path}")),
                GitChange::Deleted { path } => {
                    has_old_endpoint = true;
                    blocks.text(format!("Deleted: {path}"));
                }
                GitChange::Modified { path } => blocks.text(format!("Modified: {path}")),
                GitChange::TypeChanged { path } => blocks.text(format!("Type changed: {path}")),
            }
        }
        if has_old_endpoint {
            blocks.text("Impact traces HEAD evidence only; baseline dependents are unavailable.");
        }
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
        ImpactFormat::Markdown => print(&markdown::render(&blocks)),
        ImpactFormat::Html => print(&impact_html(&blocks)),
        _ => print(&terminal(&blocks, ctx.out, width())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn impact_csv_quotes_unicode_and_guards_spreadsheet_prefixes() {
        let mut csv = ImpactCsv {
            text: String::new(),
            byte_limit: 256,
        };
        csv.row([
            "witness",
            "file",
            "src/雪,\"x\".ts",
            "1",
            "High",
            "=seed.ts",
            "1",
            " +from.ts",
            "@to.ts",
            "High",
            "import",
            "3",
            "",
            "",
        ])
        .unwrap();
        assert_eq!(
            csv.text,
            "witness,file,\"src/雪,\"\"x\"\".ts\",1,High,'=seed.ts,1,' +from.ts,'@to.ts,High,import,3,,\r\n"
        );
        assert_eq!(safe_impact_csv_field("\u{feff} -value"), "'\u{feff} -value");
    }

    #[test]
    fn impact_csv_does_not_write_a_partial_record_on_budget_failure() {
        let mut csv = ImpactCsv {
            text: String::new(),
            byte_limit: 40,
        };
        csv.message("file", "ok").unwrap();
        let retained = csv.text.clone();
        assert!(csv.row(IMPACT_CSV_HEADER).is_err());
        assert_eq!(csv.text, retained);
    }

    #[test]
    fn nul_records_preserve_provenance_and_seed_rename_but_not_copy_sources() {
        let raw = "R100\0src/with space.ts\0src/\u{96ea}.ts\0C067\0src/source.ts\0src/copy.ts\0A\0new.ts\0D\0old.ts\0M\0edited.ts\0";
        let records = decode_changes(raw.as_bytes()).expect("valid");
        assert_eq!(records.len(), 5);
        assert!(records.contains(&GitChange::Renamed {
            old_path: "src/with space.ts".into(),
            new_path: "src/\u{96ea}.ts".into(),
            similarity: 100,
        }));
        let paths: BTreeSet<_> = records
            .iter()
            .flat_map(GitChange::head_query_paths)
            .flatten()
            .collect();
        assert_eq!(
            paths,
            BTreeSet::from([
                "edited.ts",
                "new.ts",
                "old.ts",
                "src/copy.ts",
                "src/with space.ts",
                "src/\u{96ea}.ts"
            ])
        );
        assert!(decode_changes(&[]).expect("empty").is_empty());
    }

    #[test]
    fn git_query_path_limit_counts_both_rename_endpoints() {
        let records: Vec<_> = (0..=MAX_CHANGES / 2)
            .map(|i| GitChange::Renamed {
                old_path: format!("old-{i}.rs"),
                new_path: format!("new-{i}.rs"),
                similarity: 100,
            })
            .collect();
        assert!(records.len() < MAX_CHANGES);
        assert_eq!(
            git_query_paths(&records[..records.len() - 1])
                .expect("at limit")
                .len(),
            MAX_CHANGES
        );
        assert!(git_query_paths(&records).is_err());
    }

    #[test]
    fn nul_records_reject_unsafe_scores_paths_and_framing() {
        for invalid in [
            b"A\0no-ending".as_slice(),
            b"A\0bad\\path\0",
            b"A\0bad\npath\0",
            b"A\0\xff\0",
            b"A\0\0",
            b"R100\0old.ts\0",
            b"R101\0old.ts\0new.ts\0",
            b"Cxx0\0old.ts\0new.ts\0",
            b"R100\0same.ts\0same.ts\0",
            b"A\0../alias.ts\0",
            b"A\0src//alias.ts\0",
            b"X\0unknown.ts\0",
        ] {
            assert!(decode_changes(invalid).is_err());
        }
    }
}
