//! Evolution: epochs, architectural events, Time Machine snapshots, and the Project Story.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::SectionStatus;
use crate::confidence::Confidence;
use crate::evidence::Evidence;
use crate::time::Timestamp;

/// Kind of a development epoch. Labels are interpretations of commit activity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum EpochKind {
    /// The first period of the history.
    Initial,
    /// A period whose commit rate is close to or above the repository's median.
    Active,
    /// A period whose commit rate is well below the repository's median.
    Maintenance,
    /// The most recent period.
    Current,
}

/// A contiguous period of development separated from others by long gaps or activity shifts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Epoch {
    /// Position in the history (0 = first).
    pub index: u32,
    /// Label, e.g. `Initial development`.
    pub label: String,
    /// Epoch kind.
    pub kind: EpochKind,
    /// First commit timestamp in the epoch.
    pub start: Timestamp,
    /// Latest commit timestamp in the epoch.
    pub end: Timestamp,
    /// Commits in the epoch.
    pub commits: u64,
    /// Distinct authors in the epoch.
    pub contributors: u32,
    /// Lines added.
    pub insertions: u64,
    /// Lines deleted.
    pub deletions: u64,
    /// Directories that changed most during the epoch.
    #[serde(default)]
    pub focus_areas: Vec<String>,
}

/// Kind of an evolution event.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "kebab-case")]
pub enum EvolutionEventKind {
    /// The first commit.
    RepositoryCreated,
    /// A new top-level area or module appeared.
    ModuleIntroduced,
    /// A top-level area or module disappeared.
    ModuleRemoved,
    /// Many files were renamed or moved in one commit.
    Restructuring,
    /// A language appeared with a meaningful share.
    LanguageIntroduced,
    /// The share of a language changed substantially.
    LanguageShift,
    /// A notable framework dependency was added.
    FrameworkAdopted,
    /// A notable framework dependency was removed.
    FrameworkRemoved,
    /// Test files or test configuration first appeared.
    TestsIntroduced,
    /// CI/CD configuration first appeared.
    CiAdopted,
    /// Container definitions first appeared.
    ContainersAdopted,
    /// The repository grew substantially between snapshots.
    SignificantGrowth,
    /// The repository shrank substantially between snapshots.
    SignificantReduction,
    /// The repository started declaring multiple packages.
    MultiPackageStructure,
    /// A release tag was created.
    Release,
}

/// An evidence-backed historical event.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EvolutionEvent {
    /// Stable identifier.
    pub id: String,
    /// Event kind.
    pub kind: EvolutionEventKind,
    /// When the event happened (commit or snapshot date).
    pub date: Timestamp,
    /// Short title, e.g. "A new `network/` area appeared".
    pub title: String,
    /// Description stating only what the evidence shows.
    pub description: String,
    /// Commit most directly associated with the event.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// Confidence.
    pub confidence: Confidence,
    /// Supporting evidence.
    #[serde(default)]
    pub evidence: Vec<Evidence>,
}

/// Why a revision was chosen as a Time Machine snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum SnapshotKind {
    /// The first commit.
    Initial,
    /// A release tag.
    Release,
    /// An evenly spaced sample of the history.
    Sample,
    /// The analyzed revision.
    Current,
}

/// Language statistics at a snapshot, measured in bytes because historical line counts
/// would require reading every historical file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotLanguage {
    /// Language identifier.
    pub id: String,
    /// Files.
    pub files: u64,
    /// Bytes.
    pub bytes: u64,
    /// Share of bytes among languages that count toward composition (0–1).
    pub share: f64,
}

/// Size of a top-level directory at a snapshot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotDirectory {
    /// Directory path (empty for files at the root).
    pub path: String,
    /// Files.
    pub files: u64,
    /// Bytes.
    pub bytes: u64,
}

/// A module edge in a historical architecture snapshot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotEdge {
    /// Dependent module.
    pub from: String,
    /// Dependency module.
    pub to: String,
    /// Number of supporting file edges.
    pub weight: u32,
}

/// Bounded lexical complexity observed in one historical source reconstruction.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HistoricalComplexitySample {
    /// Files eligible for historical lexical reconstruction before its count cap.
    pub eligible_files: u64,
    /// Files selected under the historical source cap.
    pub selected_files: u64,
    /// Selected files whose lexical analysis was actually available.
    pub analyzed_files: u64,
    /// Analyzed files containing at least one measured function.
    pub measured_files: u64,
    /// Lexically recognized functions with measured bodies.
    pub measured_functions: u64,
    /// Sum across measured functions, absent if no body was measured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cyclomatic_total: Option<u64>,
    /// Largest measured cyclomatic score, absent if no body was measured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cyclomatic_max: Option<u32>,
}

impl HistoricalComplexitySample {
    /// True if every eligible file in this bounded lexical input was analyzed;
    /// this does not say all repository sources or functions were detected.
    pub fn covers_eligible_files(self) -> bool {
        self.eligible_files == self.selected_files && self.selected_files == self.analyzed_files
    }
}

/// Whether exact tagged snapshot complexity evidence was captured.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum ReleaseComplexityStatus {
    /// Both exact tagged endpoints have recorded lexical samples.
    ObservedSamples,
    /// At least one exact tagged snapshot lacks complexity capture.
    SampleUnavailable,
    /// At least one tagged revision has multiple sampled entries.
    AmbiguousSnapshot,
}

/// Before/after lexical sample evidence; it does not track identical cohorts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseComplexityComparison {
    /// Availability of exact endpoint evidence.
    pub status: ReleaseComplexityStatus,
    /// Exact earlier-tag evidence, if available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<HistoricalComplexitySample>,
    /// Exact later-tag evidence, if available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<HistoricalComplexitySample>,
}

/// Architecture at a snapshot (deep profile only).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotArchitecture {
    /// Modules present, with file counts.
    #[serde(default)]
    pub modules: Vec<SnapshotDirectory>,
    /// Module edges.
    #[serde(default)]
    pub edges: Vec<SnapshotEdge>,
    /// Local lexical sample; absent if this artifact predates complexity capture.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lexical_complexity: Option<HistoricalComplexitySample>,
}

/// The repository as it existed at one revision.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    /// Commit hash.
    pub revision: String,
    /// Label, e.g. `Initial commit`, `v1.0.0`, `2023-05`, or `Current`.
    pub label: String,
    /// Why the revision was chosen.
    pub kind: SnapshotKind,
    /// Commit timestamp.
    pub date: Timestamp,
    /// Commits up to and including this revision.
    pub commit_index: u64,
    /// Files.
    pub files: u64,
    /// Bytes.
    pub bytes: u64,
    /// Test files.
    pub test_files: u64,
    /// Documentation files.
    pub doc_files: u64,
    /// Language statistics.
    #[serde(default)]
    pub languages: Vec<SnapshotLanguage>,
    /// Top-level directories.
    #[serde(default)]
    pub directories: Vec<SnapshotDirectory>,
    /// Direct dependencies declared by manifests at this revision, when parsed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dependencies: Option<u32>,
    /// Module-level architecture, when historical parsing was enabled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub architecture: Option<SnapshotArchitecture>,
}

/// One point of the growth curve.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct GrowthPoint {
    /// Date of the snapshot.
    pub date: Timestamp,
    /// Files.
    pub files: u64,
    /// Bytes.
    pub bytes: u64,
    /// Commits so far.
    pub commits: u64,
}

/// A directory that stopped changing while the rest of the repository continued.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AbandonedArea {
    /// Directory path.
    pub path: String,
    /// Latest change inside the directory.
    pub last_changed: Timestamp,
    /// Days between that change and the latest commit in the repository.
    pub days_before_latest: i64,
    /// Files currently in the directory.
    pub files: u64,
    /// Neutral description, e.g. "No changes detected since 2021-03-04."
    pub description: String,
}

/// Approximate age class of a module relative to the repository's lifetime.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum AgeClass {
    /// Created in the first fifth of the history and older than two years.
    Ancient,
    /// Older than one year and not growing.
    Established,
    /// Older than 90 days with substantial recent churn.
    Growing,
    /// Created within the last year.
    Recent,
    /// Created within the last 30 days.
    New,
}

impl AgeClass {
    /// Human-readable label.
    pub const fn label(self) -> &'static str {
        match self {
            AgeClass::Ancient => "Ancient",
            AgeClass::Established => "Established",
            AgeClass::Growing => "Growing",
            AgeClass::Recent => "Recent",
            AgeClass::New => "New",
        }
    }
}

/// Age of a module, with actual dates.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ModuleAge {
    /// Module identifier.
    pub module: String,
    /// Earliest commit touching a file in the module.
    pub first_commit: Timestamp,
    /// Latest commit touching a file in the module.
    pub last_change: Timestamp,
    /// Days between the first commit and the latest repository commit.
    pub age_days: i64,
    /// Age class.
    pub class: AgeClass,
    /// Why the class was assigned.
    pub reason: String,
}

/// Whether a statement is a verifiable fact or an interpretation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum StatementKind {
    /// Directly supported by the linked evidence.
    Fact,
    /// A reading of the evidence that may be wrong.
    Interpretation,
}

/// A sentence of a narrative, linked to its evidence.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct StoryStatement {
    /// The sentence.
    pub text: String,
    /// Fact or interpretation.
    pub kind: StatementKind,
    /// Date the statement refers to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date: Option<Timestamp>,
    /// Supporting evidence.
    #[serde(default)]
    pub evidence: Vec<Evidence>,
}

/// Software-archaeology view of the history.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ArchaeologyReport {
    /// How the project started.
    #[serde(default)]
    pub origin: Vec<StoryStatement>,
    /// How it grew.
    #[serde(default)]
    pub growth: Vec<StoryStatement>,
    /// Major expansions.
    #[serde(default)]
    pub expansions: Vec<StoryStatement>,
    /// Major rewrites and restructurings.
    #[serde(default)]
    pub rewrites: Vec<StoryStatement>,
    /// Periods of inactivity.
    #[serde(default)]
    pub inactivity: Vec<StoryStatement>,
    /// The final (most recent) active phase.
    #[serde(default)]
    pub final_phase: Vec<StoryStatement>,
    /// The current state.
    #[serde(default)]
    pub current_state: Vec<StoryStatement>,
}

/// Outcome for a pair of adjacent captured version tags.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum ReleaseWindowStatus {
    /// Complete ancestry within the captured parent links.
    Observed,
    /// A tagged endpoint or a required parent was not captured.
    MissingAncestry,
    /// The earlier-listed release is not an ancestor of the later-listed one.
    DivergedOrReordered,
    /// A work or output input bound prevented calculating the interval.
    LimitExceeded,
}

/// A file path's recorded change activity inside one release window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseWindowPath {
    /// Historical repository-relative path, not a stable file identity.
    pub path: String,
    /// Distinct captured commits touching this path.
    pub commits: u32,
    /// Recorded lines inserted plus lines deleted, not a quality score.
    pub churn: u64,
    /// Captured Git commit ID providing one example of recorded evidence.
    pub witness_revision: String,
}

/// Whether exact captured endpoint inventories could be compared.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum ReleaseModuleComparisonStatus {
    /// Compared recorded module rows, not a complete architectural inventory.
    ObservedSample,
    /// One or both revisions were not sampled.
    SnapshotMissing,
    /// More than one captured snapshot claimed an endpoint revision.
    AmbiguousSnapshot,
    /// A matching snapshot did not capture architecture.
    ArchitectureMissing,
    /// Module paths were noncanonical or had indeterminate duplicate identity.
    UnusableModuleIdentity,
    /// One endpoint exceeded the allowed input module rows.
    LimitExceeded,
}

/// What the before/after observed module rows say about one exact path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum ReleaseModuleChangeKind {
    /// Both endpoints observed the path, with different recorded size.
    SizeChanged,
    /// Only the earlier endpoint recorded the path; not proof it was removed.
    OnlyObservedBefore,
    /// Only the later endpoint recorded the path; not proof it was created.
    OnlyObservedAfter,
}

/// File and byte totals recorded for an observed historical module.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseModuleSize {
    /// Recorded eligible source files.
    pub files: u64,
    /// Bytes in that eligible source inventory.
    pub bytes: u64,
}

/// An observed module size comparison or endpoint-only path evidence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseModuleObservation {
    /// Exact repository-relative recorded module path; empty is the root.
    pub path: String,
    /// Relationship between the captured endpoints, not directory identity.
    pub kind: ReleaseModuleChangeKind,
    /// Earlier observed size, if present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<ReleaseModuleSize>,
    /// Later observed size, if present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<ReleaseModuleSize>,
}

/// Bounded comparison of two reconstructed module inventories.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseModuleComparison {
    /// Status scoped to recorded endpoints and module identity.
    pub status: ReleaseModuleComparisonStatus,
    /// Number of observed differing paths, before bounding the output.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed_paths: Option<usize>,
    /// Bounded module comparisons, largest recorded size difference first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rows: Vec<ReleaseModuleObservation>,
}

/// Coverage of the observed manifest comparison at exact sampled release tags.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum ReleaseDependencyStatus {
    /// Both inventories completed within the supported manifest rules.
    Observed,
    /// One or both exact tag endpoints were not sampled.
    SnapshotMissing,
    /// At least one manifest inventory was incomplete or unavailable.
    EvidenceUnavailable,
    /// Observed declarations exceeded the bounded comparison input.
    LimitExceeded,
}

/// One manifest declaration change, without raw requirement strings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseDependencyChange {
    /// Ecosystem from the supported manifest parser.
    pub ecosystem: String,
    /// Exact repository-relative manifest path.
    pub manifest: String,
    /// Recorded declaration name.
    pub name: String,
    /// Whether an observable literal requirement set changed.
    pub change: crate::model::insights::ChangeKind,
    /// Recorded scopes before the change. Missing on older evidence or added rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_scopes: Option<Vec<crate::model::dependencies::DependencyScope>>,
    /// Recorded scopes after the change. Missing on older evidence or removed rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_scopes: Option<Vec<crate::model::dependencies::DependencyScope>>,
    /// Whether literal requirement sets differ in any scope present at both endpoints.
    /// This exposes only a comparison result, never a raw requirement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared_scope_requirements_changed: Option<bool>,
}

impl ReleaseDependencyChange {
    /// True only for self-consistent scoped evidence, never for legacy rows.
    pub fn has_valid_scope_evidence(&self) -> bool {
        use crate::model::{dependencies::DependencyScope, insights::ChangeKind};
        let valid = |scopes: &[DependencyScope]| {
            !scopes.is_empty()
                && scopes.len() <= 5
                && scopes
                    .iter()
                    .enumerate()
                    .all(|(index, scope)| !scopes[..index].contains(scope))
        };
        match (
            self.change,
            self.before_scopes.as_deref(),
            self.after_scopes.as_deref(),
            self.shared_scope_requirements_changed,
        ) {
            (ChangeKind::Added, None, Some(after), None) => valid(after),
            (ChangeKind::Removed, Some(before), None, None) => valid(before),
            (ChangeKind::Changed, Some(before), Some(after), Some(changed)) => {
                valid(before)
                    && valid(after)
                    && if changed {
                        before.iter().any(|scope| after.contains(scope))
                    } else {
                        before.len() != after.len()
                            || before.iter().any(|scope| !after.contains(scope))
                    }
            }
            _ => false,
        }
    }
}

/// Bounded direct declaration changes between sampled release tag endpoints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseDependencyComparison {
    /// What the sampled manifest evidence could establish.
    pub status: ReleaseDependencyStatus,
    /// Count of observed declaration changes before retention limit; unavailable is absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed_declarations: Option<usize>,
    /// Bounded sample of identified changes in manifest order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changes: Vec<ReleaseDependencyChange>,
}

/// Git ancestry-scoped comparison between two adjacent captured version tags.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseWindow {
    /// Earlier-listed tag and its resolved commit.
    pub from_tag: String,
    /// Exact captured commit for the earlier-listed tag.
    pub from_revision: String,
    /// Later-listed tag and its resolved commit.
    pub to_tag: String,
    /// Exact captured commit for the later-listed tag.
    pub to_revision: String,
    /// What the captured Git graph could establish.
    pub status: ReleaseWindowStatus,
    /// Captured commits in the interval; absent for unavailable comparisons.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commits: Option<usize>,
    /// How many interval commits had parents from more than one line of history.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub merge_commits: Option<usize>,
    /// Number of distinct eligible recorded paths, before ranking.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ranked_candidates: Option<usize>,
    /// Highest change activity, not a quality diagnosis.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<ReleaseWindowPath>,
    /// Optional comparison of exact captured module inventories at the two release revisions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub module_comparison: Option<ReleaseModuleComparison>,
    /// Optional bounded lexical samples at the exact historical release endpoints.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub complexity_comparison: Option<ReleaseComplexityComparison>,
    /// Exact sampled release manifest comparison, when this capture produced one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dependency_comparison: Option<ReleaseDependencyComparison>,
}

/// Evolution analysis.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EvolutionReport {
    /// Whether this section was analyzed.
    pub status: SectionStatus,
    /// Notes about limitations or partial results.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    /// Development epochs, oldest first.
    #[serde(default)]
    pub epochs: Vec<Epoch>,
    /// Historical events, oldest first.
    #[serde(default)]
    pub events: Vec<EvolutionEvent>,
    /// Time Machine snapshots, oldest first.
    #[serde(default)]
    pub snapshots: Vec<Snapshot>,
    /// Growth curve derived from snapshots.
    #[serde(default)]
    pub growth: Vec<GrowthPoint>,
    /// Directories that stopped changing.
    #[serde(default)]
    pub abandoned_areas: Vec<AbandonedArea>,
    /// Module ages.
    #[serde(default)]
    pub module_ages: Vec<ModuleAge>,
    /// Chronological Project Story.
    #[serde(default)]
    pub story: Vec<StoryStatement>,
    /// Software-archaeology view.
    #[serde(default)]
    pub archaeology: ArchaeologyReport,
    /// How snapshots were sampled.
    pub sampling: String,
    /// Captured historical change activity between adjacent version tags.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub release_windows: Vec<ReleaseWindow>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statements_distinguish_fact_from_interpretation() {
        let statement = StoryStatement {
            text: "The project started with 12 files.".into(),
            kind: StatementKind::Fact,
            date: Timestamp::from_ymd(2020, 1, 1),
            evidence: vec![Evidence::commit("abc", None)],
        };
        let json = serde_json::to_value(&statement).unwrap();
        assert_eq!(json["kind"], "fact");
        assert_eq!(json["date"], "2020-01-01T00:00:00Z");
    }

    #[test]
    fn event_kinds_serialize_in_kebab_case() {
        assert_eq!(
            serde_json::to_string(&EvolutionEventKind::CiAdopted).unwrap(),
            "\"ci-adopted\""
        );
        assert_eq!(AgeClass::Growing.label(), "Growing");
    }
}
