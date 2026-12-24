//! Opt-in, exact directed module-boundary rules over existing architecture evidence.
use std::collections::{BTreeMap, BTreeSet};

use repodna_core::{
    confidence::Confidence,
    evidence::Evidence,
    model::{SectionStatus, architecture::ArchitectureReport},
};
use serde::{Deserialize, Serialize};

const MAX_RULES: usize = 256;
const MAX_GRAPH_ROWS: usize = 100_000;
const MAX_ID_BYTES: usize = 512;

/// A caller-supplied deny rule for one captured dependent→dependency pair.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BoundaryRule {
    pub id: String,
    pub dependent: String,
    pub dependency: String,
    pub minimum_confidence: Confidence,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleError {
    TooManyRules,
    GraphLimit,
    InvalidRule,
    DuplicateId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum RuleOutcome {
    RecordedViolation,
    BelowConfidenceThreshold,
    EndpointNotObserved,
    EdgeNotObserved,
    ArchitectureUnavailable,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuleResult<'a> {
    pub rule: &'a BoundaryRule,
    pub outcome: RuleOutcome,
    pub confidence: Option<Confidence>,
    /// Weight of the strongest recorded matching edge, not a sum of duplicates.
    pub observed_support: Option<u32>,
    pub evidence: Option<Evidence>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BoundaryReport<'a> {
    pub schema_version: u8,
    pub architecture_status: SectionStatus,
    pub file_edges_truncated: bool,
    pub unresolved_imports: u64,
    pub rules: Vec<RuleResult<'a>>,
    pub method: &'static str,
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= MAX_ID_BYTES && !id.chars().any(char::is_control)
}

/// Examine exact module IDs, never globs, inferred layer names, or reversed edges.
/// Absent or low-confidence evidence does not mean a rule passed.
pub fn evaluate_boundaries<'a>(
    graph: &ArchitectureReport,
    rules: &'a [BoundaryRule],
) -> Result<BoundaryReport<'a>, RuleError> {
    if rules.len() > MAX_RULES {
        return Err(RuleError::TooManyRules);
    }
    if graph.modules.len().saturating_add(graph.module_edges.len()) > MAX_GRAPH_ROWS {
        return Err(RuleError::GraphLimit);
    }
    let mut ids = BTreeMap::new();
    let mut observed = BTreeMap::<(&str, &str), Option<(Confidence, u32)>>::new();
    let mut endpoints = BTreeSet::new();
    for rule in rules {
        if ![&rule.id, &rule.dependent, &rule.dependency]
            .iter()
            .all(|id| valid_id(id))
            || rule.dependent == rule.dependency
            || rule.minimum_confidence == Confidence::Unavailable
        {
            return Err(RuleError::InvalidRule);
        }
        if ids.insert(rule.id.as_str(), rule).is_some() {
            return Err(RuleError::DuplicateId);
        }
        observed.insert((rule.dependent.as_str(), rule.dependency.as_str()), None);
        endpoints.insert(rule.dependent.as_str());
        endpoints.insert(rule.dependency.as_str());
    }

    let available = graph.status.has_results();
    let found: BTreeSet<_> = if available {
        graph
            .modules
            .iter()
            .map(|module| module.id.as_str())
            .filter(|id| id.len() <= MAX_ID_BYTES && endpoints.contains(id))
            .collect()
    } else {
        BTreeSet::new()
    };
    if available {
        for edge in &graph.module_edges {
            if edge.from.len() > MAX_ID_BYTES || edge.to.len() > MAX_ID_BYTES {
                continue;
            }
            if let Some(slot) = observed.get_mut(&(edge.from.as_str(), edge.to.as_str())) {
                // Keep the strongest single captured record; ties retain greater
                // weight. Do not sum potentially duplicate snapshot records.
                let candidate = (edge.confidence, edge.weight);
                *slot = Some(slot.map_or(candidate, |prior| prior.max(candidate)));
            }
        }
    }

    let rules = ids
        .into_values()
        .map(|rule| {
            let from = rule.dependent.as_str();
            let to = rule.dependency.as_str();
            let captured = observed.get(&(from, to)).copied().flatten();
            let outcome = if !available {
                RuleOutcome::ArchitectureUnavailable
            } else if !found.contains(from) || !found.contains(to) {
                RuleOutcome::EndpointNotObserved
            } else if let Some((confidence, _)) = captured {
                if confidence >= rule.minimum_confidence {
                    RuleOutcome::RecordedViolation
                } else {
                    RuleOutcome::BelowConfidenceThreshold
                }
            } else {
                RuleOutcome::EdgeNotObserved
            };
            RuleResult {
                rule,
                outcome,
                confidence: captured.map(|(confidence, _)| confidence),
                observed_support: captured.map(|(_, weight)| weight),
                evidence: captured.map(|_| Evidence::DependencyEdge {
                    from: from.into(),
                    to: to.into(),
                    path: None,
                    line: None,
                }),
            }
        })
        .collect();
    Ok(BoundaryReport {
        schema_version: 1,
        architecture_status: graph.status,
        file_edges_truncated: graph.file_edges_truncated,
        unresolved_imports: graph.unresolved_imports,
        rules,
        method: "Exact directed static module evidence; unobserved edges are not passing rules.",
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use repodna_core::model::{
        architecture::{ModuleEdge, ModuleKind, ModuleRecord},
        artifact::RepositoryDna,
    };

    fn module(id: &str) -> ModuleRecord {
        // Direct record: tests do not need to invoke the repository analyzer.
        ModuleRecord {
            id: id.into(),
            name: id.into(),
            path: id.into(),
            kind: ModuleKind::Directory,
            language: None,
            files: 1,
            code_lines: 1,
            fan_in: 0,
            fan_out: 0,
            instability: 0.0,
            centrality: 0.0,
            layer: None,
            inferred: false,
            confidence: Confidence::High,
            importance: vec![],
            external_dependencies: vec![],
            evidence: vec![],
        }
    }

    fn rule(id: &str, from: &str, to: &str, confidence: Confidence) -> BoundaryRule {
        BoundaryRule {
            id: id.into(),
            dependent: from.into(),
            dependency: to.into(),
            minimum_confidence: confidence,
        }
    }

    #[test]
    fn exact_direction_confidence_and_deterministic_duplicates() {
        let mut dna = RepositoryDna::new(Default::default(), Default::default());
        dna.architecture.status = SectionStatus::Partial;
        dna.architecture.modules = vec![module("app"), module("infra")];
        dna.architecture.module_edges = [2, 4]
            .into_iter()
            .map(|weight| ModuleEdge {
                from: "app".into(),
                to: "infra".into(),
                weight,
                confidence: Confidence::Medium,
                samples: vec![],
            })
            .collect();
        let rules = [
            rule("z", "infra", "app", Confidence::Low),
            rule("b", "app", "infra", Confidence::High),
            rule("a", "app", "infra", Confidence::Medium),
            rule("c", "app", "unseen", Confidence::Medium),
        ];
        let result = evaluate_boundaries(&dna.architecture, &rules).unwrap();
        assert_eq!(result.rules[0].rule.id, "a");
        assert_eq!(result.rules[0].outcome, RuleOutcome::RecordedViolation);
        assert_eq!(result.rules[0].observed_support, Some(4));
        assert!(matches!(&result.rules[0].evidence,
            Some(Evidence::DependencyEdge { from, to, .. }) if from == "app" && to == "infra"));
        assert_eq!(
            result.rules[1].outcome,
            RuleOutcome::BelowConfidenceThreshold
        );
        assert_eq!(result.rules[2].outcome, RuleOutcome::EndpointNotObserved);
        assert_eq!(result.rules[3].outcome, RuleOutcome::EdgeNotObserved);
        dna.architecture.module_edges.reverse();
        assert_eq!(
            evaluate_boundaries(&dna.architecture, &rules)
                .unwrap()
                .rules[0]
                .observed_support,
            Some(4)
        );
    }

    #[test]
    fn disabled_unavailable_and_invalid_rules_are_distinct() {
        let mut dna = RepositoryDna::new(Default::default(), Default::default());
        dna.architecture.status = SectionStatus::Skipped;
        assert!(
            evaluate_boundaries(&dna.architecture, &[])
                .unwrap()
                .rules
                .is_empty()
        );
        let valid = rule("a", "ui", "db", Confidence::Medium);
        assert_eq!(
            evaluate_boundaries(&dna.architecture, std::slice::from_ref(&valid))
                .unwrap()
                .rules[0]
                .outcome,
            RuleOutcome::ArchitectureUnavailable
        );
        assert_eq!(
            evaluate_boundaries(&dna.architecture, &[valid.clone(), valid]).unwrap_err(),
            RuleError::DuplicateId
        );
        assert_eq!(
            evaluate_boundaries(
                &dna.architecture,
                &[rule("a", "ui", "ui", Confidence::Medium)]
            )
            .unwrap_err(),
            RuleError::InvalidRule
        );
    }
}
