//! Historical lexical-complexity aggregation over already sampled analyses.

use repodna_core::{CancellationToken, model::evolution::HistoricalComplexitySample};
use repodna_git::GitError;
use repodna_parser::FileAnalysis;

pub(super) fn summarize<'a>(
    eligible_files: u64,
    files: impl IntoIterator<Item = Option<&'a FileAnalysis>>,
    cancel: &CancellationToken,
) -> Result<HistoricalComplexitySample, GitError> {
    let mut sample = HistoricalComplexitySample {
        eligible_files,
        ..HistoricalComplexitySample::default()
    };
    for file in files {
        cancel.check().map_err(|_| GitError::Cancelled)?;
        sample.selected_files += 1;
        let Some(analysis) = file else {
            continue;
        };
        sample.analyzed_files += 1;
        let mut measured_file = false;
        for function in analysis.functions() {
            let Some(value) = function.complexity else {
                continue;
            };
            measured_file = true;
            sample.measured_functions += 1;
            sample.cyclomatic_total = Some(
                sample
                    .cyclomatic_total
                    .unwrap_or(0)
                    .saturating_add(u64::from(value)),
            );
            sample.cyclomatic_max = Some(sample.cyclomatic_max.map_or(value, |old| old.max(value)));
        }
        if measured_file {
            sample.measured_files += 1;
        }
    }
    Ok(sample)
}

#[cfg(test)]
mod tests {
    use super::*;
    use repodna_parser::{LanguageRegistry, analyze_source};

    #[test]
    fn records_observed_functions_and_omitted_or_missing_files_separately() {
        let registry = LanguageRegistry::builtin();
        let spec = registry.detect_path("app.ts").expect("TypeScript language");
        let analysis = analyze_source(
            spec,
            "export function load(id: string) {\n  if (!id) { return null; }\n  return id;\n}\n",
        );
        let selected = [Some(&analysis), None, Some(&analysis)];
        let sample = summarize(4, selected, &CancellationToken::new()).unwrap();
        assert_eq!(sample.eligible_files, 4);
        assert_eq!(sample.selected_files, 3);
        assert_eq!(sample.analyzed_files, 2);
        assert_eq!(sample.measured_files, 2);
        assert_eq!(sample.measured_functions, 2);
        assert_eq!(sample.cyclomatic_total, Some(4));
        assert_eq!(sample.cyclomatic_max, Some(2));
        assert!(!sample.covers_eligible_files());
    }

    #[test]
    fn no_measured_function_does_not_turn_unknown_complexity_into_zero() {
        let registry = LanguageRegistry::builtin();
        let spec = registry.detect_path("lib.rs").expect("Rust language");
        let analysis = analyze_source(spec, "const LIMIT: usize = 4;\n");
        let sample = summarize(1, [Some(&analysis)], &CancellationToken::new()).unwrap();
        assert!(sample.covers_eligible_files());
        assert_eq!(sample.measured_functions, 0);
        assert!(sample.cyclomatic_total.is_none());
        assert!(sample.cyclomatic_max.is_none());
    }
}
