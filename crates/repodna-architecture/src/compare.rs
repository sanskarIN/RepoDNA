//! Compare directed, recorded architecture evidence without inferring deletion.
use std::collections::BTreeMap;

use repodna_core::{
    confidence::Confidence,
    model::{SectionStatus, architecture::EdgeKind, artifact::RepositoryDna},
};
use serde::Serialize;

const MAX_INPUT_EDGES_PER_SNAPSHOT: usize = 100_000;
const MAX_OUTPUT_ROWS: usize = 5_000;
const MAX_ENDPOINT_BYTES: usize = 4_096;
const MAX_TOTAL_ENDPOINT_BYTES: usize = 32 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompareError {
    TooManyEdges,
    EndpointBudgetExceeded,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Coverage {
    pub architecture: SectionStatus,
    pub structure: SectionStatus,
    pub file_edges_truncated: bool,
    pub structure_truncated: bool,
    pub unresolved_imports: u64,
}

impl Coverage {
    fn from_dna(dna: &RepositoryDna) -> Self {
        Self {
            architecture: dna.architecture.status,
            structure: dna.structure.status,
            file_edges_truncated: dna.architecture.file_edges_truncated,
            structure_truncated: dna.structure.truncated,
            unresolved_imports: dna.architecture.unresolved_imports,
        }
    }

    fn incomplete(self) -> bool {
        self.architecture != SectionStatus::Analyzed
            || self.structure != SectionStatus::Analyzed
            || self.file_edges_truncated
            || self.structure_truncated
            || self.unresolved_imports != 0
    }
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Disposition {
    RecordedOnBoth,
    RecordedEvidenceChanged,
    RecordedOnlyBefore,
    RecordedOnlyAfter,
    NotObservedBefore,
    NotObservedAfter,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct EvidenceSummary {
    pub records: u32,
    pub weakest: Confidence,
    pub strongest: Confidence,
    /// Counts by confidence (unavailable, low, medium, high). Enables
    /// differences in confidence distribution even when extrema agree.
    pub confidence_counts: [u32; 4],
    pub module_support: u64,
    pub first_source_line: Option<u32>,
}

impl EvidenceSummary {
    fn add(&mut self, confidence: Confidence, support: u32, line: Option<u32>) {
        if self.records == 0 {
            self.weakest = confidence;
            self.strongest = confidence;
        } else {
            self.weakest = self.weakest.min(confidence);
            self.strongest = self.strongest.max(confidence);
        }
        self.records += 1;
        self.confidence_counts[match confidence {
            Confidence::Unavailable => 0,
            Confidence::Low => 1,
            Confidence::Medium => 2,
            Confidence::High => 3,
        }] += 1;
        self.module_support += u64::from(support);
        if let Some(line) = line {
            self.first_source_line = Some(self.first_source_line.map_or(line, |old| old.min(line)));
        }
    }

    fn equivalent(self, other: Self) -> bool {
        // An import moving to another line is not a change of semantic edge.
        self.confidence_counts == other.confidence_counts
            && self.module_support == other.module_support
    }
}

impl Default for EvidenceSummary {
    fn default() -> Self {
        Self {
            records: 0,
            weakest: Confidence::Unavailable,
            strongest: Confidence::Unavailable,
            confidence_counts: [0; 4],
            module_support: 0,
            first_source_line: None,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EdgeComparison<'a> {
    pub from: &'a str,
    pub to: &'a str,
    /// None denotes a module edge; file-edge mechanisms stay distinct.
    pub file_kind: Option<EdgeKind>,
    pub before: Option<EvidenceSummary>,
    pub after: Option<EvidenceSummary>,
    pub disposition: Disposition,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Totals {
    pub recorded_on_both: usize,
    pub recorded_evidence_changed: usize,
    pub recorded_only_before: usize,
    pub recorded_only_after: usize,
    pub not_observed_before: usize,
    pub not_observed_after: usize,
}

impl Totals {
    fn observe(&mut self, disposition: Disposition) {
        match disposition {
            Disposition::RecordedOnBoth => self.recorded_on_both += 1,
            Disposition::RecordedEvidenceChanged => self.recorded_evidence_changed += 1,
            Disposition::RecordedOnlyBefore => self.recorded_only_before += 1,
            Disposition::RecordedOnlyAfter => self.recorded_only_after += 1,
            Disposition::NotObservedBefore => self.not_observed_before += 1,
            Disposition::NotObservedAfter => self.not_observed_after += 1,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphComparison<'a> {
    pub schema_version: u8,
    pub before_coverage: Coverage,
    pub after_coverage: Coverage,
    pub totals: Totals,
    pub edges: Vec<EdgeComparison<'a>>,
    pub output_truncated: bool,
    pub method: &'static str,
}

#[derive(Clone, Copy)]
struct Key<'a> {
    from: &'a str,
    to: &'a str,
    kind: Option<EdgeKind>,
}

fn rank(kind: Option<EdgeKind>) -> u8 {
    match kind {
        None => 0,
        Some(EdgeKind::Import) => 1,
        Some(EdgeKind::Include) => 2,
        Some(EdgeKind::Module) => 3,
        Some(EdgeKind::Reference) => 4,
        Some(EdgeKind::Package) => 5,
    }
}

impl Ord for Key<'_> {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (self.from, self.to, rank(self.kind)).cmp(&(other.from, other.to, rank(other.kind)))
    }
}
impl PartialOrd for Key<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl PartialEq for Key<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}
impl Eq for Key<'_> {}

fn index<'a>(
    dna: &'a RepositoryDna,
    side: usize,
    index: &mut BTreeMap<Key<'a>, [Option<EvidenceSummary>; 2]>,
    endpoint_bytes: &mut usize,
) -> Result<(), CompareError> {
    let graph = &dna.architecture;
    if graph
        .file_edges
        .len()
        .saturating_add(graph.module_edges.len())
        > MAX_INPUT_EDGES_PER_SNAPSHOT
    {
        return Err(CompareError::TooManyEdges);
    }
    if !graph.status.has_results() {
        return Ok(());
    }
    let file_edges = graph.file_edges.iter().map(|edge| {
        (
            edge.from.as_str(),
            edge.to.as_str(),
            Some(edge.kind),
            edge.confidence,
            0,
            (edge.line > 0).then_some(edge.line),
        )
    });
    let module_edges = graph.module_edges.iter().map(|edge| {
        (
            edge.from.as_str(),
            edge.to.as_str(),
            None,
            edge.confidence,
            edge.weight,
            None,
        )
    });
    for (from, to, kind, confidence, support, line) in file_edges.chain(module_edges) {
        if from.len() > MAX_ENDPOINT_BYTES || to.len() > MAX_ENDPOINT_BYTES {
            return Err(CompareError::EndpointBudgetExceeded);
        }
        *endpoint_bytes = endpoint_bytes
            .saturating_add(from.len())
            .saturating_add(to.len());
        if *endpoint_bytes > MAX_TOTAL_ENDPOINT_BYTES {
            return Err(CompareError::EndpointBudgetExceeded);
        }
        index.entry(Key { from, to, kind }).or_default()[side]
            .get_or_insert_with(EvidenceSummary::default)
            .add(confidence, support, line);
    }
    Ok(())
}

/// Compares edges already recorded in two offline snapshots. Direction and
/// file-edge mechanism are identity; no correspondence or deletion is inferred.
pub fn compare_recorded_edges<'a>(
    before: &'a RepositoryDna,
    after: &'a RepositoryDna,
    row_limit: usize,
) -> Result<GraphComparison<'a>, CompareError> {
    let before_coverage = Coverage::from_dna(before);
    let after_coverage = Coverage::from_dna(after);
    let mut records = BTreeMap::new();
    let mut endpoint_bytes = 0;
    index(before, 0, &mut records, &mut endpoint_bytes)?;
    index(after, 1, &mut records, &mut endpoint_bytes)?;
    let limit = row_limit.min(MAX_OUTPUT_ROWS);
    let mut edges = Vec::with_capacity(limit.min(records.len()));
    let output_truncated = records.len() > limit;
    let mut totals = Totals::default();
    for (key, [left, right]) in records {
        let disposition = match (left, right) {
            (Some(a), Some(b)) if a.equivalent(b) => Disposition::RecordedOnBoth,
            (Some(_), Some(_)) => Disposition::RecordedEvidenceChanged,
            (Some(_), None) if after_coverage.incomplete() => Disposition::NotObservedAfter,
            (Some(_), None) => Disposition::RecordedOnlyBefore,
            (None, Some(_)) if before_coverage.incomplete() => Disposition::NotObservedBefore,
            (None, Some(_)) => Disposition::RecordedOnlyAfter,
            (None, None) => continue,
        };
        totals.observe(disposition);
        if edges.len() < limit {
            edges.push(EdgeComparison {
                from: key.from,
                to: key.to,
                file_kind: key.kind,
                before: left,
                after: right,
                disposition,
            });
        }
    }
    Ok(GraphComparison {
        schema_version: 1,
        before_coverage,
        after_coverage,
        totals,
        edges,
        output_truncated,
        method: "Directed static evidence from recorded snapshots; absence never proves deletion or runtime behavior.",
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use repodna_core::model::architecture::{FileEdge, ModuleEdge};

    fn snapshot() -> RepositoryDna {
        let mut dna = RepositoryDna::new(Default::default(), Default::default());
        dna.architecture.status = SectionStatus::Analyzed;
        dna.structure.status = SectionStatus::Analyzed;
        dna
    }

    fn file(from: &str, to: &str, line: u32, confidence: Confidence) -> FileEdge {
        FileEdge {
            from: from.into(),
            to: to.into(),
            kind: EdgeKind::Import,
            line,
            confidence,
            specifier: None,
        }
    }

    #[test]
    fn ordering_direction_and_evidence_survive_a_bounded_output() {
        let (mut a, mut b) = (snapshot(), snapshot());
        a.architecture.file_edges = vec![
            file("z", "a", 3, Confidence::High),
            file("a", "z", 7, Confidence::High),
            file("b", "c", 9, Confidence::High),
        ];
        b.architecture.file_edges = vec![
            file("b", "c", 9, Confidence::Low),
            file("a", "z", 22, Confidence::High),
            file("a", "z", 23, Confidence::High),
        ];
        let report = compare_recorded_edges(&a, &b, 2).unwrap();
        assert!(report.output_truncated);
        assert_eq!(report.totals.recorded_evidence_changed, 2);
        assert_eq!(report.totals.recorded_only_before, 1);
        assert_eq!((report.edges[0].from, report.edges[0].to), ("a", "z"));
        assert_eq!(report.edges[0].after.unwrap().records, 2);
        assert_eq!(report.edges[1].after.unwrap().weakest, Confidence::Low);
        drop(report);
        b.architecture.file_edges.reverse();
        a.architecture.file_edges.reverse();
        let reversed = compare_recorded_edges(&a, &b, 2).unwrap();
        assert_eq!(reversed.edges[0].after.unwrap().first_source_line, Some(22));
        assert_eq!(reversed.edges[1].from, "b");
    }

    #[test]
    fn unknown_source_lines_do_not_hide_known_lines() {
        let (mut before, after) = (snapshot(), snapshot());
        before.architecture.file_edges = vec![
            file("a", "b", 0, Confidence::High),
            file("a", "b", 12, Confidence::High),
            file("a", "b", 7, Confidence::High),
            file("c", "d", 0, Confidence::High),
        ];
        let report = compare_recorded_edges(&before, &after, 10).unwrap();
        assert_eq!(report.edges[0].before.unwrap().records, 3);
        assert_eq!(report.edges[0].before.unwrap().first_source_line, Some(7));
        assert_eq!(report.edges[1].before.unwrap().first_source_line, None);
    }

    #[test]
    fn truncation_and_missing_sections_are_not_deletions() {
        let (mut a, mut b) = (snapshot(), snapshot());
        a.architecture
            .file_edges
            .push(file("a", "b", 3, Confidence::High));
        b.architecture.status = SectionStatus::Skipped;
        b.architecture
            .file_edges
            .push(file("b", "a", 4, Confidence::High));
        let report = compare_recorded_edges(&a, &b, 10).unwrap();
        assert_eq!(report.edges.len(), 1);
        assert_eq!(report.edges[0].disposition, Disposition::NotObservedAfter);
        assert_eq!(report.totals.recorded_only_before, 0);
        drop(report);
        b.architecture.status = SectionStatus::Analyzed;
        b.architecture.file_edges_truncated = true;
        let report = compare_recorded_edges(&a, &b, 10).unwrap();
        assert_eq!(report.totals.not_observed_after, 1);
        assert_eq!(report.totals.recorded_only_after, 1);
    }

    #[test]
    fn line_motion_is_only_evidence_location_and_module_weight_is_semantic() {
        let (mut a, mut b) = (snapshot(), snapshot());
        a.architecture
            .file_edges
            .push(file("a", "b", 1, Confidence::High));
        b.architecture
            .file_edges
            .push(file("a", "b", 9, Confidence::High));
        let module = |weight| ModuleEdge {
            from: "a".into(),
            to: "b".into(),
            weight,
            confidence: Confidence::High,
            samples: vec![],
        };
        a.architecture.module_edges.push(module(1));
        b.architecture.module_edges.push(module(2));
        let report = compare_recorded_edges(&a, &b, 10).unwrap();
        assert_eq!(report.edges[0].file_kind, None);
        assert_eq!(report.edges[0].after.unwrap().module_support, 2);
        assert_eq!(
            report.edges[0].disposition,
            Disposition::RecordedEvidenceChanged
        );
        assert_eq!(report.edges[1].disposition, Disposition::RecordedOnBoth);
        assert_eq!(report.edges[1].after.unwrap().first_source_line, Some(9));
    }

    #[test]
    fn oversized_endpoints_fail_closed() {
        let (mut a, b) = (snapshot(), snapshot());
        a.architecture.file_edges.push(file(
            &"x".repeat(MAX_ENDPOINT_BYTES + 1),
            "b",
            1,
            Confidence::High,
        ));
        assert_eq!(
            compare_recorded_edges(&a, &b, 10).unwrap_err(),
            CompareError::EndpointBudgetExceeded,
        );
    }
}
