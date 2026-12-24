//! `repodna analyze`: run an analysis, store it, and summarize it.

use repodna_app::{AnalysisOutcome, AppError, report_bundle, run_analysis, write_bundle};
use repodna_core::confidence::Confidence;
use repodna_core::finding::highlights;
use repodna_core::model::artifact::RepositoryDna;
use repodna_report::{ReportOptions, json_report, markdown_report};

use super::{Ctx, print};
use crate::cli::{AnalyzeCmd, AnalyzeFormat};
use crate::term::{Style, thousands, wrap};

/// Findings listed in the summary.
const TOP_FINDINGS: usize = 5;

fn plural(count: u64, one: &str, many: &str) -> String {
    format!(
        "{} {}",
        thousands(count),
        if count == 1 { one } else { many }
    )
}

fn languages(dna: &RepositoryDna) -> String {
    let shown: Vec<String> = dna
        .languages
        .languages
        .iter()
        .filter(|language| language.share >= 0.01)
        .take(4)
        .map(|language| format!("{} {:.0}%", language.name, language.share * 100.0))
        .collect();
    if shown.is_empty() {
        "none detected".to_owned()
    } else {
        shown.join(", ")
    }
}

/// The readable summary of an analysis.
pub fn summary(
    dna: &RepositoryDna,
    outcome: Option<&AnalysisOutcome>,
    style: Style,
    width: usize,
) -> String {
    let mut rows: Vec<(&str, String)> = Vec::new();
    let s = &dna.structure;
    let category = |id: &str| {
        s.categories
            .iter()
            .find(|c| {
                serde_json::to_value(c.category)
                    .ok()
                    .and_then(|v| v.as_str().map(|v| v == id))
                    .unwrap_or(false)
            })
            .map_or(0, |c| c.files)
    };
    rows.push((
        "Files",
        format!(
            "{} ({} source, {} test)",
            thousands(s.total_files),
            thousands(category("source")),
            thousands(category("test"))
        ),
    ));
    rows.push(("Code lines", thousands(s.code_lines)));
    rows.push(("Languages", languages(dna)));
    let g = &dna.git;
    if g.commit_count > 0 {
        let span = match (&g.first_commit, &g.last_commit) {
            (Some(first), Some(last)) => format!(
                ", {} → {}",
                first.timestamp.date_string(),
                last.timestamp.date_string()
            ),
            _ => String::new(),
        };
        rows.push((
            "History",
            format!(
                "{} by {}{span}",
                plural(g.commit_count, "commit", "commits"),
                plural(
                    u64::from(g.ownership.contributors),
                    "contributor",
                    "contributors"
                )
            ),
        ));
    }
    let a = &dna.architecture;
    if !a.style.is_empty() {
        // When no style could be inferred there is no confidence to report.
        let confidence = match a.style_confidence {
            Confidence::Unavailable => String::new(),
            known => format!(" ({} confidence)", known.label().to_ascii_lowercase()),
        };
        rows.push((
            "Architecture",
            format!(
                "{}{confidence}, {}",
                a.style,
                plural(a.modules.len() as u64, "module", "modules")
            ),
        ));
    }
    if dna.dependencies.direct_count > 0 {
        rows.push((
            "Dependencies",
            format!(
                "{} declared directly",
                thousands(dna.dependencies.direct_count)
            ),
        ));
    }
    let t = &dna.tests;
    rows.push((
        "Tests",
        if t.test_files + t.inline_test_files == 0 {
            "none detected".to_owned()
        } else if t.inline_test_files == 0 {
            plural(t.test_files, "test file", "test files")
        } else if t.test_files == 0 {
            format!(
                "{} with inline tests",
                plural(t.inline_test_files, "source file", "source files")
            )
        } else {
            format!(
                "{} and {} with inline tests",
                plural(t.test_files, "test file", "test files"),
                plural(t.inline_test_files, "source file", "source files")
            )
        },
    ));
    let counts = dna.finding_counts();
    let mut findings = format!(
        "{} critical · {} · {} attention · {} info",
        counts.critical,
        plural(counts.warning as u64, "warning", "warnings"),
        counts.attention,
        counts.info
    );
    if counts.suppressed > 0 {
        findings.push_str(&format!(" ({} suppressed)", counts.suppressed));
    }
    rows.push(("Findings", findings));

    let mut out = String::new();
    let revision = dna
        .analysis_metadata
        .revision
        .as_deref()
        .map(|r| format!(" · revision {}", &r[..r.len().min(12)]))
        .unwrap_or_default();
    out.push_str(&format!(
        "{}{revision} · {} profile\n\n",
        style.bold(&dna.identity.name),
        dna.analysis_metadata.profile
    ));
    if let Some(description) = &dna.identity.description {
        out.push_str(&wrap(description, width, "  ", "  "));
        out.push_str("\n\n");
    }
    for (label, value) in &rows {
        out.push_str(&format!("  {:<14}{value}\n", style.dim(label)));
    }
    if let Some(changes) = outcome.and_then(|o| o.changes.as_ref()) {
        let added = changes.added.len();
        out.push_str(&format!(
            "\n  Since the previous analysis: {added} new {} and {} resolved.\n",
            if added == 1 { "finding" } else { "findings" },
            changes.resolved.len()
        ));
    }
    let active = dna.findings.iter().filter(|f| !f.is_suppressed()).count();
    let top = highlights(&dna.findings, TOP_FINDINGS);
    if !top.is_empty() {
        out.push_str(&format!("\n{}\n", style.bold("Top findings")));
        for finding in &top {
            out.push_str(&wrap(
                &format!("{} {}", style.severity(finding.severity), finding.title),
                width,
                "  ",
                "    ",
            ));
            out.push('\n');
        }
        if active > top.len() {
            out.push_str(&style.dim(&format!(
                "  … and {} more (`repodna findings` lists them all)\n",
                active - top.len()
            )));
        }
    }
    let warnings = &dna.analysis_metadata.warnings;
    if !warnings.is_empty() {
        out.push_str(&format!("\n{}\n", style.bold("Notes")));
        for warning in warnings {
            out.push_str(&wrap(warning, width, "  • ", "    "));
            out.push('\n');
        }
    }
    out
}

/// Runs `repodna analyze`.
pub fn run(ctx: &Ctx, cmd: &AnalyzeCmd) -> Result<(), AppError> {
    let mut options = ctx.analyze_options(&cmd.input, &cmd.analysis);
    options.fetch.revision = repodna_app::requested_revision(
        cmd.branch.as_deref(),
        cmd.tag.as_deref(),
        cmd.commit.as_deref(),
    )?;
    let display = options.display_input();
    ctx.note(&format!(
        "{} {} · analyzing {}",
        ctx.err.bold("RepoDNA"),
        env!("CARGO_PKG_VERSION"),
        display
    ));
    let result = run_analysis(&ctx.paths, &options, ctx.progress(), &ctx.cancel);
    if let Some(reporter) = &ctx.reporter {
        reporter.finish();
    }
    let outcome = result?;
    for warning in &outcome.warnings {
        ctx.warn(warning);
    }
    let dna = &outcome.dna;
    let report_options = ReportOptions {
        privacy: cmd.privacy.into(),
        ..ReportOptions::default()
    };
    match cmd.format {
        AnalyzeFormat::Text => {
            print(&summary(dna, Some(&outcome), ctx.out, crate::term::width()))?;
            if let Some(scan) = &outcome.scan {
                ctx.note(&ctx.err.dim(&format!(
                    "Stored as analysis {}. `repodna report {}` writes the full report.",
                    &scan.id[..scan.id.len().min(12)],
                    display
                )));
            }
        }
        AnalyzeFormat::Json => print(&json_report(dna, report_options.privacy, true)?)?,
        AnalyzeFormat::Markdown => print(&markdown_report(dna, &report_options))?,
    }
    if let Some(dir) = &cmd.output {
        let files = report_bundle(dna, &report_options)?;
        write_bundle(dir, &files, cmd.force)?;
        ctx.note(&format!("Report: {}", dir.join("index.html").display()));
    }
    Ok(())
}

/// Explicit local session: runs only when the operator requests a scan.
pub fn run_local_session(ctx: &Ctx, directory: &str) -> Result<(), AppError> {
    use repodna_engine::{InputSpec, LocalArchitectureReferenceSession};
    use std::io::IsTerminal as _;

    let stdin = std::io::stdin();
    if !stdin.is_terminal() || !std::io::stdout().is_terminal() {
        return Err(AppError::usage(
            "local-session requires an interactive terminal",
        ));
    }
    if !matches!(InputSpec::detect(directory), InputSpec::Directory(_)) {
        return Err(AppError::usage("local-session requires a local directory"));
    }
    let mut options = repodna_app::AnalyzeOptions {
        input: directory.to_owned(),
        config: ctx.config_options(&crate::cli::AnalysisArgs::default()),
        no_store: true,
        ..repodna_app::AnalyzeOptions::default()
    };
    options.config.overrides.profile =
        Some(repodna_core::config::AnalysisProfile::ArchitectureOnly);
    let mut session = LocalArchitectureReferenceSession::default();
    print(
        "Local architecture session: type scan to analyze or quit to exit. Results are not stored.",
    )?;

    local_session_commands(
        stdin.lock(),
        || {
            let result = repodna_app::run_local_analysis_with_reference_session(
                &ctx.paths,
                &options,
                ctx.progress(),
                &ctx.cancel,
                &mut session,
            );
            if let Some(reporter) = &ctx.reporter {
                reporter.finish();
            }
            let outcome = result?;
            print(&summary(
                &outcome.dna,
                Some(&outcome),
                ctx.out,
                crate::term::width(),
            ))
        },
        |error| {
            crate::report_error(ctx.err, error);
            print("Fix the input or configuration and type scan to retry, or quit to exit.")
        },
        || print("Type scan to analyze or quit to exit."),
    )
}

fn local_session_commands(
    mut input: impl std::io::BufRead,
    mut scan: impl FnMut() -> Result<(), AppError>,
    mut retry: impl FnMut(&AppError) -> Result<(), AppError>,
    mut help: impl FnMut() -> Result<(), AppError>,
) -> Result<(), AppError> {
    use repodna_app::ErrorKind;

    let mut line = String::new();
    loop {
        line.clear();
        if input
            .read_line(&mut line)
            .map_err(|error| AppError::usage(error.to_string()))?
            == 0
        {
            return Ok(());
        }
        match line.trim() {
            "quit" | "exit" => return Ok(()),
            "scan" => match scan() {
                Ok(()) => {}
                Err(error) if matches!(error.kind, ErrorKind::Input | ErrorKind::Config) => {
                    retry(&error)?;
                }
                Err(error) => return Err(error),
            },
            "" => {}
            _ => help()?,
        }
    }
}

#[cfg(test)]
mod local_session_tests {
    use super::local_session_commands;
    use repodna_app::{AppError, ErrorKind};

    #[test]
    fn input_and_config_can_be_fixed_without_restarting() -> Result<(), AppError> {
        let mut scans = 0;
        let mut retried = Vec::new();
        local_session_commands(
            &b"scan\nscan\nscan\nquit\nscan\n"[..],
            || {
                scans += 1;
                match scans {
                    1 => Err(AppError::input("directory unavailable")),
                    2 => Err(AppError::config("invalid config")),
                    _ => Ok(()),
                }
            },
            |error| {
                retried.push(error.kind);
                Ok(())
            },
            || panic!("no invalid commands in fixture"),
        )?;
        assert_eq!(scans, 3);
        assert_eq!(retried, [ErrorKind::Input, ErrorKind::Config]);
        Ok(())
    }

    #[test]
    fn explicit_cancellation_terminates_without_retrying() {
        let mut scans = 0;
        let result = local_session_commands(
            &b"scan\nscan\n"[..],
            || {
                scans += 1;
                Err(AppError::cancelled())
            },
            |_| panic!("cancellation is not a retryable scan error"),
            || panic!("no invalid commands in fixture"),
        );
        assert_eq!(result, Err(AppError::cancelled()));
        assert_eq!(scans, 1);
    }

    #[test]
    fn an_internal_failure_is_not_swallowed() {
        let result = local_session_commands(
            &b"scan\n"[..],
            || Err(AppError::internal("failure")),
            |_| panic!("internal errors are terminal"),
            || panic!("no invalid commands in fixture"),
        );
        assert_eq!(result, Err(AppError::internal("failure")));
    }

    #[test]
    fn blank_commands_and_eof_never_trigger_analysis() -> Result<(), AppError> {
        let mut helps = 0;
        local_session_commands(
            &b"\r\n  \r\nunknown\r\n"[..],
            || panic!("no scan requested"),
            |_| panic!("no scan requested"),
            || {
                helps += 1;
                Ok(())
            },
        )?;
        assert_eq!(helps, 1);
        Ok(())
    }
}
