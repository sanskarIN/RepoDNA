//! Terminal views: `architecture`, `dependencies`, `history`, `hotspots`, `timeline`,
//! `findings`, and `show`. They render the same report sections as the HTML and Markdown
//! reports, or the matching part of the artifact as JSON.

use repodna_app::AppError;
use repodna_core::finding::Finding;
use repodna_core::model::artifact::RepositoryDna;
use repodna_core::severity::Severity;
use repodna_report::content::{ContentOptions, report};
use repodna_report::doc::{Block, Blocks};
use repodna_report::{Section, SectionSet, apply_privacy, markdown};
use serde_json::{Value, json};

use super::{Ctx, print, to_json};
use crate::cli::{ArchitectureCmd, FindingsCmd, PrivacyArg, ShowCmd, ViewCmd, ViewFormat};
use crate::render::terminal;
use crate::term::width;

/// A terminal view: which sections it shows and which part of the artifact it exports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    /// `repodna architecture`.
    Architecture,
    /// `repodna dependencies`.
    Dependencies,
    /// `repodna history`.
    History,
    /// `repodna hotspots`.
    Hotspots,
    /// `repodna timeline`.
    Timeline,
}

impl View {
    fn sections(self) -> &'static [Section] {
        match self {
            Self::Architecture => &[Section::Architecture],
            Self::Dependencies => &[Section::Dependencies],
            Self::History => &[Section::History, Section::Contributors],
            Self::Hotspots => &[Section::Hotspots, Section::Complexity],
            Self::Timeline => &[Section::TimeMachine, Section::Evolution],
        }
    }

    fn json(self, dna: &RepositoryDna) -> Value {
        match self {
            Self::Architecture => json!({ "architecture": dna.architecture }),
            Self::Dependencies => json!({ "dependencies": dna.dependencies }),
            Self::History => json!({ "git": dna.git }),
            Self::Hotspots => json!({
                "hotspots": dna.git.hot_spots,
                "complexity": dna.code_quality.complexity,
            }),
            Self::Timeline => {
                let mut report = json!({ "evolution": dna.evolution });
                if let Some(recent) = &dna.insights.recent_changes
                    && let Some(movement) = &recent.directory_movements
                {
                    report["recentDirectoryMovements"] = json!({
                        "windowDays": recent.window_days,
                        "since": recent.since,
                        "until": recent.until,
                        "evidence": movement,
                    });
                }
                report
            }
        }
    }
}

fn render(ctx: &Ctx, blocks: &Blocks, format: ViewFormat) -> Result<(), AppError> {
    match format {
        ViewFormat::Markdown => print(&markdown::render(blocks)),
        _ => print(&terminal(blocks, ctx.out, width())),
    }
}

fn section_blocks(dna: &RepositoryDna, sections: &[Section]) -> Blocks {
    report(dna, SectionSet::of(sections), ContentOptions::default())
}

/// Runs a view command.
pub fn run_view(ctx: &Ctx, cmd: &ViewCmd, view: View) -> Result<(), AppError> {
    let loaded = ctx.load(&cmd.target, &cmd.analysis)?;
    let dna = apply_privacy(&loaded.dna, cmd.privacy.into());
    match cmd.format {
        ViewFormat::Json => {
            let mut value = view.json(&dna);
            if let Value::Object(map) = &mut value {
                map.insert("repository".to_owned(), json!(dna.identity.name));
                map.insert("revision".to_owned(), json!(dna.analysis_metadata.revision));
            }
            print(&to_json(&value)?)
        }
        format => render(ctx, &section_blocks(&dna, view.sections()), format),
    }
}

/// Runs the existing architecture view or the opt-in boundary rules report.
pub fn run_architecture(ctx: &Ctx, cmd: &ArchitectureCmd) -> Result<(), AppError> {
    use repodna_architecture::boundary::{RuleError, evaluate_boundaries};

    if cmd.observations {
        return run_architecture_observations(ctx, &cmd.view);
    }
    let Some(path) = cmd.rules_file.as_deref() else {
        return run_view(ctx, &cmd.view, View::Architecture);
    };
    if cmd.view.format != ViewFormat::Json || cmd.view.privacy != PrivacyArg::Local {
        return Err(AppError::usage(
            "--rules-file requires --format json and --privacy local (report includes rule and endpoint names)",
        ));
    }
    let rules = read_boundary_rules(path)?;
    let loaded = ctx.load(&cmd.view.target, &cmd.view.analysis)?;
    let report = evaluate_boundaries(&loaded.dna.architecture, &rules).map_err(|error| {
        AppError::input(match error {
            RuleError::TooManyRules => "boundary rules file exceeds the 256-rule limit",
            RuleError::GraphLimit => {
                "architecture graph exceeds the 100,000-row rule evaluation limit"
            }
            RuleError::InvalidRule => {
                "boundary rule has an invalid ID, endpoint pair or confidence threshold"
            }
            RuleError::DuplicateId => "boundary rule IDs must be unique",
        })
    })?;
    print(&to_json(&report)?)
}

fn run_architecture_observations(ctx: &Ctx, cmd: &ViewCmd) -> Result<(), AppError> {
    use repodna_architecture::graph_observations::{ObservationReport, observe};
    use repodna_architecture::workspace_observations::{WorkspaceObservations, observe_workspace};

    #[derive(serde::Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Observations<'a> {
        schema_version: u8,
        graph: ObservationReport<'a>,
        workspace: WorkspaceObservations,
        cargo_status: &'static str,
        cargo_bindings: Option<super::workspace_cargo::CargoBindings<'a>>,
        source_kind: &'static str,
        npm_declaration_pairs: serde_json::Value,
    }

    if cmd.format != ViewFormat::Json || cmd.privacy != PrivacyArg::Local {
        return Err(AppError::usage(
            "--observations requires --format json and --privacy local (report includes module names and paths)",
        ));
    }
    let (dna, captured, npm, source_kind) = match repodna_app::resolve_target(&cmd.target) {
        repodna_app::Target::Analyze(repodna_engine::InputSpec::Directory(_)) => {
            let options = ctx.analyze_options(&cmd.target, &cmd.analysis);
            let result = repodna_app::run_local_architecture_observations(
                &ctx.paths,
                &options,
                ctx.progress(),
                &ctx.cancel,
            );
            if let Some(reporter) = &ctx.reporter {
                reporter.finish();
            }
            let (outcome, capture) = result?;
            for warning in &outcome.warnings {
                ctx.warn(warning);
            }
            (outcome.dna, capture.cargo, capture.npm, "local_directory")
        }
        target => {
            let source_kind = match target {
                repodna_app::Target::Artifact(_) => "saved_artifact",
                repodna_app::Target::Stored(_) => "stored_snapshot",
                _ => "non_directory_input",
            };
            let loaded = ctx.load(&cmd.target, &cmd.analysis)?;
            (
                loaded.dna,
                repodna_engine::CargoDeclarationCapture::NotAnalyzed,
                repodna_engine::ObservedPairs::Unavailable,
                source_kind,
            )
        }
    };
    let graph = observe(&dna);
    let workspace = observe_workspace(&dna.architecture);
    let (cargo_status, cargo_bindings) = match &captured {
        repodna_engine::CargoDeclarationCapture::Captured(rows) => (
            "captured",
            Some(super::workspace_cargo::observe_cargo_bindings(
                &dna.architecture,
                &workspace,
                rows,
            )),
        ),
        repodna_engine::CargoDeclarationCapture::NotAnalyzed => ("unavailable", None),
        repodna_engine::CargoDeclarationCapture::InputLimitExceeded => ("limit_exceeded", None),
    };
    print(&to_json(&Observations {
        schema_version: 1,
        graph,
        workspace,
        cargo_status,
        cargo_bindings,
        source_kind,
        npm_declaration_pairs: npm_pair_json(npm),
    })?)
}

fn npm_pair_json(value: repodna_engine::ObservedPairs) -> serde_json::Value {
    use repodna_engine::{
        NpmPairAgreement, NpmPairCompetingCoverage, NpmPairCoverage, ObservedPairs,
    };
    use serde_json::json;
    match value {
        ObservedPairs::Unavailable => json!({"status": "unavailable"}),
        ObservedPairs::LimitExceeded => json!({"status": "limitExceeded"}),
        ObservedPairs::Recorded(pairs) => {
            let pairs: Vec<_> = pairs.into_iter().map(|pair| {
                let competing = match pair.competing_coverage {
                    NpmPairCompetingCoverage::UnknownOutsideObservedInputs => "unknownOutsideObservedInputs",
                    NpmPairCompetingCoverage::MultipleLocksObserved => "multipleLocksObserved",
                };
                let coverage = match pair.coverage {
                    NpmPairCoverage::Unavailable => json!({"status": "unavailable"}),
                    NpmPairCoverage::AmbiguousLockInputs => json!({"status": "ambiguousLockInputs"}),
                    NpmPairCoverage::LimitExceeded => json!({"status": "limitExceeded"}),
                    NpmPairCoverage::Recorded(rows) => {
                        let rows: Vec<_> = rows.into_iter().map(|row| {
                            let outcome = match row.outcome {
                                NpmPairAgreement::SameRecordedRequest => "sameRecordedRequest",
                                NpmPairAgreement::DifferentRecordedRequest => "differentRecordedRequest",
                                NpmPairAgreement::NotRecordedInLockRoot => "notRecordedInLockRoot",
                                NpmPairAgreement::OnlyRecordedInLockRoot => "onlyRecordedInLockRoot",
                            };
                            json!({"dependency": row.dependency, "scope": row.scope, "outcome": outcome})
                        }).collect();
                        json!({"status":"recorded", "rows": rows})
                    }
                };
                json!({"manifest": pair.manifest, "observedLock": pair.observed_lock,
                    "competingCoverage": competing, "coverage": coverage})
            }).collect();
            json!({"status": "recorded", "method": "Compare literal declarations in retained sibling files only; no resolution, installation, or ownership claim.", "pairs": pairs})
        }
    }
}

fn read_boundary_rules(
    path: &std::path::Path,
) -> Result<Vec<repodna_architecture::boundary::BoundaryRule>, AppError> {
    use std::{fs, io::Read};
    const MAX_RULE_BYTES: u64 = 64 * 1024;
    let local_error = || AppError::input("--rules-file requires a readable local regular file");
    if path.as_os_str().to_string_lossy().contains("://") {
        return Err(local_error());
    }
    #[cfg(windows)]
    if let Some(std::path::Component::Prefix(prefix)) = path.components().next() {
        if !matches!(prefix.kind(), std::path::Prefix::Disk(_)) {
            return Err(local_error());
        }
    }
    let meta = fs::symlink_metadata(path).map_err(|_| local_error())?;
    if !meta.file_type().is_file() {
        return Err(local_error());
    }
    if meta.len() > MAX_RULE_BYTES {
        return Err(AppError::input("--rules-file exceeds the 64 KiB limit"));
    }
    let file = fs::File::open(path).map_err(|_| local_error())?;
    if !file.metadata().map_err(|_| local_error())?.is_file() {
        return Err(local_error());
    }
    let mut text = String::new();
    file.take(MAX_RULE_BYTES + 1)
        .read_to_string(&mut text)
        .map_err(|_| AppError::input("--rules-file must be readable UTF-8"))?;
    if text.len() as u64 > MAX_RULE_BYTES {
        return Err(AppError::input("--rules-file exceeds the 64 KiB limit"));
    }
    serde_json::from_str(&text).map_err(|error| {
        AppError::input(format!(
            "--rules-file must contain a JSON array of exact directed boundary rules: {error}"
        ))
    })
}

/// Runs `repodna findings`.
pub fn run_findings(ctx: &Ctx, cmd: &FindingsCmd) -> Result<(), AppError> {
    let loaded = ctx.load(&cmd.target, &cmd.analysis)?;
    let dna = apply_privacy(&loaded.dna, cmd.privacy.into());
    let minimum: Severity = cmd.severity.into();
    let mut findings: Vec<&Finding> = dna
        .findings
        .iter()
        .filter(|f| f.severity >= minimum)
        .filter(|f| cmd.include_suppressed || !f.is_suppressed())
        .filter(|f| {
            cmd.rule
                .as_deref()
                .is_none_or(|prefix| f.rule.starts_with(prefix))
        })
        .collect();
    findings.sort_by(|a, b| Finding::display_order(a, b));
    if cmd.format == ViewFormat::Json {
        return print(&to_json(&findings)?);
    }
    let mut blocks = Blocks::default();
    blocks.heading(2, format!("Findings in {}", dna.identity.name), None);
    if findings.is_empty() {
        blocks.text("No findings match these filters.");
    } else {
        blocks.text(format!(
            "{} findings. Findings are signals backed by evidence, not verdicts; each lists how it was measured.",
            findings.len()
        ));
    }
    for finding in findings {
        blocks.0.push(Block::Finding(Box::new(finding.clone())));
    }
    render(ctx, &blocks, cmd.format)
}

/// Runs `repodna show`.
pub fn run_show(ctx: &Ctx, cmd: &ShowCmd) -> Result<(), AppError> {
    if cmd.list {
        let mut out = String::new();
        for section in SectionSet::all().iter() {
            out.push_str(&format!("{:<16}{}\n", section.id(), section.title()));
        }
        return print(&out);
    }
    let sections = SectionSet::parse(&cmd.section).map_err(|error| {
        AppError::usage(error).with_hint("`repodna show --list` prints the section identifiers.")
    })?;
    let loaded = ctx.load(&cmd.target, &cmd.analysis)?;
    let dna = apply_privacy(&loaded.dna, cmd.privacy.into());
    render(
        ctx,
        &report(&dna, sections, ContentOptions::default()),
        cmd.format.into(),
    )
}
