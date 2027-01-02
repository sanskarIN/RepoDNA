//! Architecture coupling, layering, stability, and cycle-breaking diagnostics.
//!
//! All diagnostics operate purely on a saved [`ArchitectureReport`] without re-reading
//! repository files, producing deterministic, bounded, evidence-backed summaries.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap};

use repodna_core::confidence::Confidence;
use repodna_core::model::architecture::{ArchitectureReport, ModuleEdge};
use serde::Serialize;

/// Tuning parameters for [`diagnose_architecture`].
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticsOptions {
    /// Minimum afferent coupling (`fan_in`) for a module to be treated as a stable core
    /// candidate when checking the Stable Dependencies Principle (SDP).
    pub sdp_min_fan_in: u32,
    /// Minimum instability increase (`target.instability - source.instability`) required
    /// to flag an SDP violation.
    pub sdp_min_instability_delta: f64,
    /// Maximum number of top hubs, violations, and cycle-break suggestions retained.
    pub max_items: usize,
    /// Custom layer rules. When empty, [`default_layer_rules`] are applied.
    pub layer_rules: Vec<LayerRule>,
}

impl Default for DiagnosticsOptions {
    fn default() -> Self {
        Self {
            sdp_min_fan_in: 2,
            sdp_min_instability_delta: 0.35,
            max_items: 100,
            layer_rules: Vec::new(),
        }
    }
}

/// Structural role inferred from a module's afferent and efferent coupling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ModuleRole {
    /// Heavily depended on (`fan_in >= 3`) with low outgoing coupling (`instability <= 0.35`).
    CoreHub,
    /// Coordinates many modules (`fan_out >= 3`) with high outgoing coupling (`instability >= 0.70`).
    Orchestrator,
    /// Depended on by others with zero outgoing dependencies (`fan_in > 0 && fan_out == 0`).
    LeafUtility,
    /// Connected in both directions without extreme skew.
    Balanced,
    /// No internal module edges in either direction.
    Isolated,
}

/// Coupling metrics computed for one module.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModuleCoupling {
    /// Stable module identifier.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Distinct modules depending on this module.
    pub fan_in: u32,
    /// Distinct modules this module depends on.
    pub fan_out: u32,
    /// Total supporting file-level edges entering this module.
    pub edge_weight_in: u64,
    /// Total supporting file-level edges leaving this module.
    pub edge_weight_out: u64,
    /// Instability metric `fan_out / (fan_in + fan_out)` in `[0.0, 1.0]`.
    pub instability: f64,
    /// Inferred structural role.
    pub role: ModuleRole,
    /// Inferred conventional architectural layer, if matched.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inferred_layer: Option<String>,
}

/// A directional boundary rule forbidding `from_layer` from depending on `forbidden_target_layer`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LayerRule {
    /// Source architectural layer name (case-insensitive).
    pub from_layer: String,
    /// Target architectural layer that `from_layer` should not depend on.
    pub forbidden_target_layer: String,
    /// Human-readable explanation of why the dependency direction is discouraged.
    pub rationale: String,
}

/// A module edge that crosses a disallowed architectural layer boundary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LayerViolation {
    /// Dependent module identifier.
    pub from: String,
    /// Dependency module identifier.
    pub to: String,
    /// Inferred layer of `from`.
    pub from_layer: String,
    /// Inferred layer of `to`.
    pub to_layer: String,
    /// Number of file-level edges supporting this module edge.
    pub weight: u32,
    /// Strongest confidence among supporting edges.
    pub confidence: Confidence,
    /// Rationale from the violated [`LayerRule`].
    pub rationale: String,
}

/// A Stable Dependencies Principle (SDP) violation: a relatively stable module depends
/// on a significantly more unstable module.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StableDependencyViolation {
    /// More-stable dependent module.
    pub from: String,
    /// Less-stable dependency module.
    pub to: String,
    /// Instability of `from`.
    pub from_instability: f64,
    /// Instability of `to`.
    pub to_instability: f64,
    /// `to_instability - from_instability`.
    pub instability_delta: f64,
    /// Supporting file-level edge count.
    pub weight: u32,
    /// Resolution confidence of the module edge.
    pub confidence: Confidence,
}

/// A ranked recommendation for the lowest-cost edge to remove or invert to break a cycle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CycleBreakSuggestion {
    /// Identifier of the cycle from the architecture report.
    pub cycle_id: String,
    /// Sorted list of modules participating in the cycle.
    pub cycle_members: Vec<String>,
    /// Source module of the recommended cut edge.
    pub cut_from: String,
    /// Target module of the recommended cut edge.
    pub cut_to: String,
    /// Supporting file-level edge count of the recommended cut edge.
    pub weight: u32,
    /// Resolution confidence of the recommended cut edge.
    pub confidence: Confidence,
    /// Explanation of why this edge is the lowest-cost break point.
    pub reason: String,
}

/// Summary statistics across the module graph.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CouplingSummary {
    /// Total modules inspected.
    pub module_count: usize,
    /// Total module-level edges inspected.
    pub edge_count: usize,
    /// Mean instability across connected modules (`0.0` when no connected modules exist).
    pub average_instability: f64,
    /// Number of modules classified as [`ModuleRole::CoreHub`].
    pub core_hubs: usize,
    /// Number of modules classified as [`ModuleRole::Orchestrator`].
    pub orchestrators: usize,
    /// Number of modules classified as [`ModuleRole::Isolated`].
    pub isolated: usize,
    /// Graph density `edges / (n * (n - 1))` in `[0.0, 1.0]`.
    pub graph_density: f64,
}

/// Complete architecture diagnostics report.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchitectureDiagnosticsReport {
    /// High-level summary counts and density metrics.
    pub summary: CouplingSummary,
    /// Per-module coupling metrics, sorted by `fan_in` descending then `id`.
    pub modules: Vec<ModuleCoupling>,
    /// Layer boundary violations, sorted by `weight` descending then `(from, to)`.
    pub layer_violations: Vec<LayerViolation>,
    /// Stable Dependencies Principle violations, sorted by `instability_delta` descending.
    pub sdp_violations: Vec<StableDependencyViolation>,
    /// Lowest-cost edge suggestions for breaking module cycles.
    pub cycle_breaks: Vec<CycleBreakSuggestion>,
}

/// Built-in conventional layer boundary rules:
///
/// * `core` should not depend on `application`, `infrastructure`, or `interface`.
/// * `application` should not depend on `interface`.
/// * `infrastructure` should not depend on `interface`.
#[must_use]
pub fn default_layer_rules() -> Vec<LayerRule> {
    vec![
        LayerRule {
            from_layer: "core".into(),
            forbidden_target_layer: "interface".into(),
            rationale: "Core domain/model modules should remain independent of UI, CLI, or HTTP interface layers.".into(),
        },
        LayerRule {
            from_layer: "core".into(),
            forbidden_target_layer: "infrastructure".into(),
            rationale: "Core domain/model modules should not depend directly on storage, Git, or I/O adapters.".into(),
        },
        LayerRule {
            from_layer: "core".into(),
            forbidden_target_layer: "application".into(),
            rationale: "Core domain/model modules should not depend upward on orchestration or application services.".into(),
        },
        LayerRule {
            from_layer: "application".into(),
            forbidden_target_layer: "interface".into(),
            rationale: "Application and engine layers should not depend on presentation or CLI entrypoints.".into(),
        },
        LayerRule {
            from_layer: "infrastructure".into(),
            forbidden_target_layer: "interface".into(),
            rationale: "Infrastructure adapters should not depend on presentation or CLI entrypoints.".into(),
        },
    ]
}

/// Infers a conventional architectural layer name from a module identifier or path.
#[must_use]
pub fn infer_layer_name(module_id: &str) -> Option<&'static str> {
    let lower = module_id.to_ascii_lowercase();
    let tokens: Vec<&str> = lower
        .split(['/', '-', '_', '.'])
        .filter(|segment| !segment.is_empty())
        .collect();
    let has = |candidates: &[&str]| tokens.iter().any(|token| candidates.contains(token));

    if has(&[
        "cli", "ui", "web", "desktop", "frontend", "server", "http", "api", "routes",
        "controllers", "views", "presentation", "wasm",
    ]) {
        return Some("interface");
    }
    if has(&[
        "core", "domain", "model", "models", "types", "schema", "entities", "kernel", "common",
        "shared",
    ]) {
        return Some("core");
    }
    if has(&[
        "store",
        "storage",
        "db",
        "database",
        "infra",
        "infrastructure",
        "adapter",
        "adapters",
        "git",
        "fs",
        "io",
        "discovery",
        "parser",
        "persistence",
        "cache",
    ]) {
        return Some("infrastructure");
    }
    if has(&[
        "app",
        "application",
        "engine",
        "service",
        "services",
        "usecase",
        "usecases",
        "orchestrator",
        "pipeline",
        "report",
    ]) {
        return Some("application");
    }
    None
}

fn classify_role(fan_in: u32, fan_out: u32, instability: f64) -> ModuleRole {
    if fan_in == 0 && fan_out == 0 {
        ModuleRole::Isolated
    } else if fan_in > 0 && fan_out == 0 {
        if fan_in >= 3 {
            ModuleRole::CoreHub
        } else {
            ModuleRole::LeafUtility
        }
    } else if fan_in >= 3 && instability <= 0.35 {
        ModuleRole::CoreHub
    } else if fan_out >= 3 && instability >= 0.70 {
        ModuleRole::Orchestrator
    } else {
        ModuleRole::Balanced
    }
}

fn confidence_rank(confidence: Confidence) -> u8 {
    match confidence {
        Confidence::Unavailable => 0,
        Confidence::Low => 1,
        Confidence::Medium => 2,
        Confidence::High => 3,
    }
}

fn round4(value: f64) -> f64 {
    (value * 10_000.0).round() / 10_000.0
}

/// Computes per-module coupling metrics directly from `report`.
#[must_use]
pub fn compute_module_coupling(report: &ArchitectureReport) -> Vec<ModuleCoupling> {
    let mut names: HashMap<&str, &str> = HashMap::with_capacity(report.modules.len());
    let mut all_ids: BTreeSet<&str> = BTreeSet::new();
    for module in &report.modules {
        names.insert(module.id.as_str(), module.name.as_str());
        all_ids.insert(module.id.as_str());
    }
    for edge in &report.module_edges {
        all_ids.insert(edge.from.as_str());
        all_ids.insert(edge.to.as_str());
    }

    let mut incoming: HashMap<&str, (u32, u64)> = HashMap::new();
    let mut outgoing: HashMap<&str, (u32, u64)> = HashMap::new();
    let mut seen_pairs: BTreeSet<(&str, &str)> = BTreeSet::new();

    for edge in &report.module_edges {
        if edge.from == edge.to {
            continue;
        }
        let pair = (edge.from.as_str(), edge.to.as_str());
        let is_new = seen_pairs.insert(pair);
        let out_entry = outgoing.entry(edge.from.as_str()).or_insert((0, 0));
        if is_new {
            out_entry.0 += 1;
        }
        out_entry.1 += u64::from(edge.weight.max(1));

        let in_entry = incoming.entry(edge.to.as_str()).or_insert((0, 0));
        if is_new {
            in_entry.0 += 1;
        }
        in_entry.1 += u64::from(edge.weight.max(1));
    }

    let mut metrics: Vec<ModuleCoupling> = all_ids
        .into_iter()
        .map(|id| {
            let (fan_in, edge_weight_in) = incoming.get(id).copied().unwrap_or((0, 0));
            let (fan_out, edge_weight_out) = outgoing.get(id).copied().unwrap_or((0, 0));
            let total = fan_in + fan_out;
            let instability = if total == 0 {
                0.0
            } else {
                round4(f64::from(fan_out) / f64::from(total))
            };
            let role = classify_role(fan_in, fan_out, instability);
            ModuleCoupling {
                id: id.to_owned(),
                name: names.get(id).copied().unwrap_or(id).to_owned(),
                fan_in,
                fan_out,
                edge_weight_in,
                edge_weight_out,
                instability,
                role,
                inferred_layer: infer_layer_name(id).map(str::to_owned),
            }
        })
        .collect();

    metrics.sort_by(|a, b| {
        b.fan_in
            .cmp(&a.fan_in)
            .then_with(|| b.edge_weight_in.cmp(&a.edge_weight_in))
            .then_with(|| a.id.cmp(&b.id))
    });
    metrics
}

/// Detects module edges that violate any rule in `rules`.
#[must_use]
pub fn detect_layer_violations(
    edges: &[ModuleEdge],
    rules: &[LayerRule],
    max_items: usize,
) -> Vec<LayerViolation> {
    let mut violations = Vec::new();
    for edge in edges {
        if edge.from == edge.to {
            continue;
        }
        let (Some(from_layer), Some(to_layer)) =
            (infer_layer_name(&edge.from), infer_layer_name(&edge.to))
        else {
            continue;
        };
        if let Some(rule) = rules.iter().find(|rule| {
            rule.from_layer.eq_ignore_ascii_case(from_layer)
                && rule.forbidden_target_layer.eq_ignore_ascii_case(to_layer)
        }) {
            violations.push(LayerViolation {
                from: edge.from.clone(),
                to: edge.to.clone(),
                from_layer: from_layer.to_owned(),
                to_layer: to_layer.to_owned(),
                weight: edge.weight,
                confidence: edge.confidence,
                rationale: rule.rationale.clone(),
            });
        }
    }
    violations.sort_by(|a, b| {
        b.weight
            .cmp(&a.weight)
            .then_with(|| confidence_rank(b.confidence).cmp(&confidence_rank(a.confidence)))
            .then_with(|| a.from.cmp(&b.from))
            .then_with(|| a.to.cmp(&b.to))
    });
    violations.truncate(max_items);
    violations
}

/// Detects Stable Dependencies Principle (SDP) violations across module edges.
#[must_use]
pub fn detect_sdp_violations(
    edges: &[ModuleEdge],
    coupling: &[ModuleCoupling],
    min_fan_in: u32,
    min_delta: f64,
    max_items: usize,
) -> Vec<StableDependencyViolation> {
    let by_id: HashMap<&str, &ModuleCoupling> =
        coupling.iter().map(|c| (c.id.as_str(), c)).collect();
    let mut violations = Vec::new();
    for edge in edges {
        if edge.from == edge.to {
            continue;
        }
        let (Some(from), Some(to)) = (by_id.get(edge.from.as_str()), by_id.get(edge.to.as_str()))
        else {
            continue;
        };
        if from.fan_in < min_fan_in {
            continue;
        }
        let delta = round4(to.instability - from.instability);
        if delta >= min_delta {
            violations.push(StableDependencyViolation {
                from: edge.from.clone(),
                to: edge.to.clone(),
                from_instability: from.instability,
                to_instability: to.instability,
                instability_delta: delta,
                weight: edge.weight,
                confidence: edge.confidence,
            });
        }
    }
    violations.sort_by(|a, b| {
        b.instability_delta
            .partial_cmp(&a.instability_delta)
            .unwrap_or(Ordering::Equal)
            .then_with(|| b.weight.cmp(&a.weight))
            .then_with(|| a.from.cmp(&b.from))
            .then_with(|| a.to.cmp(&b.to))
    });
    violations.truncate(max_items);
    violations
}

/// Recommends the lowest-cost edge to cut or invert for each module-level cycle in `report`.
#[must_use]
pub fn suggest_cycle_breaks(
    report: &ArchitectureReport,
    max_items: usize,
) -> Vec<CycleBreakSuggestion> {
    let mut edge_map: BTreeMap<(&str, &str), &ModuleEdge> = BTreeMap::new();
    for edge in &report.module_edges {
        edge_map.insert((edge.from.as_str(), edge.to.as_str()), edge);
    }

    let mut suggestions = Vec::new();
    for cycle in &report.cycles {
        let members: BTreeSet<&str> = cycle.members.iter().map(String::as_str).collect();
        if members.len() < 2 {
            continue;
        }
        let mut internal_edges: Vec<&ModuleEdge> = report
            .module_edges
            .iter()
            .filter(|edge| {
                edge.from != edge.to
                    && members.contains(edge.from.as_str())
                    && members.contains(edge.to.as_str())
            })
            .collect();
        if internal_edges.is_empty() {
            continue;
        }
        internal_edges.sort_by(|a, b| {
            a.weight
                .cmp(&b.weight)
                .then_with(|| confidence_rank(a.confidence).cmp(&confidence_rank(b.confidence)))
                .then_with(|| a.from.cmp(&b.from))
                .then_with(|| a.to.cmp(&b.to))
        });
        let best = internal_edges[0];
        let mut sorted_members: Vec<String> = members.into_iter().map(str::to_owned).collect();
        sorted_members.sort();
        let reason = format!(
            "Lowest coupling inside {}-module cycle ({} supporting file edge{}).",
            sorted_members.len(),
            best.weight,
            if best.weight == 1 { "" } else { "s" }
        );
        suggestions.push(CycleBreakSuggestion {
            cycle_id: cycle.id.clone(),
            cycle_members: sorted_members,
            cut_from: best.from.clone(),
            cut_to: best.to.clone(),
            weight: best.weight,
            confidence: best.confidence,
            reason,
        });
    }

    suggestions.sort_by(|a, b| {
        a.weight
            .cmp(&b.weight)
            .then_with(|| b.cycle_members.len().cmp(&a.cycle_members.len()))
            .then_with(|| a.cycle_id.cmp(&b.cycle_id))
    });
    suggestions.truncate(max_items);
    suggestions
}

/// Runs the full architecture diagnostics suite over `report`.
#[must_use]
pub fn diagnose_architecture(
    report: &ArchitectureReport,
    options: &DiagnosticsOptions,
) -> ArchitectureDiagnosticsReport {
    let modules = compute_module_coupling(report);
    let connected: Vec<&ModuleCoupling> = modules
        .iter()
        .filter(|m| m.role != ModuleRole::Isolated)
        .collect();
    let average_instability = if connected.is_empty() {
        0.0
    } else {
        round4(
            connected.iter().map(|m| m.instability).sum::<f64>() / (connected.len() as f64),
        )
    };
    let n = modules.len();
    let graph_density = if n < 2 {
        0.0
    } else {
        round4((report.module_edges.len() as f64) / ((n * (n - 1)) as f64))
    };
    let summary = CouplingSummary {
        module_count: n,
        edge_count: report.module_edges.len(),
        average_instability,
        core_hubs: modules
            .iter()
            .filter(|m| m.role == ModuleRole::CoreHub)
            .count(),
        orchestrators: modules
            .iter()
            .filter(|m| m.role == ModuleRole::Orchestrator)
            .count(),
        isolated: modules
            .iter()
            .filter(|m| m.role == ModuleRole::Isolated)
            .count(),
        graph_density,
    };

    let rules = if options.layer_rules.is_empty() {
        default_layer_rules()
    } else {
        options.layer_rules.clone()
    };
    let layer_violations =
        detect_layer_violations(&report.module_edges, &rules, options.max_items);
    let sdp_violations = detect_sdp_violations(
        &report.module_edges,
        &modules,
        options.sdp_min_fan_in,
        options.sdp_min_instability_delta,
        options.max_items,
    );
    let cycle_breaks = suggest_cycle_breaks(report, options.max_items);

    ArchitectureDiagnosticsReport {
        summary,
        modules,
        layer_violations,
        sdp_violations,
        cycle_breaks,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use repodna_core::model::architecture::{CycleLevel, DependencyCycle, ModuleKind, ModuleRecord};

    fn module(id: &str) -> ModuleRecord {
        ModuleRecord {
            id: id.into(),
            name: id.into(),
            path: id.into(),
            kind: ModuleKind::Package,
            language: Some("rust".into()),
            files: 5,
            code_lines: 200,
            fan_in: 0,
            fan_out: 0,
            instability: 0.0,
            centrality: 0.0,
            layer: None,
            inferred: false,
            confidence: Confidence::High,
            importance: Vec::new(),
            external_dependencies: Vec::new(),
            evidence: Vec::new(),
        }
    }

    fn edge(from: &str, to: &str, weight: u32, confidence: Confidence) -> ModuleEdge {
        ModuleEdge {
            from: from.into(),
            to: to.into(),
            weight,
            confidence,
            samples: Vec::new(),
        }
    }

    #[test]
    fn infers_conventional_layers_from_module_names() {
        assert_eq!(infer_layer_name("crates/repodna-core"), Some("core"));
        assert_eq!(infer_layer_name("crates/repodna-cli"), Some("interface"));
        assert_eq!(
            infer_layer_name("crates/repodna-store"),
            Some("infrastructure")
        );
        assert_eq!(
            infer_layer_name("crates/repodna-engine"),
            Some("application")
        );
        assert_eq!(infer_layer_name("crates/misc-widgets"), None);
    }

    #[test]
    fn classifies_core_hubs_orchestrators_and_isolated_modules() {
        let report = ArchitectureReport {
            modules: vec![
                module("crates/core"),
                module("crates/engine"),
                module("crates/store"),
                module("crates/cli"),
                module("crates/orphan"),
            ],
            module_edges: vec![
                edge("crates/engine", "crates/core", 10, Confidence::High),
                edge("crates/store", "crates/core", 6, Confidence::High),
                edge("crates/cli", "crates/core", 4, Confidence::High),
                edge("crates/cli", "crates/engine", 8, Confidence::High),
                edge("crates/cli", "crates/store", 3, Confidence::High),
            ],
            ..ArchitectureReport::default()
        };
        let diag = diagnose_architecture(&report, &DiagnosticsOptions::default());
        assert_eq!(diag.summary.core_hubs, 1);
        assert_eq!(diag.summary.orchestrators, 1);
        assert_eq!(diag.summary.isolated, 1);
        assert!(diag.layer_violations.is_empty());
        assert!(diag.sdp_violations.is_empty());

        let core = diag.modules.iter().find(|m| m.id == "crates/core").unwrap();
        assert_eq!(core.role, ModuleRole::CoreHub);
        assert_eq!(core.fan_in, 3);
        assert_eq!(core.edge_weight_in, 20);
        assert_eq!(core.instability, 0.0);

        let cli = diag.modules.iter().find(|m| m.id == "crates/cli").unwrap();
        assert_eq!(cli.role, ModuleRole::Orchestrator);
        assert_eq!(cli.fan_out, 3);
        assert_eq!(cli.instability, 1.0);
    }

    #[test]
    fn detects_layer_and_sdp_violations() {
        let report = ArchitectureReport {
            modules: vec![
                module("crates/core"),
                module("crates/cli"),
                module("crates/a"),
                module("crates/b"),
                module("crates/c"),
            ],
            module_edges: vec![
                edge("crates/a", "crates/core", 2, Confidence::High),
                edge("crates/b", "crates/core", 2, Confidence::High),
                edge("crates/c", "crates/core", 2, Confidence::High),
                // Core depends upward on CLI (both a layer violation and an SDP violation).
                edge("crates/core", "crates/cli", 1, Confidence::Medium),
                edge("crates/cli", "crates/a", 2, Confidence::High),
                edge("crates/cli", "crates/b", 2, Confidence::High),
                edge("crates/cli", "crates/c", 2, Confidence::High),
            ],
            ..ArchitectureReport::default()
        };
        let diag = diagnose_architecture(&report, &DiagnosticsOptions::default());
        assert_eq!(diag.layer_violations.len(), 1);
        assert_eq!(diag.layer_violations[0].from, "crates/core");
        assert_eq!(diag.layer_violations[0].to, "crates/cli");
        assert_eq!(diag.sdp_violations.len(), 1);
        assert_eq!(diag.sdp_violations[0].from, "crates/core");
        assert_eq!(diag.sdp_violations[0].to, "crates/cli");
        assert!(diag.sdp_violations[0].instability_delta >= 0.45);
    }

    #[test]
    fn suggests_lowest_weight_edge_to_break_cycles_deterministically() {
        let report = ArchitectureReport {
            modules: vec![module("a"), module("b"), module("c")],
            module_edges: vec![
                edge("a", "b", 12, Confidence::High),
                edge("b", "c", 7, Confidence::High),
                edge("c", "a", 2, Confidence::Medium),
            ],
            cycles: vec![DependencyCycle {
                id: "cyc-1".into(),
                level: CycleLevel::Module,
                members: vec!["c".into(), "a".into(), "b".into()],
                path: vec!["a".into(), "b".into(), "c".into(), "a".into()],
                languages: vec!["rust".into()],
                confidence: Confidence::High,
                evidence: Vec::new(),
            }],
            ..ArchitectureReport::default()
        };
        let diag = diagnose_architecture(&report, &DiagnosticsOptions::default());
        assert_eq!(diag.cycle_breaks.len(), 1);
        let suggestion = &diag.cycle_breaks[0];
        assert_eq!(suggestion.cut_from, "c");
        assert_eq!(suggestion.cut_to, "a");
        assert_eq!(suggestion.weight, 2);
        assert_eq!(suggestion.cycle_members, vec!["a", "b", "c"]);
    }

    #[test]
    fn handles_empty_architecture_gracefully() {
        let diag = diagnose_architecture(
            &ArchitectureReport::default(),
            &DiagnosticsOptions::default(),
        );
        assert_eq!(diag.summary.module_count, 0);
        assert_eq!(diag.summary.average_instability, 0.0);
        assert_eq!(diag.summary.graph_density, 0.0);
        assert!(diag.modules.is_empty());
    }
}