//! Bounded reverse reachability over the architecture already present in a RepoDNA artifact.
//!
//! This is static evidence, not a guarantee that a source change alters runtime behavior.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;

use repodna_core::CancellationToken;
use repodna_core::confidence::Confidence;
use repodna_core::model::SectionStatus;
use repodna_core::model::architecture::{EdgeKind, FileEdge, ModuleEdge};
use repodna_core::model::artifact::RepositoryDna;
use repodna_core::model::structure::FileCategory;
use repodna_core::paths::normalize_relative;
use serde::Serialize;

use crate::graph::{Graph, strongly_connected_components};

/// Maximum distinct changed paths accepted by one request.
pub const MAX_CHANGES: usize = 4096;
/// Maximum lookback distance and resulting witness length.
pub const MAX_DEPTH: usize = 64;
/// Upper bound on caller-selected results per graph.
pub const MAX_RESULTS: usize = 4096;
const MAX_NODES: usize = 300_000;
const MAX_EDGES: usize = 1_000_000;
const MAX_CYCLE_MEMBERS: usize = 80;
const MAX_PATH_BYTES: usize = 4096;
const MAX_RESULT_ESTIMATED_BYTES: usize = 8 * 1024 * 1024;

/// Controls depth and presentation limits; graph coverage is reported separately.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImpactOptions {
    /// Reverse dependency hops from any known seed (zero returns seeds only).
    pub max_depth: usize,
    /// Maximum dependent findings and cycle summaries retained per graph.
    pub max_results: usize,
}

impl Default for ImpactOptions {
    fn default() -> Self {
        Self {
            max_depth: 12,
            max_results: 500,
        }
    }
}

/// Why an impact request could not be evaluated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImpactError {
    /// One of the bounds is outside the supported range.
    Bounds,
    /// An input is not a safe nonempty repository-relative path.
    Path,
    /// The supplied artifact is too large for this bounded operation.
    GraphLimit,
    /// The caller stopped the request.
    Cancelled,
}

impl fmt::Display for ImpactError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Bounds => "change count, depth, or result limit exceeds impact bounds",
            Self::Path => {
                "expected a nonempty repository-relative impact path without control characters"
            }
            Self::GraphLimit => "saved architecture exceeds the impact engine's graph size limit",
            Self::Cancelled => "impact analysis was cancelled",
        })
    }
}

impl std::error::Error for ImpactError {}

/// A normalized explicit changed file and what the snapshot can establish about it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangedFile {
    /// Normalized repository-relative path.
    pub path: String,
    /// Whether the snapshot inventories the file or a retained graph edge mentions it.
    pub observation: ChangeObservation,
    /// Explicit artifact module identity only; no parent-directory guess.
    pub module: Option<String>,
}

/// Observation of a changed path in the artifact, independent of impact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ChangeObservation {
    /// A structure inventory record exists.
    InInventory,
    /// Absent from inventory, but named by recorded architecture evidence.
    EdgeOnly,
    /// No inventory or retained graph evidence; not a proof of a deleted file.
    Unobserved,
}

/// Distinguishes candidate type from the confidence of each supporting edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ImpactKind {
    /// The recorded dependent references a changed seed in one hop.
    Direct,
    /// A retained dependency chain reaches a changed seed in at least two hops.
    Transitive,
}

/// Evidence on a single original-direction dependency step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImpactStep {
    /// File or module that depends on the next node.
    pub from: String,
    /// File or module that is depended on.
    pub to: String,
    /// Lexical resolution confidence of this step (not runtime confidence).
    pub confidence: Confidence,
    /// File-edge mechanism when available.
    pub kind: Option<EdgeKind>,
    /// Source line of the file-edge declaration when available.
    pub line: Option<u32>,
    /// Number of recorded file observations supporting a module edge.
    pub supporting_file_edges: Option<u32>,
}

/// One dependent with one deterministic shortest witness, not an exhaustive cause list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Dependent {
    /// Dependent file path or module identifier.
    pub id: String,
    /// Witness ends at this changed file or mapped module.
    pub seed: String,
    /// Number of captured edges from the dependent to the seed.
    pub distance: usize,
    /// Class based on witnessed distance.
    pub kind: ImpactKind,
    /// Weakest resolution confidence along the selected witness.
    pub confidence: Confidence,
    /// True only for a test file explicitly classified by the snapshot.
    pub potential_test: bool,
    /// Original import direction, from this dependent to the seed.
    pub witness: Vec<ImpactStep>,
}

/// One cyclic strongly connected component intersecting the visited neighborhood.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImpactCycle {
    /// Lexically sorted sample of all component members, not a traversal path.
    pub members: Vec<String>,
    /// Full count in the captured graph, even when the member list is abbreviated.
    pub member_count: usize,
}

/// An impact projection over either file or module edges.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Projection {
    /// Distinct changed nodes with snapshot evidence used as depth-zero seeds.
    pub seeds: usize,
    /// Dependents within the depth bound, before output truncation.
    pub matched: usize,
    /// Matched files explicitly classified as tests, before output truncation.
    pub potential_tests: usize,
    /// At least one captured unvisited incoming dependency crossed the depth limit.
    pub depth_limited: bool,
    /// Number of matched dependents not included in the response.
    pub omitted: usize,
    /// Whether the independent witness/cycle byte budget limited output.
    pub byte_limited: bool,
    /// Earliest by distance and then identifier.
    pub dependents: Vec<Dependent>,
    /// Cyclic components touching a seed or a matched dependent.
    pub cycles: Vec<ImpactCycle>,
    /// Number of such components not included in the response.
    pub cycles_omitted: usize,
}

/// Snapshot-bound, serializable impact assessment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImpactReport {
    /// Output contract version, independent of the artifact schema version.
    pub schema_version: u32,
    /// Revision of the supplied artifact, when reported by the analyzer.
    pub revision: Option<String>,
    /// Native artifact section status; unavailable sections cannot prove no impact.
    pub architecture_status: SectionStatus,
    /// Native artifact structure status; absent file records may be omitted.
    pub structure_status: SectionStatus,
    /// Whether the artifact's file edge limit cut off some evidence.
    pub file_edges_truncated: bool,
    /// Whether the artifact reported a structure cap.
    pub structure_truncated: bool,
    /// Unsafe, impossible, or conflicting graph/structure records not trusted.
    pub rejected_records: usize,
    /// Applied graph distance and output caps.
    pub options: ImpactOptions,
    /// Normalized changes ordered by path.
    pub changes: Vec<ChangedFile>,
    /// Potential file-level impact.
    pub files: Projection,
    /// Potential module-level impact.
    pub modules: Projection,
    /// Summary of what evidence can and cannot establish.
    pub methodology: &'static str,
}

#[derive(Clone, Copy)]
enum Edge<'a> {
    File(&'a FileEdge),
    Module(&'a ModuleEdge),
}

impl Edge<'_> {
    fn confidence(self) -> Confidence {
        match self {
            Self::File(row) => row.confidence,
            Self::Module(row) => row.confidence,
        }
    }

    fn is_better_than(self, old: Self) -> bool {
        let quality = |edge: Self| {
            (
                edge.confidence(),
                match edge {
                    Self::File(row) => std::cmp::Reverse(row.line),
                    Self::Module(_) => std::cmp::Reverse(0),
                },
                match edge {
                    Self::File(row) => match row.kind {
                        EdgeKind::Import => 5,
                        EdgeKind::Include => 4,
                        EdgeKind::Module => 3,
                        EdgeKind::Package => 2,
                        EdgeKind::Reference => 1,
                    },
                    Self::Module(row) => row.weight,
                },
            )
        };
        quality(self) > quality(old)
    }

    fn step(self, from: &str, to: &str) -> ImpactStep {
        let (kind, line, supporting_file_edges) = match self {
            Self::File(row) => (Some(row.kind), (row.line > 0).then_some(row.line), None),
            Self::Module(row) => (None, None, Some(row.weight)),
        };
        ImpactStep {
            from: from.into(),
            to: to.into(),
            confidence: self.confidence(),
            kind,
            line,
            supporting_file_edges,
        }
    }
}

fn safe_input(path: &str) -> Option<String> {
    if path.len() > MAX_PATH_BYTES || path.chars().any(char::is_control) {
        return None;
    }
    normalize_relative(path).filter(|path| !path.is_empty())
}

fn canonical_artifact(path: &str) -> bool {
    // Artifact paths obey the shared slash contract; malformed entries do not
    // acquire identity by normalization (e.g. aliasing a different observed file).
    safe_input(path).is_some_and(|normalized| normalized == path)
}

fn cancellation(cancel: &CancellationToken) -> Result<(), ImpactError> {
    cancel.check().map_err(|_| ImpactError::Cancelled)
}

#[derive(Clone, Copy)]
struct Visit {
    depth: usize,
    seed: usize,
    next: Option<usize>,
}

struct ReverseIndex<'a> {
    nodes: Vec<&'a str>,
    positions: BTreeMap<&'a str, usize>,
    reverse: Graph,
    evidence: BTreeMap<(usize, usize), Edge<'a>>,
}

impl<'a> ReverseIndex<'a> {
    fn new(nodes: BTreeSet<&'a str>) -> Result<Self, ImpactError> {
        if nodes.len() > MAX_NODES {
            return Err(ImpactError::GraphLimit);
        }
        let nodes: Vec<_> = nodes.into_iter().collect();
        let positions = nodes.iter().enumerate().map(|(i, id)| (*id, i)).collect();
        let reverse = Graph::new(nodes.len());
        Ok(Self {
            nodes,
            positions,
            reverse,
            evidence: BTreeMap::new(),
        })
    }

    fn edge(&mut self, from: &str, to: &str, edge: Edge<'a>) -> bool {
        let (Some(&dependent), Some(&dependency)) =
            (self.positions.get(from), self.positions.get(to))
        else {
            return false;
        };
        self.evidence
            .entry((dependent, dependency))
            .and_modify(|old| {
                if edge.is_better_than(*old) {
                    *old = edge;
                }
            })
            .or_insert_with(|| {
                self.reverse.add_edge(dependency, dependent);
                edge
            });
        true
    }

    fn project(
        &mut self,
        seeds: &BTreeSet<&str>,
        tests: &BTreeSet<&str>,
        options: ImpactOptions,
        cancel: &CancellationToken,
    ) -> Result<Projection, ImpactError> {
        self.reverse.finish();
        let mut visits = vec![None; self.nodes.len()];
        let mut queue = VecDeque::new();
        for id in seeds {
            if let Some(&index) = self.positions.get(id) {
                visits[index] = Some(Visit {
                    depth: 0,
                    seed: index,
                    next: None,
                });
                queue.push_back(index);
            }
        }
        let seed_count = queue.len();
        if seed_count == 0 {
            return Ok(Projection::default());
        }

        let mut matches = Vec::new();
        while let Some(node) = queue.pop_front() {
            cancellation(cancel)?;
            let Some(visit) = visits[node] else { continue };
            if visit.depth == options.max_depth {
                continue;
            }
            for &dependent in self.reverse.successors(node) {
                if visits[dependent].is_none() {
                    visits[dependent] = Some(Visit {
                        depth: visit.depth + 1,
                        seed: visit.seed,
                        next: Some(node),
                    });
                    matches.push((visit.depth + 1, dependent));
                    queue.push_back(dependent);
                }
            }
        }

        let depth_limited = visits.iter().enumerate().any(|(node, visit)| {
            visit.is_some_and(|visit| visit.depth == options.max_depth)
                && self
                    .reverse
                    .successors(node)
                    .iter()
                    .any(|&child| visits[child].is_none())
        });
        let potential_tests = matches
            .iter()
            .filter(|&&(_, id)| tests.contains(self.nodes[id]))
            .count();
        matches.sort_unstable();
        let mut dependents = Vec::with_capacity(options.max_results.min(matches.len()));
        let mut estimated_bytes = 0usize;
        let mut byte_limited = false;
        for &(distance, index) in matches.iter().take(options.max_results) {
            cancellation(cancel)?;
            let Some(visit) = visits[index] else { continue };
            let mut witness = Vec::with_capacity(distance);
            let mut node = index;
            let mut confidence = Confidence::High;
            while let Some(next) = visits[node].and_then(|v| v.next) {
                let edge = self.evidence[&(node, next)];
                confidence = confidence.weakest(edge.confidence());
                witness.push(edge.step(self.nodes[node], self.nodes[next]));
                node = next;
            }
            // Bound the total cloned witness strings even if a hostile artifact
            // maximizes path length and fanout. Keys/escaped JSON can be larger;
            // this lower-level limit guards retained allocations.
            let cost = 256
                + self.nodes[index].len()
                + self.nodes[visit.seed].len()
                + witness
                    .iter()
                    .map(|step| 128 + step.from.len() + step.to.len())
                    .sum::<usize>();
            if estimated_bytes + cost > MAX_RESULT_ESTIMATED_BYTES {
                byte_limited = true;
                break;
            }
            estimated_bytes += cost;
            dependents.push(Dependent {
                id: self.nodes[index].into(),
                seed: self.nodes[visit.seed].into(),
                distance,
                kind: if distance == 1 {
                    ImpactKind::Direct
                } else {
                    ImpactKind::Transitive
                },
                confidence,
                potential_test: tests.contains(self.nodes[index]),
                witness,
            });
        }

        // SCC is invariant under reversing all edges. One existing iterative
        // graph algorithm supplies global captured cycle boundaries.
        let mut cycles = Vec::new();
        let mut cycles_omitted = 0;
        cancellation(cancel)?;
        for members in strongly_connected_components(&self.reverse) {
            cancellation(cancel)?;
            if !members.iter().any(|&id| visits[id].is_some())
                || (members.len() == 1
                    && !self.reverse.successors(members[0]).contains(&members[0]))
            {
                continue;
            }
            let cost = 128
                + members
                    .iter()
                    .take(MAX_CYCLE_MEMBERS)
                    .map(|&id| self.nodes[id].len() + 8)
                    .sum::<usize>();
            if cycles.len() >= options.max_results
                || estimated_bytes + cost > MAX_RESULT_ESTIMATED_BYTES
            {
                byte_limited |= estimated_bytes + cost > MAX_RESULT_ESTIMATED_BYTES;
                cycles_omitted += 1;
                continue;
            }
            estimated_bytes += cost;
            cycles.push(ImpactCycle {
                member_count: members.len(),
                members: members
                    .iter()
                    .take(MAX_CYCLE_MEMBERS)
                    .map(|&id| self.nodes[id].into())
                    .collect(),
            });
        }

        Ok(Projection {
            seeds: seed_count,
            matched: matches.len(),
            potential_tests,
            depth_limited,
            omitted: matches.len() - dependents.len(),
            byte_limited,
            dependents,
            cycles,
            cycles_omitted,
        })
    }
}

/// Derives deterministic impact from stored structure and architecture; never reads source paths.
///
/// Returns coverage and empty/partial observations rather than assuming that the artifact's
/// retained static graph is complete. Depth is minimum distance to any changed node.
pub fn analyze_impact(
    dna: &RepositoryDna,
    changed: &[String],
    options: ImpactOptions,
    cancel: &CancellationToken,
) -> Result<ImpactReport, ImpactError> {
    cancellation(cancel)?;
    if changed.len() > MAX_CHANGES
        || options.max_depth > MAX_DEPTH
        || !(1..=MAX_RESULTS).contains(&options.max_results)
    {
        return Err(ImpactError::Bounds);
    }
    let changes: BTreeSet<_> = changed
        .iter()
        .map(|path| safe_input(path).ok_or(ImpactError::Path))
        .collect::<Result<_, _>>()?;
    let architecture = &dna.architecture;
    let structure = &dna.structure;
    if structure.files.len() > MAX_NODES
        || architecture.modules.len() > MAX_NODES
        || architecture.file_edges.len() > MAX_EDGES
        || architecture.module_edges.len() > MAX_EDGES
    {
        return Err(ImpactError::GraphLimit);
    }

    let mut rejected_records = 0;
    let mut inventory: BTreeMap<&str, Option<_>> = BTreeMap::new();
    let structure_files = if structure.status.has_results() {
        structure.files.as_slice()
    } else {
        rejected_records += structure.files.len();
        &[]
    };
    for record in structure_files {
        cancellation(cancel)?;
        if !canonical_artifact(&record.path) {
            rejected_records += 1;
            continue;
        }
        inventory
            .entry(record.path.as_str())
            .and_modify(|old| {
                // A duplicate record is ambiguous, independent of input order.
                rejected_records += 1 + usize::from(old.take().is_some());
            })
            .or_insert(Some(record));
    }
    let (modules, file_edges, module_edges) = if architecture.status.has_results() {
        (
            architecture.modules.as_slice(),
            architecture.file_edges.as_slice(),
            architecture.module_edges.as_slice(),
        )
    } else {
        rejected_records += architecture.modules.len()
            + architecture.file_edges.len()
            + architecture.module_edges.len();
        (&[][..], &[][..], &[][..])
    };
    let mut module_nodes = BTreeSet::new();
    for module in modules {
        cancellation(cancel)?;
        if !canonical_artifact(&module.id) || !module_nodes.insert(module.id.as_str()) {
            rejected_records += 1;
        }
    }
    let mut file_nodes: BTreeSet<_> = inventory
        .iter()
        .filter_map(|(&id, record)| record.map(|_| id))
        .collect();
    for edge in file_edges {
        cancellation(cancel)?;
        if edge.confidence != Confidence::Unavailable
            && canonical_artifact(&edge.from)
            && canonical_artifact(&edge.to)
        {
            file_nodes.insert(&edge.from);
            file_nodes.insert(&edge.to);
            if file_nodes.len() > MAX_NODES {
                return Err(ImpactError::GraphLimit);
            }
        }
    }
    let mut file_index = ReverseIndex::new(file_nodes)?;
    let mut module_index = ReverseIndex::new(module_nodes)?;
    for edge in file_edges {
        cancellation(cancel)?;
        if edge.confidence == Confidence::Unavailable
            || !file_index.edge(&edge.from, &edge.to, Edge::File(edge))
        {
            rejected_records += 1;
        }
    }
    for edge in module_edges {
        cancellation(cancel)?;
        // Weights count supporting file observations; reject an unsupported edge.
        if edge.confidence == Confidence::Unavailable
            || edge.weight == 0
            || !module_index.edge(&edge.from, &edge.to, Edge::Module(edge))
        {
            rejected_records += 1;
        }
    }

    let change_rows: Vec<_> = changes
        .iter()
        .map(|path| {
            let record = inventory.get(path.as_str()).and_then(|row| *row);
            let module = record
                .and_then(|record| record.module.as_deref())
                .filter(|id| module_index.positions.contains_key(id))
                .map(str::to_owned);
            let observation = if record.is_some() {
                ChangeObservation::InInventory
            } else if file_index.positions.contains_key(path.as_str()) {
                ChangeObservation::EdgeOnly
            } else {
                ChangeObservation::Unobserved
            };
            ChangedFile {
                path: path.clone(),
                observation,
                module,
            }
        })
        .collect();
    let file_seeds = changes.iter().map(String::as_str).collect();
    let module_seeds = change_rows
        .iter()
        .filter_map(|row| row.module.as_deref())
        .collect();
    let tests = inventory
        .iter()
        .filter_map(|(&id, record)| {
            record
                .filter(|row| row.category == FileCategory::Test && row.is_first_party_code())
                .map(|_| id)
        })
        .collect();
    let files = file_index.project(&file_seeds, &tests, options, cancel)?;
    let modules = module_index.project(&module_seeds, &BTreeSet::new(), options, cancel)?;
    Ok(ImpactReport {
        schema_version: 1,
        revision: dna.analysis_metadata.revision.clone(),
        architecture_status: architecture.status,
        structure_status: structure.status,
        file_edges_truncated: architecture.file_edges_truncated,
        structure_truncated: structure.truncated,
        rejected_records,
        options,
        changes: change_rows,
        files,
        modules,
        methodology: "Minimum reverse dependency distance in the captured static architecture. One deterministic shortest witness per dependent, with weakest-link resolution confidence. Tests are snapshot classifications, not coverage. Ignored, truncated, unresolved, generated, dynamic, and unobserved dependencies can be missing; no runtime guarantee.",
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use repodna_core::model::architecture::{ModuleKind, ModuleRecord};
    use repodna_core::model::structure::FileRecord;

    fn graph() -> RepositoryDna {
        let mut dna = RepositoryDna::new(Default::default(), Default::default());
        dna.architecture.status = SectionStatus::Analyzed;
        dna.structure.status = SectionStatus::Analyzed;
        dna
    }

    fn file(dna: &mut RepositoryDna, path: &str, module: &str, cat: FileCategory) {
        let mut row = FileRecord::new(path, cat, 20);
        row.module = Some(module.to_owned());
        dna.structure.files.push(row);
    }

    fn edge(dna: &mut RepositoryDna, from: &str, to: &str, confidence: Confidence) {
        dna.architecture.file_edges.push(FileEdge {
            from: from.into(),
            to: to.into(),
            kind: EdgeKind::Import,
            line: 4,
            confidence,
            specifier: Some("not reproduced in public analysis".into()),
        });
    }

    fn module(dna: &mut RepositoryDna, id: &str) {
        dna.architecture.modules.push(ModuleRecord {
            id: id.into(),
            name: id.into(),
            path: id.into(),
            kind: ModuleKind::Package,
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
        });
    }

    fn analyze(
        dna: &RepositoryDna,
        changed: &[&str],
        max_depth: usize,
        max_results: usize,
    ) -> ImpactReport {
        analyze_impact(
            dna,
            &changed.iter().map(|s| (*s).into()).collect::<Vec<_>>(),
            ImpactOptions {
                max_depth,
                max_results,
            },
            &CancellationToken::new(),
        )
        .expect("impact report")
    }

    #[test]
    fn witness_uses_original_edge_direction_and_weakest_confidence() {
        let mut dna = graph();
        file(&mut dna, "lib/a.ts", "lib", FileCategory::Source);
        file(&mut dna, "app/b.ts", "app", FileCategory::Source);
        file(&mut dna, "test/c.ts", "test", FileCategory::Test);
        file(&mut dna, "test/unrelated.ts", "test", FileCategory::Test);
        edge(&mut dna, "app/b.ts", "lib/a.ts", Confidence::High);
        edge(&mut dna, "test/c.ts", "app/b.ts", Confidence::Low);
        edge(&mut dna, "lib/a.ts", "other.ts", Confidence::High);
        let out = analyze(&dna, &["lib\\a.ts"], 10, 20);
        assert_eq!(out.files.matched, 2);
        assert_eq!(out.files.potential_tests, 1);
        let path = &out.files.dependents[1];
        assert_eq!(
            (&*path.id, path.kind, path.confidence),
            ("test/c.ts", ImpactKind::Transitive, Confidence::Low)
        );
        assert_eq!(
            path.witness
                .iter()
                .map(|s| (s.from.as_str(), s.to.as_str()))
                .collect::<Vec<_>>(),
            [("test/c.ts", "app/b.ts"), ("app/b.ts", "lib/a.ts")]
        );
        assert!(path.potential_test);
    }

    #[test]
    fn graph_order_and_duplicate_changes_do_not_affect_tied_witness() {
        let mut dna = graph();
        for (from, to) in [
            ("tip.ts", "z.ts"),
            ("tip.ts", "b.ts"),
            ("z.ts", "a.ts"),
            ("b.ts", "a.ts"),
            ("b.ts", "b0.ts"),
        ] {
            edge(&mut dna, from, to, Confidence::High);
        }
        let first = analyze(&dna, &["b0.ts", "a.ts", "./a.ts"], 10, 20);
        dna.architecture.file_edges.reverse();
        let second = analyze(&dna, &["a.ts", "b0.ts"], 10, 20);
        assert_eq!(first, second);
        let tip = &first.files.dependents[2];
        assert_eq!(
            (&*tip.id, &*tip.seed, &*tip.witness[0].to),
            ("tip.ts", "a.ts", "b.ts")
        );
    }

    #[test]
    fn cycle_members_and_depth_zero_are_explicit() {
        let mut dna = graph();
        edge(&mut dna, "a", "b", Confidence::High);
        edge(&mut dna, "b", "a", Confidence::High);
        edge(&mut dna, "a", "a", Confidence::High);
        edge(&mut dna, "z", "z", Confidence::High);
        let out = analyze(&dna, &["a"], 0, 1);
        assert_eq!(out.files.matched, 0);
        assert!(out.files.depth_limited);
        assert_eq!(
            out.files.cycles,
            [ImpactCycle {
                members: vec!["a".into(), "b".into()],
                member_count: 2
            }]
        );
        let out = analyze(&dna, &["z"], 0, 1);
        assert_eq!(out.files.cycles[0].members, ["z"]);
        assert!(!out.files.depth_limited);
    }

    #[test]
    fn depth_and_presentation_limits_are_independent() {
        let mut dna = graph();
        for n in ["b", "c"] {
            file(&mut dna, n, "", FileCategory::Test);
            edge(&mut dna, n, "a", Confidence::High);
        }
        edge(&mut dna, "d", "b", Confidence::High);
        let out = analyze(&dna, &["a"], 1, 1);
        assert_eq!(
            (
                out.files.matched,
                out.files.omitted,
                out.files.potential_tests
            ),
            (2, 1, 2)
        );
        assert!(out.files.depth_limited);
        let out = analyze(&dna, &["a"], 2, 1);
        assert_eq!((out.files.matched, out.files.omitted), (3, 2));
        assert!(!out.files.depth_limited);
    }

    #[test]
    fn module_projection_uses_explicit_mapping_and_aggregated_edges() {
        let mut dna = graph();
        module(&mut dna, "lib");
        module(&mut dna, "app");
        file(&mut dna, "lib/a", "lib", FileCategory::Source);
        file(&mut dna, "lib/no-mapping", "unknown", FileCategory::Source);
        dna.architecture.module_edges.push(ModuleEdge {
            from: "app".into(),
            to: "lib".into(),
            weight: 4,
            confidence: Confidence::Medium,
            samples: vec![],
        });
        let out = analyze(&dna, &["lib/a", "lib/no-mapping"], 4, 10);
        assert_eq!(out.changes[0].module.as_deref(), Some("lib"));
        assert!(out.changes[1].module.is_none());
        assert_eq!(
            out.modules.dependents[0].witness[0].supporting_file_edges,
            Some(4)
        );
        assert_eq!(out.files.matched, 0);
    }

    #[test]
    fn missing_partial_and_untrusted_evidence_remain_distinct() {
        let mut dna = graph();
        dna.architecture.status = SectionStatus::Partial;
        dna.architecture.file_edges_truncated = true;
        dna.structure.truncated = true;
        file(&mut dna, "present", "lib", FileCategory::Source);
        edge(&mut dna, "../do-not-report", "present", Confidence::High);
        edge(&mut dna, "recorded", "present", Confidence::Medium);
        edge(&mut dna, "maybe", "present", Confidence::Unavailable);
        let out = analyze(&dna, &["missing", "present", "recorded"], 4, 20);
        assert_eq!(out.architecture_status, SectionStatus::Partial);
        assert!(out.file_edges_truncated && out.structure_truncated);
        assert_eq!(out.rejected_records, 2);
        assert_eq!(
            out.changes
                .iter()
                .map(|r| r.observation)
                .collect::<Vec<_>>(),
            [
                ChangeObservation::Unobserved,
                ChangeObservation::InInventory,
                ChangeObservation::EdgeOnly
            ]
        );
    }

    #[test]
    fn contradictory_structure_cannot_seed_modules_or_label_tests() {
        for status in [SectionStatus::Skipped, SectionStatus::Unavailable] {
            let mut dna = graph();
            dna.structure.status = status;
            module(&mut dna, "lib");
            file(&mut dna, "src/root", "lib", FileCategory::Source);
            file(&mut dna, "tests/caller", "lib", FileCategory::Test);
            file(&mut dna, "src/orphan", "lib", FileCategory::Source);
            edge(&mut dna, "tests/caller", "src/root", Confidence::High);

            let report = analyze(&dna, &["src/root", "src/orphan"], 4, 10);
            assert_eq!(report.structure_status, status);
            assert_eq!(report.rejected_records, 3);
            assert_eq!(report.changes[0].observation, ChangeObservation::Unobserved);
            assert_eq!(report.changes[1].observation, ChangeObservation::EdgeOnly);
            assert!(report.changes.iter().all(|row| row.module.is_none()));
            assert_eq!(report.modules.seeds, 0);
            assert_eq!(report.files.seeds, 1);
            assert_eq!(report.files.matched, 1);
            assert_eq!(report.files.potential_tests, 0);
            assert!(!report.files.dependents[0].potential_test);
        }
    }

    #[test]
    fn ambiguous_inventory_does_not_make_a_file_observed_or_a_seed() {
        let mut dna = graph();
        module(&mut dna, "lib");
        file(&mut dna, "src/root", "lib", FileCategory::Source);
        file(&mut dna, "src/root", "lib", FileCategory::Test);
        file(&mut dna, "src/root", "lib", FileCategory::Source);

        let report = analyze(&dna, &["src/root"], 4, 10);
        assert_eq!(report.rejected_records, 3);
        assert_eq!(report.changes[0].observation, ChangeObservation::Unobserved);
        assert_eq!(report.files.seeds, 0);
        assert_eq!(report.modules.seeds, 0);
        assert!(report.changes[0].module.is_none());

        edge(&mut dna, "src/caller", "src/root", Confidence::High);
        let report = analyze(&dna, &["src/root"], 4, 10);
        assert_eq!(report.changes[0].observation, ChangeObservation::EdgeOnly);
        assert_eq!(report.files.seeds, 1);
        assert_eq!(report.files.matched, 1);
        assert_eq!(report.modules.seeds, 0);
        dna.structure.files.reverse();
        assert_eq!(report, analyze(&dna, &["src/root"], 4, 10));
    }

    #[test]
    fn partial_structure_keeps_independently_observed_test_metadata() {
        let mut dna = graph();
        dna.structure.status = SectionStatus::Partial;
        module(&mut dna, "lib");
        file(&mut dna, "src/root", "lib", FileCategory::Source);
        file(&mut dna, "tests/caller", "lib", FileCategory::Test);
        edge(&mut dna, "tests/caller", "src/root", Confidence::High);

        let report = analyze(&dna, &["src/root"], 4, 10);
        assert_eq!(report.structure_status, SectionStatus::Partial);
        assert_eq!(
            report.changes[0].observation,
            ChangeObservation::InInventory
        );
        assert_eq!(report.changes[0].module.as_deref(), Some("lib"));
        assert_eq!(report.modules.seeds, 1);
        assert_eq!(report.files.potential_tests, 1);
        assert!(report.files.dependents[0].potential_test);
        assert_eq!(report.rejected_records, 0);
    }

    #[test]
    fn invalid_inputs_and_cancellation_do_not_return_reports() {
        let dna = graph();
        let cancel = CancellationToken::new();
        for path in [
            "",
            "../outside",
            "C:\\secret",
            "//server/share",
            "src/\nfile",
        ] {
            assert_eq!(
                analyze_impact(&dna, &[path.into()], ImpactOptions::default(), &cancel),
                Err(ImpactError::Path)
            );
        }
        assert_eq!(
            analyze_impact(
                &dna,
                &[],
                ImpactOptions {
                    max_depth: MAX_DEPTH + 1,
                    max_results: 2
                },
                &cancel
            ),
            Err(ImpactError::Bounds)
        );
        cancel.cancel();
        assert_eq!(
            analyze_impact(&dna, &[], ImpactOptions::default(), &cancel),
            Err(ImpactError::Cancelled)
        );
    }

    #[test]
    fn skipped_graph_does_not_promote_contradictory_edges() {
        let mut dna = graph();
        dna.architecture.status = SectionStatus::Skipped;
        file(&mut dna, "known", "lib", FileCategory::Source);
        edge(&mut dna, "untrusted", "known", Confidence::High);
        let report = analyze(&dna, &["known"], 12, 12);
        assert_eq!(report.architecture_status, SectionStatus::Skipped);
        assert_eq!(report.rejected_records, 1);
        assert_eq!(report.files.matched, 0);
        assert_eq!(
            report.changes[0].observation,
            ChangeObservation::InInventory
        );
    }

    #[test]
    fn strongest_duplicate_edge_is_order_independent() {
        let mut dna = graph();
        edge(&mut dna, "dependent", "base", Confidence::Medium);
        edge(&mut dna, "dependent", "base", Confidence::High);
        let first = analyze(&dna, &["base"], 2, 10);
        dna.architecture.file_edges.reverse();
        assert_eq!(first, analyze(&dna, &["base"], 2, 10));
        assert_eq!(first.files.dependents[0].confidence, Confidence::High);
    }

    #[test]
    fn long_witness_paths_cannot_exhaust_retained_output() {
        let mut dna = graph();
        let longer = "x".repeat(3500);
        let seed = format!("{longer}/0");
        let middle = format!("{longer}/1");
        edge(&mut dna, &middle, &seed, Confidence::High);
        for i in 0..750 {
            edge(
                &mut dna,
                &format!("{longer}/leaf-{i:04}"),
                &middle,
                Confidence::High,
            );
        }
        let report = analyze(&dna, &[&seed], 4, 1024);
        assert_eq!(report.files.matched, 751);
        assert!(report.files.byte_limited);
        assert!(report.files.omitted > 0);
        assert_eq!(report.files.omitted + report.files.dependents.len(), 751);
    }

    #[test]
    fn large_deep_chain_keeps_bounded_witness_without_recursion() {
        let mut dna = graph();
        for id in 1..20_000 {
            edge(
                &mut dna,
                &format!("f{id:05}"),
                &format!("f{:05}", id - 1),
                Confidence::High,
            );
        }
        let out = analyze(&dna, &["f00000"], 64, 2);
        assert_eq!((out.files.matched, out.files.omitted), (64, 62));
        assert!(out.files.depth_limited);
        assert_eq!(out.files.dependents[1].witness.len(), 2);
    }
}
