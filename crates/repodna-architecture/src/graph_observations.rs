//! Module coupling and cohesion observations from captured static evidence.
use std::collections::BTreeMap;

use repodna_core::model::{SectionStatus, artifact::RepositoryDna};
use serde::Serialize;

const MAX_ROWS: usize = 100_000;
const MAX_KEY_BYTES: usize = 4096;
const MAX_TOTAL_KEY_BYTES: usize = 32 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ObservationStatus {
    Recorded,
    Partial,
    Unavailable,
    LimitExceeded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObservedFraction {
    pub numerator: u32,
    pub denominator: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModuleObservation<'a> {
    pub module: &'a str,
    /// Unique recorded module neighbors, already computed by architecture analysis.
    pub inbound_neighbors: u32,
    pub outbound_neighbors: u32,
    /// Distinct directed file pairs assigned to this source module.
    pub internal_outgoing: u32,
    pub cross_module_outgoing: u32,
    pub unknown_target_outgoing: u32,
    /// Internal / (internal + cross); unmapped targets are reported separately.
    pub internal_share_of_mapped_outgoing: Option<ObservedFraction>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObservationReport<'a> {
    pub schema_version: u8,
    pub status: ObservationStatus,
    pub architecture_status: SectionStatus,
    pub structure_status: SectionStatus,
    pub file_edges_truncated: bool,
    pub structure_truncated: bool,
    pub unresolved_imports: u64,
    pub distinct_file_pairs: u32,
    pub unmapped_source_pairs: u32,
    pub modules: Vec<ModuleObservation<'a>>,
    pub method: &'static str,
}

fn account(key: &str, budget: &mut usize) -> bool {
    if key.len() > MAX_KEY_BYTES {
        return false;
    }
    *budget = budget.saturating_add(key.len());
    *budget <= MAX_TOTAL_KEY_BYTES
}

/// Directory ancestry is not inferred: use the exact stored file→module mapping.
/// Conflicting duplicate file records are unmapped, not reassigned.
pub fn observe(dna: &RepositoryDna) -> ObservationReport<'_> {
    let graph = &dna.architecture;
    let structure = &dna.structure;
    let mut report = ObservationReport {
        schema_version: 1,
        status: ObservationStatus::Unavailable,
        architecture_status: graph.status,
        structure_status: structure.status,
        file_edges_truncated: graph.file_edges_truncated,
        structure_truncated: structure.truncated,
        unresolved_imports: graph.unresolved_imports,
        distinct_file_pairs: 0,
        unmapped_source_pairs: 0,
        modules: Vec::new(),
        method: "Recorded unique module neighbors and outgoing directed file pairs, not a quality score. Unresolved, unlabeled and unrecorded edges may be missing.",
    };
    if !graph.status.has_results() {
        return report;
    }
    if graph
        .modules
        .len()
        .saturating_add(graph.file_edges.len())
        .saturating_add(structure.files.len())
        > MAX_ROWS
    {
        report.status = ObservationStatus::LimitExceeded;
        return report;
    }
    let mut total_key_bytes = 0;
    if !graph
        .modules
        .iter()
        .all(|m| account(&m.id, &mut total_key_bytes))
        || !structure.files.iter().all(|f| {
            account(&f.path, &mut total_key_bytes)
                && f.module
                    .as_deref()
                    .is_none_or(|m| account(m, &mut total_key_bytes))
        })
        || !graph
            .file_edges
            .iter()
            .all(|e| account(&e.from, &mut total_key_bytes) && account(&e.to, &mut total_key_bytes))
    {
        report.status = ObservationStatus::LimitExceeded;
        return report;
    }

    let mut partial = graph.status != SectionStatus::Analyzed
        || structure.status != SectionStatus::Analyzed
        || graph.file_edges_truncated
        || structure.truncated
        || graph.unresolved_imports != 0;
    // The graph already records fan-in/out over its unique module graph.
    let mut modules = BTreeMap::<&str, Option<ModuleObservation<'_>>>::new();
    for m in &graph.modules {
        let item = ModuleObservation {
            module: &m.id,
            inbound_neighbors: m.fan_in,
            outbound_neighbors: m.fan_out,
            internal_outgoing: 0,
            cross_module_outgoing: 0,
            unknown_target_outgoing: 0,
            internal_share_of_mapped_outgoing: None,
        };
        modules
            .entry(m.id.as_str())
            .and_modify(|slot| {
                *slot = None;
                partial = true;
            })
            .or_insert(Some(item));
    }
    let mut owners = BTreeMap::<&str, Option<&str>>::new();
    if structure.status.has_results() {
        for f in &structure.files {
            let owner = f
                .module
                .as_deref()
                .filter(|id| modules.get(*id).is_some_and(Option::is_some));
            owners
                .entry(f.path.as_str())
                .and_modify(|slot| {
                    if *slot != owner {
                        *slot = None;
                        partial = true;
                    }
                })
                .or_insert(owner);
        }
    }

    // One ordered pass over a bounded, borrowed edge projection; no second
    // graph. The budget ensures every u32 counter remains far below overflow.
    let mut pairs: Vec<_> = graph
        .file_edges
        .iter()
        .map(|edge| (edge.from.as_str(), edge.to.as_str()))
        .collect();
    pairs.sort_unstable();
    pairs.dedup();
    report.distinct_file_pairs = pairs.len() as u32;
    for (from, to) in pairs {
        let Some(owner) = owners.get(from).copied().flatten() else {
            report.unmapped_source_pairs += 1;
            partial = true;
            continue;
        };
        if let Some(Some(row)) = modules.get_mut(owner) {
            match owners.get(to).copied().flatten() {
                Some(target) if target == owner => row.internal_outgoing += 1,
                Some(_) => row.cross_module_outgoing += 1,
                None => {
                    row.unknown_target_outgoing += 1;
                    partial = true;
                }
            }
        }
    }
    report.modules = modules
        .into_values()
        .flatten()
        .map(|mut row| {
            let denominator = row.internal_outgoing + row.cross_module_outgoing;
            if denominator != 0 {
                row.internal_share_of_mapped_outgoing = Some(ObservedFraction {
                    numerator: row.internal_outgoing,
                    denominator,
                });
            }
            row
        })
        .collect();
    report.status = if partial {
        ObservationStatus::Partial
    } else {
        ObservationStatus::Recorded
    };
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use repodna_core::{
        confidence::Confidence,
        model::{
            architecture::{EdgeKind, FileEdge, ModuleKind, ModuleRecord},
            structure::FileRecord,
        },
    };

    fn snapshot() -> RepositoryDna {
        let mut dna = RepositoryDna::new(Default::default(), Default::default());
        dna.architecture.status = SectionStatus::Analyzed;
        dna.structure.status = SectionStatus::Analyzed;
        for (id, input, output) in [("z", 1, 0), ("a", 0, 1)] {
            dna.architecture.modules.push(ModuleRecord {
                id: id.into(),
                name: id.into(),
                path: id.into(),
                kind: ModuleKind::Directory,
                language: None,
                files: 1,
                code_lines: 1,
                fan_in: input,
                fan_out: output,
                instability: 0.0,
                centrality: 0.0,
                layer: None,
                inferred: true,
                confidence: Confidence::Medium,
                importance: vec![],
                external_dependencies: vec![],
                evidence: vec![],
            });
        }
        for (path, id) in [("a/file.rs", "a"), ("a/other.rs", "a"), ("z/file.rs", "z")] {
            let mut record = FileRecord::new(
                path,
                repodna_core::model::structure::FileCategory::Source,
                0,
            );
            record.module = Some(id.into());
            dna.structure.files.push(record);
        }
        dna
    }

    fn edge(from: &str, to: &str, line: u32) -> FileEdge {
        FileEdge {
            from: from.into(),
            to: to.into(),
            line,
            kind: EdgeKind::Import,
            confidence: Confidence::High,
            specifier: None,
        }
    }

    #[test]
    fn distinct_pairs_direction_and_raw_denominators() {
        let mut dna = snapshot();
        dna.architecture.file_edges = vec![
            edge("a/file.rs", "a/other.rs", 10),
            edge("a/file.rs", "a/other.rs", 20),
            edge("a/file.rs", "z/file.rs", 30),
            edge("a/file.rs", "unmapped", 40),
            edge("unmapped", "z/file.rs", 50),
        ];
        let report = observe(&dna);
        assert_eq!(report.status, ObservationStatus::Partial);
        assert_eq!(report.distinct_file_pairs, 4);
        assert_eq!(report.unmapped_source_pairs, 1);
        let row = &report.modules[0];
        assert_eq!(row.module, "a");
        assert_eq!(row.outbound_neighbors, 1);
        assert_eq!(row.unknown_target_outgoing, 1);
        assert_eq!(
            row.internal_share_of_mapped_outgoing,
            Some(ObservedFraction {
                numerator: 1,
                denominator: 2
            })
        );
        assert_eq!(report.modules[1].inbound_neighbors, 1);
        assert_eq!(report.modules[1].internal_share_of_mapped_outgoing, None);
    }

    #[test]
    fn empty_observation_unavailable_and_budget_are_distinct() {
        let mut dna = snapshot();
        assert_eq!(observe(&dna).status, ObservationStatus::Recorded);
        dna.architecture.status = SectionStatus::Skipped;
        assert_eq!(observe(&dna).status, ObservationStatus::Unavailable);
        dna.architecture.status = SectionStatus::Analyzed;
        dna.architecture
            .file_edges
            .push(edge(&"x".repeat(MAX_KEY_BYTES + 1), "a", 1));
        assert_eq!(observe(&dna).status, ObservationStatus::LimitExceeded);
    }
}
