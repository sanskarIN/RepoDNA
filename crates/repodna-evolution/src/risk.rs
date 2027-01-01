//! Change-risk, ownership concentration, and momentum analytics over Git history.
//!
//! All metrics in this module are deterministic, transparent derivations from
//! [`GitReport`] data. Scores highlight where change frequency, churn volume,
//! recency, and narrow authorship intersect so reviewers can prioritize attention;
//! they are structural indicators, not judgments about people or defect claims.

use repodna_core::model::git::{
    ActivityLevel, ContributorRecord, DirectoryActivity, FileHistoryRecord, GitReport,
    TimelineBucket,
};

/// Configuration knobs for [`analyze_evolution_risk`].
#[derive(Debug, Clone, PartialEq)]
pub struct RiskOptions {
    /// Maximum number of ranked file risk entries retained in the report.
    pub max_file_risks: usize,
    /// Maximum number of ownership silos retained in the report.
    pub max_silos: usize,
    /// Minimum historical commits required for a single-author file to qualify as an ownership silo.
    pub silo_min_commits: u32,
    /// Minimum total line churn (insertions + deletions) for a single-author file to qualify as a silo.
    pub silo_min_churn: u64,
    /// Score threshold (`0.0..=1.0`) at or above which a file or directory is classified as [`RiskTier::Moderate`].
    pub moderate_threshold: f64,
    /// Score threshold (`0.0..=1.0`) at or above which a file or directory is classified as [`RiskTier::High`].
    pub high_threshold: f64,
    /// Score threshold (`0.0..=1.0`) at or above which a file or directory is classified as [`RiskTier::Critical`].
    pub critical_threshold: f64,
    /// Number of trailing months compared against the preceding window when computing momentum.
    pub momentum_window_months: usize,
}

impl Default for RiskOptions {
    fn default() -> Self {
        Self {
            max_file_risks: 25,
            max_silos: 25,
            silo_min_commits: 5,
            silo_min_churn: 200,
            moderate_threshold: 0.35,
            high_threshold: 0.65,
            critical_threshold: 0.85,
            momentum_window_months: 3,
        }
    }
}

/// Qualitative bucket derived from a normalized `0.0..=1.0` risk score.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RiskTier {
    /// Low combined change and concentration pressure.
    Low,
    /// Noticeable churn or concentration worth keeping an eye on.
    Moderate,
    /// High change pressure combined with churn, recency, or narrow authorship.
    High,
    /// Top-tier hotspot combining heavy churn, recent velocity, and narrow ownership.
    Critical,
}

impl RiskTier {
    /// Returns a concise human-readable label for this tier.
    pub const fn label(self) -> &'static str {
        match self {
            RiskTier::Low => "Low",
            RiskTier::Moderate => "Moderate",
            RiskTier::High => "High",
            RiskTier::Critical => "Critical",
        }
    }

    /// Maps a `0.0..=1.0` score to a [`RiskTier`] using `options`.
    pub fn from_score(score: f64, options: &RiskOptions) -> Self {
        if score >= options.critical_threshold {
            RiskTier::Critical
        } else if score >= options.high_threshold {
            RiskTier::High
        } else if score >= options.moderate_threshold {
            RiskTier::Moderate
        } else {
            RiskTier::Low
        }
    }
}

/// Normalized `0.0..=1.0` sub-scores that compose a file's overall change-risk score.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RiskFactorBreakdown {
    /// Log-normalized historical commit frequency relative to the busiest file.
    pub commit_frequency: f64,
    /// Log-normalized total line churn (insertions + deletions) relative to the highest-churn file.
    pub churn_volume: f64,
    /// Log-normalized recent-window commit activity relative to the most recently active file.
    pub recent_velocity: f64,
    /// Authorship concentration pressure (`1.0` for single-author files, tapering as authors increase).
    pub single_author_factor: f64,
    /// Structural instability indicator derived from historical file renames.
    pub rename_instability: f64,
}

/// Ranked change-risk profile for a single file.
#[derive(Debug, Clone, PartialEq)]
pub struct FileRiskEntry {
    /// Repository-relative file path.
    pub path: String,
    /// Combined risk score in `0.0..=1.0`.
    pub score: f64,
    /// Qualitative risk bucket for [`Self::score`].
    pub tier: RiskTier,
    /// Total commits touching this file.
    pub commits: u32,
    /// Commits touching this file during the recent window.
    pub recent_commits: u32,
    /// Distinct authors who modified this file.
    pub authors: u32,
    /// Total lines added plus deleted across history.
    pub churn: u64,
    /// Number of prior paths detected through rename tracking.
    pub renames: usize,
    /// Individual normalized factors contributing to [`Self::score`].
    pub factors: RiskFactorBreakdown,
    /// Human-readable explanations of the strongest contributing signals.
    pub signals: Vec<String>,
}

/// A high-activity file modified by only a single author.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnershipSilo {
    /// Repository-relative file path.
    pub path: String,
    /// Total commits touching the file.
    pub commits: u32,
    /// Commits in the recent window.
    pub recent_commits: u32,
    /// Total line churn (insertions + deletions).
    pub churn: u64,
    /// Distinct authors recorded on the file (typically `1`).
    pub authors: u32,
    /// Neutral summary of why this file was flagged as a knowledge silo.
    pub reason: String,
}

/// Repository-wide authorship concentration and bus-factor metrics.
#[derive(Debug, Clone, PartialEq)]
pub struct BusFactorSummary {
    /// Total distinct contributors present in the analyzed history.
    pub total_contributors: u32,
    /// Total commits summed across contributors.
    pub total_commits: u64,
    /// Minimum contributors accounting for at least 50% of all commits.
    pub bus_factor_50: u32,
    /// Minimum contributors accounting for at least 80% of all commits.
    pub bus_factor_80: u32,
    /// Fraction of commits authored by the single most active contributor (`0.0..=1.0`).
    pub top_contributor_share: f64,
    /// Herfindahl-Hirschman Index (`sum(share_i^2)` in `0.0..=1.0`; `1.0` = single contributor).
    pub herfindahl_index: f64,
    /// Gini coefficient of commit distribution across contributors (`0.0` = uniform, approaching `1.0` = skewed).
    pub gini_coefficient: f64,
    /// Neutral label describing concentration (`"No history"`, `"Single-maintainer"`, `"Highly concentrated"`, `"Moderately concentrated"`, or `"Distributed"`).
    pub concentration_label: &'static str,
    /// Fraction of tracked files (`0.0..=1.0`) touched by only one author.
    pub single_author_file_ratio: f64,
}

/// Directory-level change pressure and ownership risk.
#[derive(Debug, Clone, PartialEq)]
pub struct DirectoryRisk {
    /// Directory path.
    pub path: String,
    /// Total commits touching the directory.
    pub commits: u64,
    /// Total lines added plus deleted.
    pub churn: u64,
    /// Distinct authors touching the directory.
    pub authors: u32,
    /// Share of repository churn during the recent window (`0.0..=1.0`).
    pub recent_churn_share: f64,
    /// Combined directory risk score (`0.0..=1.0`).
    pub risk_score: f64,
    /// Qualitative risk bucket for [`Self::risk_score`].
    pub tier: RiskTier,
    /// `true` when the directory has significant activity (`>= 5` commits) from only one author.
    pub is_silo: bool,
}

/// High-level commit momentum direction comparing recent months against the preceding window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ActivityTrend {
    /// Recent monthly commit pace is at least 25% higher than the prior window.
    Accelerating,
    /// Recent monthly commit pace is within +/-25% of the prior window.
    Steady,
    /// Recent monthly commit pace dropped by more than 25% compared to the prior window.
    Slowing,
    /// Repository has historical commits but zero commits in the recent comparison window or is marked dormant.
    Dormant,
    /// Insufficient timeline history to determine a trend.
    NoHistory,
}

impl ActivityTrend {
    /// Returns a concise human-readable label for this trend.
    pub const fn label(self) -> &'static str {
        match self {
            ActivityTrend::Accelerating => "Accelerating",
            ActivityTrend::Steady => "Steady",
            ActivityTrend::Slowing => "Slowing",
            ActivityTrend::Dormant => "Dormant",
            ActivityTrend::NoHistory => "No history",
        }
    }
}

/// Commit cadence and dormancy trend summary.
#[derive(Debug, Clone, PartialEq)]
pub struct MomentumSummary {
    /// Overall momentum classification.
    pub trend: ActivityTrend,
    /// Average commits per month in the trailing comparison window.
    pub recent_monthly_avg: f64,
    /// Average commits per month in the preceding comparison window.
    pub prior_monthly_avg: f64,
    /// Relative change `(recent - prior) / prior`, when `prior > 0.0`.
    pub change_ratio: Option<f64>,
    /// Number of monthly buckets in the timeline with at least one commit.
    pub active_months: usize,
    /// Longest recorded dormant gap in days (`0` if none recorded).
    pub longest_dormancy_days: i64,
    /// Activity level reported by Git history analysis.
    pub activity_level: ActivityLevel,
}

/// Complete evolution risk and ownership analytics report.
#[derive(Debug, Clone, PartialEq)]
pub struct EvolutionRiskReport {
    /// Top files ranked by descending change-risk score.
    pub file_risks: Vec<FileRiskEntry>,
    /// High-activity single-author files ranked by churn and commit volume.
    pub ownership_silos: Vec<OwnershipSilo>,
    /// Directories ranked by descending risk score.
    pub directory_risks: Vec<DirectoryRisk>,
    /// Repository-wide bus-factor and authorship concentration summary.
    pub bus_factor: BusFactorSummary,
    /// Commit cadence momentum and dormancy profile.
    pub momentum: MomentumSummary,
    /// Total number of files in `file_history` that were evaluated.
    pub total_files_scored: usize,
    /// Count of evaluated files in [`RiskTier::Critical`].
    pub critical_file_count: usize,
    /// Count of evaluated files in [`RiskTier::High`].
    pub high_file_count: usize,
    /// Count of evaluated files in [`RiskTier::Moderate`].
    pub moderate_file_count: usize,
    /// Count of evaluated files in [`RiskTier::Low`].
    pub low_file_count: usize,
    /// Caveats affecting interpretation (such as shallow clones or truncated commit history).
    pub notes: Vec<String>,
}

/// Runs the full change-risk, ownership concentration, directory risk, and momentum analysis.
pub fn analyze_evolution_risk(git: &GitReport, options: &RiskOptions) -> EvolutionRiskReport {
    let mut all_file_risks = score_files(&git.file_history, options);
    let total_files_scored = all_file_risks.len();

    let mut critical_file_count = 0usize;
    let mut high_file_count = 0usize;
    let mut moderate_file_count = 0usize;
    let mut low_file_count = 0usize;
    for entry in &all_file_risks {
        match entry.tier {
            RiskTier::Critical => critical_file_count += 1,
            RiskTier::High => high_file_count += 1,
            RiskTier::Moderate => moderate_file_count += 1,
            RiskTier::Low => low_file_count += 1,
        }
    }
    all_file_risks.truncate(options.max_file_risks);

    let ownership_silos = detect_ownership_silos(&git.file_history, options);
    let directory_risks = score_directories(&git.directory_activity, options);
    let bus_factor = compute_bus_factor(&git.contributors, &git.file_history);
    let momentum = compute_momentum(git, options.momentum_window_months);

    let mut notes = Vec::new();
    if git.shallow {
        notes.push(
            "Shallow clone detected: commit counts, bus-factor, and dormancy metrics reflect only available history."
                .to_owned(),
        );
    }
    if git.history_truncated {
        notes.push(
            "Commit history was truncated by the configured limit; long-term churn and authorship concentration may be understated."
                .to_owned(),
        );
    }
    if git.file_history.is_empty() {
        notes.push("No per-file Git history was available to score.".to_owned());
    }

    EvolutionRiskReport {
        file_risks: all_file_risks,
        ownership_silos,
        directory_risks,
        bus_factor,
        momentum,
        total_files_scored,
        critical_file_count,
        high_file_count,
        moderate_file_count,
        low_file_count,
        notes,
    }
}

/// Computes normalized change-risk entries for all files, sorted descending by score.
pub fn score_files(
    file_history: &[FileHistoryRecord],
    options: &RiskOptions,
) -> Vec<FileRiskEntry> {
    if file_history.is_empty() {
        return Vec::new();
    }

    let max_commits = file_history.iter().map(|f| f.commits).max().unwrap_or(0);
    let max_recent = file_history
        .iter()
        .map(|f| f.recent_commits)
        .max()
        .unwrap_or(0);
    let max_churn = file_history
        .iter()
        .map(|f| f.insertions.saturating_add(f.deletions))
        .max()
        .unwrap_or(0);

    let mut entries: Vec<FileRiskEntry> = file_history
        .iter()
        .map(|file| {
            let churn = file.insertions.saturating_add(file.deletions);
            let commit_frequency = log_normalize(u64::from(file.commits), u64::from(max_commits));
            let churn_volume = log_normalize(churn, max_churn);
            let recent_velocity =
                log_normalize(u64::from(file.recent_commits), u64::from(max_recent));
            let single_author_factor = author_concentration_factor(file.authors);
            let renames = file.previous_paths.len();
            let rename_instability = ((renames as f64) / 3.0).clamp(0.0, 1.0);

            let raw_score = 0.30 * commit_frequency
                + 0.28 * churn_volume
                + 0.22 * recent_velocity
                + 0.14 * single_author_factor
                + 0.06 * rename_instability;
            let score = round4(raw_score.clamp(0.0, 1.0));
            let tier = RiskTier::from_score(score, options);

            let factors = RiskFactorBreakdown {
                commit_frequency: round4(commit_frequency),
                churn_volume: round4(churn_volume),
                recent_velocity: round4(recent_velocity),
                single_author_factor: round4(single_author_factor),
                rename_instability: round4(rename_instability),
            };

            let signals = build_file_signals(file, churn, renames, &factors);

            FileRiskEntry {
                path: file.path.clone(),
                score,
                tier,
                commits: file.commits,
                recent_commits: file.recent_commits,
                authors: file.authors,
                churn,
                renames,
                factors,
                signals,
            }
        })
        .collect();

    entries.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| b.churn.cmp(&a.churn))
            .then_with(|| b.commits.cmp(&a.commits))
            .then_with(|| a.path.cmp(&b.path))
    });
    entries
}
/// Identifies high-activity single-author files that represent potential knowledge silos.
pub fn detect_ownership_silos(
    file_history: &[FileHistoryRecord],
    options: &RiskOptions,
) -> Vec<OwnershipSilo> {
    let mut silos: Vec<OwnershipSilo> = file_history
        .iter()
        .filter_map(|file| {
            let churn = file.insertions.saturating_add(file.deletions);
            if file.authors <= 1
                && file.commits >= options.silo_min_commits
                && churn >= options.silo_min_churn
            {
                let reason = if file.recent_commits > 0 {
                    format!(
                        "{} commits ({} recent) and {} lines of churn by a single author",
                        file.commits, file.recent_commits, churn
                    )
                } else {
                    format!(
                        "{} historical commits and {} lines of churn by a single author",
                        file.commits, churn
                    )
                };
                Some(OwnershipSilo {
                    path: file.path.clone(),
                    commits: file.commits,
                    recent_commits: file.recent_commits,
                    churn,
                    authors: file.authors,
                    reason,
                })
            } else {
                None
            }
        })
        .collect();

    silos.sort_by(|a, b| {
        b.recent_commits
            .cmp(&a.recent_commits)
            .then_with(|| b.churn.cmp(&a.churn))
            .then_with(|| b.commits.cmp(&a.commits))
            .then_with(|| a.path.cmp(&b.path))
    });
    silos.truncate(options.max_silos);
    silos
}

/// Computes bus-factor, HHI, Gini concentration, and single-author file ratio.
pub fn compute_bus_factor(
    contributors: &[ContributorRecord],
    file_history: &[FileHistoryRecord],
) -> BusFactorSummary {
    let single_author_file_ratio = if file_history.is_empty() {
        0.0
    } else {
        let single_count = file_history.iter().filter(|f| f.authors <= 1).count();
        round4((single_count as f64) / (file_history.len() as f64))
    };

    let mut commit_counts: Vec<u64> = contributors
        .iter()
        .map(|c| c.commits)
        .filter(|&c| c > 0)
        .collect();

    if commit_counts.is_empty() {
        return BusFactorSummary {
            total_contributors: 0,
            total_commits: 0,
            bus_factor_50: 0,
            bus_factor_80: 0,
            top_contributor_share: 0.0,
            herfindahl_index: 0.0,
            gini_coefficient: 0.0,
            concentration_label: "No history",
            single_author_file_ratio,
        };
    }

    commit_counts.sort_unstable_by(|a, b| b.cmp(a));
    let total_contributors = u32::try_from(commit_counts.len()).unwrap_or(u32::MAX);
    let total_commits: u64 = commit_counts.iter().copied().sum();
    let total_f64 = total_commits as f64;

    let top_contributor_share = round4((commit_counts[0] as f64) / total_f64);
    let bus_factor_50 = contributors_needed_for_share(&commit_counts, total_commits, 0.50);
    let bus_factor_80 = contributors_needed_for_share(&commit_counts, total_commits, 0.80);

    let hhi: f64 = commit_counts
        .iter()
        .map(|&c| {
            let share = (c as f64) / total_f64;
            share * share
        })
        .sum();
    let herfindahl_index = round4(hhi.clamp(0.0, 1.0));
    let gini_coefficient = round4(compute_gini(&commit_counts));

    let concentration_label = if total_contributors == 1 {
        "Single-maintainer"
    } else if bus_factor_50 <= 1 || top_contributor_share >= 0.70 {
        "Highly concentrated"
    } else if bus_factor_50 <= 2 || herfindahl_index >= 0.35 {
        "Moderately concentrated"
    } else {
        "Distributed"
    };

    BusFactorSummary {
        total_contributors,
        total_commits,
        bus_factor_50,
        bus_factor_80,
        top_contributor_share,
        herfindahl_index,
        gini_coefficient,
        concentration_label,
        single_author_file_ratio,
    }
}

/// Scores directories by churn, commit volume, recent share, and authorship concentration.
pub fn score_directories(
    directories: &[DirectoryActivity],
    options: &RiskOptions,
) -> Vec<DirectoryRisk> {
    if directories.is_empty() {
        return Vec::new();
    }

    let max_commits = directories.iter().map(|d| d.commits).max().unwrap_or(0);
    let max_churn = directories.iter().map(|d| d.churn).max().unwrap_or(0);

    let mut risks: Vec<DirectoryRisk> = directories
        .iter()
        .map(|dir| {
            let commit_norm = log_normalize(dir.commits, max_commits);
            let churn_norm = log_normalize(dir.churn, max_churn);
            let recent_share = dir.recent_churn_share.clamp(0.0, 1.0);
            let author_factor = author_concentration_factor(dir.authors);

            let raw_score =
                0.30 * commit_norm + 0.30 * churn_norm + 0.25 * recent_share + 0.15 * author_factor;
            let risk_score = round4(raw_score.clamp(0.0, 1.0));
            let tier = RiskTier::from_score(risk_score, options);
            let is_silo = dir.authors <= 1 && dir.commits >= u64::from(options.silo_min_commits);

            DirectoryRisk {
                path: dir.path.clone(),
                commits: dir.commits,
                churn: dir.churn,
                authors: dir.authors,
                recent_churn_share: round4(recent_share),
                risk_score,
                tier,
                is_silo,
            }
        })
        .collect();

    risks.sort_by(|a, b| {
        b.risk_score
            .total_cmp(&a.risk_score)
            .then_with(|| b.churn.cmp(&a.churn))
            .then_with(|| a.path.cmp(&b.path))
    });
    risks
}

/// Computes commit momentum by comparing the trailing `window_months` against the preceding window.
pub fn compute_momentum(git: &GitReport, window_months: usize) -> MomentumSummary {
    let window = window_months.max(1);
    let longest_dormancy_days = git
        .dormant_periods
        .iter()
        .map(|period| period.days)
        .max()
        .unwrap_or(0);
    let active_months = git.timeline.iter().filter(|b| b.commits > 0).count();

    if git.timeline.is_empty() {
        let trend = match git.activity.level {
            ActivityLevel::Dormant => ActivityTrend::Dormant,
            _ => ActivityTrend::NoHistory,
        };
        return MomentumSummary {
            trend,
            recent_monthly_avg: 0.0,
            prior_monthly_avg: 0.0,
            change_ratio: None,
            active_months: 0,
            longest_dormancy_days,
            activity_level: git.activity.level,
        };
    }

    let mut ordered: Vec<&TimelineBucket> = git.timeline.iter().collect();
    ordered.sort_by(|a, b| a.period.cmp(&b.period));

    let total_buckets = ordered.len();
    let recent_start = total_buckets.saturating_sub(window);
    let recent_slice = &ordered[recent_start..];
    let recent_sum: u64 = recent_slice.iter().map(|b| b.commits).sum();
    let recent_monthly_avg = round4((recent_sum as f64) / (recent_slice.len() as f64));

    let prior_end = recent_start;
    let prior_start = prior_end.saturating_sub(window);
    let prior_slice = &ordered[prior_start..prior_end];
    let prior_monthly_avg = if prior_slice.is_empty() {
        0.0
    } else {
        let prior_sum: u64 = prior_slice.iter().map(|b| b.commits).sum();
        round4((prior_sum as f64) / (prior_slice.len() as f64))
    };

    let change_ratio = if prior_monthly_avg > 0.0 {
        Some(round4(
            (recent_monthly_avg - prior_monthly_avg) / prior_monthly_avg,
        ))
    } else {
        None
    };

    let trend =
        if git.activity.level == ActivityLevel::Dormant || (recent_sum == 0 && active_months > 0) {
            ActivityTrend::Dormant
        } else if prior_slice.is_empty() {
            if recent_sum > 0 {
                ActivityTrend::Steady
            } else {
                ActivityTrend::NoHistory
            }
        } else if let Some(ratio) = change_ratio {
            if ratio >= 0.25 {
                ActivityTrend::Accelerating
            } else if ratio <= -0.25 {
                ActivityTrend::Slowing
            } else {
                ActivityTrend::Steady
            }
        } else if recent_sum > 0 {
            ActivityTrend::Accelerating
        } else {
            ActivityTrend::Dormant
        };

    MomentumSummary {
        trend,
        recent_monthly_avg,
        prior_monthly_avg,
        change_ratio,
        active_months,
        longest_dormancy_days,
        activity_level: git.activity.level,
    }
}

fn log_normalize(value: u64, max_value: u64) -> f64 {
    if value == 0 || max_value == 0 {
        return 0.0;
    }
    let num = ((value as f64) + 1.0).ln();
    let den = ((max_value as f64) + 1.0).ln();
    if den <= 0.0 {
        0.0
    } else {
        (num / den).clamp(0.0, 1.0)
    }
}

fn author_concentration_factor(authors: u32) -> f64 {
    match authors {
        0 | 1 => 1.0,
        2 => 0.55,
        3 => 0.30,
        4 => 0.15,
        _ => 0.05,
    }
}

fn contributors_needed_for_share(
    sorted_desc: &[u64],
    total_commits: u64,
    target_share: f64,
) -> u32 {
    if sorted_desc.is_empty() || total_commits == 0 {
        return 0;
    }
    let threshold = (total_commits as f64) * target_share;
    let mut cumulative = 0u64;
    for (idx, &count) in sorted_desc.iter().enumerate() {
        cumulative = cumulative.saturating_add(count);
        if (cumulative as f64) + f64::EPSILON >= threshold {
            return u32::try_from(idx + 1).unwrap_or(u32::MAX);
        }
    }
    u32::try_from(sorted_desc.len()).unwrap_or(u32::MAX)
}

fn compute_gini(values_desc: &[u64]) -> f64 {
    let n = values_desc.len();
    if n <= 1 {
        return 0.0;
    }
    let sum: f64 = values_desc.iter().map(|&v| v as f64).sum();
    if sum <= 0.0 {
        return 0.0;
    }
    let mut asc: Vec<u64> = values_desc.to_vec();
    asc.sort_unstable();
    let weighted_sum: f64 = asc
        .iter()
        .enumerate()
        .map(|(idx, &v)| ((idx + 1) as f64) * (v as f64))
        .sum();
    let n_f64 = n as f64;
    let gini = (2.0 * weighted_sum) / (n_f64 * sum) - (n_f64 + 1.0) / n_f64;
    gini.clamp(0.0, 1.0)
}

fn build_file_signals(
    file: &FileHistoryRecord,
    churn: u64,
    renames: usize,
    factors: &RiskFactorBreakdown,
) -> Vec<String> {
    let mut signals = Vec::new();
    if factors.commit_frequency >= 0.75 {
        signals.push(format!("High commit frequency ({} commits)", file.commits));
    }
    if factors.churn_volume >= 0.75 {
        signals.push(format!("High cumulative churn ({churn} lines)"));
    }
    if factors.recent_velocity >= 0.70 && file.recent_commits > 0 {
        signals.push(format!(
            "Elevated recent activity ({} recent commits)",
            file.recent_commits
        ));
    }
    if file.authors <= 1 && file.commits >= 3 {
        signals.push("Single-author file history".to_owned());
    }
    if renames >= 2 {
        signals.push(format!("Moved or renamed {renames} times"));
    }
    signals
}

fn round4(value: f64) -> f64 {
    (value * 10_000.0).round() / 10_000.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use repodna_core::model::git::{ActivitySummary, DormantPeriod};
    use repodna_core::time::Timestamp;

    fn file_rec(
        path: &str,
        commits: u32,
        recent_commits: u32,
        authors: u32,
        insertions: u64,
        deletions: u64,
        renames: usize,
    ) -> FileHistoryRecord {
        FileHistoryRecord {
            path: path.to_owned(),
            commits,
            authors,
            insertions,
            deletions,
            first_seen: Timestamp::UNIX_EPOCH,
            last_changed: Timestamp::UNIX_EPOCH,
            recent_commits,
            previous_paths: (0..renames).map(|i| format!("old_{i}/{path}")).collect(),
        }
    }

    fn contributor(id: &str, commits: u64) -> ContributorRecord {
        ContributorRecord {
            id: id.to_owned(),
            name: id.to_owned(),
            commits,
            insertions: commits * 10,
            deletions: commits * 3,
            first_commit: Timestamp::UNIX_EPOCH,
            last_commit: Timestamp::UNIX_EPOCH,
            active_days: 10,
            areas: Vec::new(),
        }
    }

    fn bucket(period: &str, commits: u64) -> TimelineBucket {
        TimelineBucket {
            period: period.to_owned(),
            start: Timestamp::UNIX_EPOCH,
            commits,
            authors: 1,
            insertions: commits * 10,
            deletions: commits * 2,
        }
    }

    #[test]
    fn handles_empty_git_report_cleanly() {
        let report = analyze_evolution_risk(&GitReport::default(), &RiskOptions::default());
        assert!(report.file_risks.is_empty());
        assert!(report.ownership_silos.is_empty());
        assert!(report.directory_risks.is_empty());
        assert_eq!(report.total_files_scored, 0);
        assert_eq!(report.bus_factor.bus_factor_50, 0);
        assert_eq!(report.bus_factor.concentration_label, "No history");
        assert_eq!(report.momentum.trend, ActivityTrend::NoHistory);
        assert!(!report.notes.is_empty());
    }

    #[test]
    fn scores_and_ranks_hotspots_with_factor_breakdown() {
        let files = vec![
            file_rec("src/core/engine.rs", 80, 20, 1, 2500, 1200, 3),
            file_rec("src/utils/format.rs", 12, 2, 4, 140, 60, 0),
            file_rec("src/constants.rs", 2, 0, 2, 20, 5, 0),
        ];
        let opts = RiskOptions::default();
        let scored = score_files(&files, &opts);

        assert_eq!(scored.len(), 3);
        assert_eq!(scored[0].path, "src/core/engine.rs");
        assert_eq!(scored[0].tier, RiskTier::Critical);
        assert!(scored[0].score > scored[1].score);
        assert!(scored[1].score > scored[2].score);
        assert_eq!(scored[0].factors.commit_frequency, 1.0);
        assert_eq!(scored[0].factors.churn_volume, 1.0);
        assert_eq!(scored[0].factors.recent_velocity, 1.0);
        assert_eq!(scored[0].factors.single_author_factor, 1.0);
        assert_eq!(scored[0].factors.rename_instability, 1.0);
        assert!(
            scored[0]
                .signals
                .iter()
                .any(|s| s.contains("Single-author"))
        );
        assert!(
            scored[0]
                .signals
                .iter()
                .any(|s| s.contains("renamed 3 times"))
        );
    }

    #[test]
    fn detects_and_sorts_ownership_silos() {
        let files = vec![
            file_rec("src/a.rs", 10, 4, 1, 300, 100, 0),
            file_rec("src/b.rs", 12, 1, 1, 900, 100, 0),
            file_rec("src/team.rs", 20, 5, 3, 1000, 400, 0),
            file_rec("src/tiny.rs", 2, 1, 1, 30, 10, 0),
        ];
        let silos = detect_ownership_silos(&files, &RiskOptions::default());
        assert_eq!(silos.len(), 2);
        assert_eq!(silos[0].path, "src/a.rs");
        assert_eq!(silos[1].path, "src/b.rs");
        assert!(silos[0].reason.contains("recent"));
    }

    #[test]
    fn computes_bus_factor_hhi_and_gini_accurately() {
        let single = compute_bus_factor(&[contributor("alice", 50)], &[]);
        assert_eq!(single.bus_factor_50, 1);
        assert_eq!(single.bus_factor_80, 1);
        assert_eq!(single.herfindahl_index, 1.0);
        assert_eq!(single.gini_coefficient, 0.0);
        assert_eq!(single.concentration_label, "Single-maintainer");

        let balanced = compute_bus_factor(
            &[
                contributor("a", 25),
                contributor("b", 25),
                contributor("c", 25),
                contributor("d", 25),
            ],
            &[
                file_rec("f1.rs", 5, 1, 1, 10, 5, 0),
                file_rec("f2.rs", 5, 1, 3, 10, 5, 0),
            ],
        );
        assert_eq!(balanced.bus_factor_50, 2);
        assert_eq!(balanced.bus_factor_80, 4);
        assert_eq!(balanced.herfindahl_index, 0.25);
        assert_eq!(balanced.gini_coefficient, 0.0);
        assert_eq!(balanced.single_author_file_ratio, 0.5);

        let skewed = compute_bus_factor(
            &[
                contributor("lead", 85),
                contributor("b", 5),
                contributor("c", 5),
                contributor("d", 5),
            ],
            &[],
        );
        assert_eq!(skewed.bus_factor_50, 1);
        assert_eq!(skewed.bus_factor_80, 1);
        assert_eq!(skewed.concentration_label, "Highly concentrated");
        assert!(skewed.gini_coefficient > 0.5);
        assert!(skewed.herfindahl_index > 0.7);
    }

    #[test]
    fn scores_directories_and_flags_directory_silos() {
        let dirs = vec![
            DirectoryActivity {
                path: "crates/core".to_owned(),
                commits: 50,
                churn: 4000,
                authors: 1,
                last_changed: Timestamp::UNIX_EPOCH,
                recent_churn_share: 0.8,
            },
            DirectoryActivity {
                path: "docs".to_owned(),
                commits: 4,
                churn: 200,
                authors: 3,
                last_changed: Timestamp::UNIX_EPOCH,
                recent_churn_share: 0.05,
            },
        ];
        let scored = score_directories(&dirs, &RiskOptions::default());
        assert_eq!(scored.len(), 2);
        assert_eq!(scored[0].path, "crates/core");
        assert!(scored[0].is_silo);
        assert!(scored[0].risk_score > 0.85);
        assert_eq!(scored[0].tier, RiskTier::Critical);
        assert!(!scored[1].is_silo);
    }

    #[test]
    fn detects_accelerating_steady_slowing_and_dormant_momentum() {
        let mut git = GitReport {
            activity: ActivitySummary {
                level: ActivityLevel::Active,
                ..ActivitySummary::default()
            },
            timeline: vec![
                bucket("2026-07", 4),
                bucket("2026-08", 4),
                bucket("2026-09", 4),
                bucket("2026-10", 10),
                bucket("2026-11", 10),
                bucket("2026-12", 10),
            ],
            dormant_periods: vec![DormantPeriod {
                start: Timestamp::UNIX_EPOCH,
                end: Timestamp::UNIX_EPOCH,
                days: 45,
                before_commit: "aaa".to_owned(),
                after_commit: "bbb".to_owned(),
            }],
            ..GitReport::default()
        };
        let accel = compute_momentum(&git, 3);
        assert_eq!(accel.trend, ActivityTrend::Accelerating);
        assert_eq!(accel.recent_monthly_avg, 10.0);
        assert_eq!(accel.prior_monthly_avg, 4.0);
        assert_eq!(accel.change_ratio, Some(1.5));
        assert_eq!(accel.longest_dormancy_days, 45);

        git.timeline[3].commits = 1;
        git.timeline[4].commits = 1;
        git.timeline[5].commits = 1;
        let slowing = compute_momentum(&git, 3);
        assert_eq!(slowing.trend, ActivityTrend::Slowing);

        git.timeline[3].commits = 4;
        git.timeline[4].commits = 4;
        git.timeline[5].commits = 4;
        let steady = compute_momentum(&git, 3);
        assert_eq!(steady.trend, ActivityTrend::Steady);

        git.activity.level = ActivityLevel::Dormant;
        let dormant = compute_momentum(&git, 3);
        assert_eq!(dormant.trend, ActivityTrend::Dormant);
    }

    #[test]
    fn includes_shallow_and_truncated_caveat_notes() {
        let git = GitReport {
            shallow: true,
            history_truncated: true,
            file_history: vec![file_rec("src/lib.rs", 10, 5, 2, 300, 100, 0)],
            ..GitReport::default()
        };
        let report = analyze_evolution_risk(&git, &RiskOptions::default());
        assert_eq!(report.total_files_scored, 1);
        assert!(report.notes.iter().any(|n| n.contains("Shallow clone")));
        assert!(report.notes.iter().any(|n| n.contains("truncated")));
    }
}
