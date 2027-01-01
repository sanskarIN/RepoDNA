//! Static supply-chain and security auditor for GitHub Actions workflow files.
//!
//! Inspects `.github/workflows/*.yml` and `.github/workflows/*.yaml` definitions using a
//! deterministic, linear-time line scanner (no regex backtracking) to surface high-signal
//! CI/CD security issues: unpinned third-party actions, unsafe `pull_request_target`
//! checkouts, broad `GITHUB_TOKEN` permissions, shell expression injection in `run:` blocks,
//! persisted checkout credentials on pull-request workflows, self-hosted runners exposed to
//! pull requests, and jobs missing `timeout-minutes`.

use repodna_core::confidence::Confidence;
use repodna_core::severity::Severity;

/// Untrusted GitHub Actions expression prefixes that may contain attacker-controlled text.
const UNTRUSTED_EXPRESSIONS: &[&str] = &[
    "github.event.issue.title",
    "github.event.issue.body",
    "github.event.pull_request.title",
    "github.event.pull_request.body",
    "github.event.pull_request.head.ref",
    "github.event.pull_request.head.label",
    "github.event.pull_request.head.repo.default_branch",
    "github.event.comment.body",
    "github.event.review.body",
    "github.event.review_comment.body",
    "github.event.discussion.title",
    "github.event.discussion.body",
    "github.event.pages.",
    "github.event.commits.",
    "github.event.head_commit.message",
    "github.event.head_commit.author.email",
    "github.event.head_commit.author.name",
    "github.event.workflow_run.head_branch",
    "github.event.workflow_run.head_commit.message",
    "github.head_ref",
];

/// Untrusted checkout `ref:` patterns dangerous when combined with `pull_request_target`.
const UNTRUSTED_PR_CHECKOUT_REFS: &[&str] = &[
    "github.event.pull_request.head.sha",
    "github.event.pull_request.head.ref",
    "github.head_ref",
];

/// High-privilege write scopes flagged when granted broadly at workflow top level.
const HIGH_PRIVILEGE_WRITE_SCOPES: &[&str] = &[
    "contents",
    "packages",
    "id-token",
    "actions",
    "security-events",
    "deployments",
    "pages",
    "workflows",
];

/// Identifier for a GitHub Actions workflow security audit rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum WorkflowRuleId {
    /// Third-party `uses:` action is referenced by mutable tag or branch rather than a 40-character commit SHA.
    UnpinnedAction,
    /// `pull_request_target` workflow checks out untrusted pull-request head code.
    PullRequestTargetCheckout,
    /// Workflow grants `write-all` or broad top-level write permissions to `GITHUB_TOKEN`.
    BroadPermissions,
    /// Untrusted event metadata is interpolated directly into a `run:` shell command via `${{ ... }}`.
    ScriptInjection,
    /// `actions/checkout` in a pull-request workflow does not set `persist-credentials: false`.
    CheckoutPersistCredentials,
    /// Job does not declare `timeout-minutes`, allowing hung runners to consume quota.
    MissingJobTimeout,
    /// Pull-request workflow executes on a `self-hosted` runner.
    SelfHostedRunnerOnPullRequest,
}

impl WorkflowRuleId {
    /// All workflow audit rules in canonical order.
    pub const ALL: [WorkflowRuleId; 7] = [
        WorkflowRuleId::PullRequestTargetCheckout,
        WorkflowRuleId::ScriptInjection,
        WorkflowRuleId::BroadPermissions,
        WorkflowRuleId::UnpinnedAction,
        WorkflowRuleId::SelfHostedRunnerOnPullRequest,
        WorkflowRuleId::CheckoutPersistCredentials,
        WorkflowRuleId::MissingJobTimeout,
    ];

    /// Stable kebab-case rule identifier.
    pub const fn as_str(self) -> &'static str {
        match self {
            WorkflowRuleId::UnpinnedAction => "workflow-unpinned-action",
            WorkflowRuleId::PullRequestTargetCheckout => "workflow-pull-request-target-checkout",
            WorkflowRuleId::BroadPermissions => "workflow-broad-permissions",
            WorkflowRuleId::ScriptInjection => "workflow-expression-injection",
            WorkflowRuleId::CheckoutPersistCredentials => "workflow-checkout-persist-credentials",
            WorkflowRuleId::MissingJobTimeout => "workflow-missing-timeout",
            WorkflowRuleId::SelfHostedRunnerOnPullRequest => "workflow-self-hosted-pr-runner",
        }
    }

    /// Default severity level for this rule.
    pub const fn default_severity(self) -> Severity {
        match self {
            WorkflowRuleId::PullRequestTargetCheckout | WorkflowRuleId::ScriptInjection => {
                Severity::Critical
            }
            WorkflowRuleId::BroadPermissions
            | WorkflowRuleId::UnpinnedAction
            | WorkflowRuleId::SelfHostedRunnerOnPullRequest => Severity::Warning,
            WorkflowRuleId::CheckoutPersistCredentials => Severity::Attention,
            WorkflowRuleId::MissingJobTimeout => Severity::Info,
        }
    }

    /// Default confidence level for this rule.
    pub const fn default_confidence(self) -> Confidence {
        match self {
            WorkflowRuleId::PullRequestTargetCheckout
            | WorkflowRuleId::ScriptInjection
            | WorkflowRuleId::BroadPermissions
            | WorkflowRuleId::UnpinnedAction => Confidence::High,
            WorkflowRuleId::SelfHostedRunnerOnPullRequest
            | WorkflowRuleId::CheckoutPersistCredentials
            | WorkflowRuleId::MissingJobTimeout => Confidence::Medium,
        }
    }

    /// Short description of what this rule checks.
    pub const fn summary(self) -> &'static str {
        match self {
            WorkflowRuleId::UnpinnedAction => {
                "Third-party GitHub Action is not pinned to a full 40-character commit SHA"
            }
            WorkflowRuleId::PullRequestTargetCheckout => {
                "pull_request_target workflow checks out untrusted pull-request head code"
            }
            WorkflowRuleId::BroadPermissions => {
                "Workflow grants broad write permissions to GITHUB_TOKEN"
            }
            WorkflowRuleId::ScriptInjection => {
                "Untrusted GitHub event expression is interpolated directly into a shell command"
            }
            WorkflowRuleId::CheckoutPersistCredentials => {
                "actions/checkout does not disable persist-credentials on a pull-request workflow"
            }
            WorkflowRuleId::MissingJobTimeout => "Workflow job does not configure timeout-minutes",
            WorkflowRuleId::SelfHostedRunnerOnPullRequest => {
                "Pull-request workflow targets a self-hosted runner"
            }
        }
    }

    /// Actionable remediation guidance for this rule.
    pub const fn remediation(self) -> &'static str {
        match self {
            WorkflowRuleId::UnpinnedAction => {
                "Pin third-party actions to an immutable 40-character commit SHA (with the version tag in a trailing comment)."
            }
            WorkflowRuleId::PullRequestTargetCheckout => {
                "Avoid checking out PR head refs under pull_request_target, or switch to pull_request with read-only permissions."
            }
            WorkflowRuleId::BroadPermissions => {
                "Set top-level `permissions: read-all` or `{}` and grant minimal write scopes only on the specific job that needs them."
            }
            WorkflowRuleId::ScriptInjection => {
                "Pass untrusted expressions through an intermediate `env:` variable and quote it in the shell command."
            }
            WorkflowRuleId::CheckoutPersistCredentials => {
                "Add `persist-credentials: false` under `with:` on `actions/checkout` steps when git push is not required."
            }
            WorkflowRuleId::MissingJobTimeout => {
                "Set `timeout-minutes` on every job to prevent stuck runs from exhausting CI capacity."
            }
            WorkflowRuleId::SelfHostedRunnerOnPullRequest => {
                "Use ephemeral GitHub-hosted runners for untrusted pull-request workflows rather than persistent self-hosted runners."
            }
        }
    }
}

/// Configuration options for [`audit_workflow_yaml`] and [`audit_workflows`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowAuditOptions {
    /// Action owner/repo prefixes exempt from [`WorkflowRuleId::UnpinnedAction`] checks (e.g., `"my-org/"`).
    pub allowed_unpinned_prefixes: Vec<String>,
    /// Whether to report [`WorkflowRuleId::MissingJobTimeout`].
    pub check_missing_timeouts: bool,
    /// Whether to report [`WorkflowRuleId::CheckoutPersistCredentials`].
    pub check_persist_credentials: bool,
    /// Maximum findings emitted per workflow file (`0` means unlimited).
    pub max_findings_per_file: usize,
}

impl Default for WorkflowAuditOptions {
    fn default() -> Self {
        Self {
            allowed_unpinned_prefixes: Vec::new(),
            check_missing_timeouts: true,
            check_persist_credentials: true,
            max_findings_per_file: 100,
        }
    }
}

/// A single static security finding inside a GitHub Actions workflow file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowFinding {
    /// Rule that produced this finding.
    pub rule: WorkflowRuleId,
    /// Repository-relative workflow path.
    pub path: String,
    /// 1-based line number where the signal was observed.
    pub line: usize,
    /// Assigned severity level.
    pub severity: Severity,
    /// Assigned confidence level.
    pub confidence: Confidence,
    /// Concise human-readable explanation of the specific finding.
    pub message: String,
    /// Trimmed source line snippet (capped for readability).
    pub snippet: String,
    /// Concrete remediation guidance.
    pub remediation: &'static str,
}

/// Per-workflow summary metrics produced alongside findings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowFileSummary {
    /// Repository-relative workflow path.
    pub path: String,
    /// `true` if the workflow triggers on `pull_request_target`.
    pub has_pull_request_target: bool,
    /// `true` if the workflow triggers on `pull_request` or `pull_request_target`.
    pub handles_pull_requests: bool,
    /// Total external `uses:` references inspected in this file.
    pub uses_count: usize,
    /// Count of `uses:` references pinned to an immutable commit SHA or digest (or local path).
    pub pinned_uses_count: usize,
    /// Count of `uses:` references pointing to a mutable tag or branch.
    pub unpinned_uses_count: usize,
    /// Number of jobs parsed under `jobs:`.
    pub job_count: usize,
    /// Number of findings emitted for this file.
    pub findings_count: usize,
}

/// Aggregated workflow security audit across one or more workflow files.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkflowAuditReport {
    /// Per-file workflow summaries, sorted by path.
    pub files: Vec<WorkflowFileSummary>,
    /// All findings sorted by descending severity, then path, line, and rule.
    pub findings: Vec<WorkflowFinding>,
    /// Number of workflow files audited.
    pub total_workflows: usize,
    /// Total external `uses:` references inspected across all workflows.
    pub total_uses: usize,
    /// Total pinned `uses:` references across all workflows.
    pub pinned_uses: usize,
    /// Ratio of pinned to total `uses:` references (`1.0` when `total_uses == 0`).
    pub pinning_ratio: f64,
    /// Count of [`Severity::Critical`] findings.
    pub critical_count: usize,
    /// Count of [`Severity::Warning`] findings.
    pub warning_count: usize,
    /// Count of [`Severity::Attention`] findings.
    pub attention_count: usize,
    /// Count of [`Severity::Info`] findings.
    pub info_count: usize,
}

/// Returns `true` when `path` looks like a GitHub Actions workflow YAML file.
pub fn is_workflow_path(path: &str) -> bool {
    let normalized = path.replace('\\', "/").to_ascii_lowercase();
    let trimmed = normalized.trim_start_matches("./");
    trimmed.starts_with(".github/workflows/")
        && (trimmed.ends_with(".yml") || trimmed.ends_with(".yaml"))
}

/// Returns `true` when a `uses:` reference is local (`./...`), pinned to a 40-hex commit SHA,
/// or a `docker://` image pinned by `@sha256:<64-hex>`.
pub fn is_pinned_action_ref(reference: &str) -> bool {
    let trimmed = reference.trim().trim_matches('"').trim_matches('\'');
    if trimmed.is_empty() || trimmed.starts_with("./") || trimmed.starts_with(".\\") {
        return true;
    }
    if let Some(rest) = trimmed.strip_prefix("docker://") {
        if let Some((_, digest)) = rest.rsplit_once("@sha256:") {
            return digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit());
        }
        return false;
    }
    if let Some((_, git_ref)) = trimmed.rsplit_once('@') {
        return git_ref.len() == 40 && git_ref.bytes().all(|b| b.is_ascii_hexdigit());
    }
    false
}
/// Audits multiple workflow files and returns an aggregated [`WorkflowAuditReport`].
pub fn audit_workflows<'a>(
    files: impl IntoIterator<Item = (&'a str, &'a str)>,
    options: &WorkflowAuditOptions,
) -> WorkflowAuditReport {
    let mut summaries = Vec::new();
    let mut findings = Vec::new();

    for (path, content) in files {
        let (summary, file_findings) = audit_workflow_yaml(path, content, options);
        summaries.push(summary);
        findings.extend(file_findings);
    }

    summaries.sort_by(|a, b| a.path.cmp(&b.path));
    findings.sort_by(|a, b| {
        b.severity
            .cmp(&a.severity)
            .then_with(|| a.path.cmp(&b.path))
            .then_with(|| a.line.cmp(&b.line))
            .then_with(|| a.rule.cmp(&b.rule))
    });

    let total_workflows = summaries.len();
    let total_uses: usize = summaries.iter().map(|s| s.uses_count).sum();
    let pinned_uses: usize = summaries.iter().map(|s| s.pinned_uses_count).sum();
    let pinning_ratio = if total_uses == 0 {
        1.0
    } else {
        ((pinned_uses as f64) / (total_uses as f64) * 10_000.0).round() / 10_000.0
    };

    let mut critical_count = 0usize;
    let mut warning_count = 0usize;
    let mut attention_count = 0usize;
    let mut info_count = 0usize;
    for finding in &findings {
        match finding.severity {
            Severity::Critical => critical_count += 1,
            Severity::Warning => warning_count += 1,
            Severity::Attention => attention_count += 1,
            Severity::Info => info_count += 1,
        }
    }

    WorkflowAuditReport {
        files: summaries,
        findings,
        total_workflows,
        total_uses,
        pinned_uses,
        pinning_ratio,
        critical_count,
        warning_count,
        attention_count,
        info_count,
    }
}

#[derive(Debug, Default)]
struct PendingCheckout {
    line: usize,
    step_indent: usize,
    snippet: String,
    persist_disabled: bool,
    flagged_untrusted_ref: bool,
}

#[derive(Debug)]
struct ActiveJob {
    name: String,
    line: usize,
    indent: usize,
    has_timeout: bool,
    is_reusable_call: bool,
}

/// Audits a single GitHub Actions workflow YAML document.
pub fn audit_workflow_yaml(
    path: &str,
    content: &str,
    options: &WorkflowAuditOptions,
) -> (WorkflowFileSummary, Vec<WorkflowFinding>) {
    let lines: Vec<&str> = content.lines().collect();
    let (has_pull_request_target, handles_pull_requests) = detect_triggers(&lines);

    let mut findings = Vec::new();
    let mut uses_count = 0usize;
    let mut pinned_uses_count = 0usize;
    let mut unpinned_uses_count = 0usize;
    let mut job_count = 0usize;

    let mut in_top_permissions = false;
    let mut in_jobs = false;
    let mut jobs_indent = 0usize;
    let mut current_job: Option<ActiveJob> = None;
    let mut pending_checkout: Option<PendingCheckout> = None;
    let mut run_block_indent: Option<usize> = None;

    for (idx, raw_line) in lines.iter().enumerate() {
        let line_no = idx + 1;
        let indent = leading_spaces(raw_line);
        let trimmed = raw_line.trim();

        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }

        // If inside a multi-line `run: |` or `run: >` block, inspect lines deeper than the `run:` key.
        if let Some(block_indent) = run_block_indent {
            if indent > block_indent {
                check_script_injection(path, line_no, raw_line, &mut findings);
                continue;
            }
            run_block_indent = None;
        }

        let code = strip_yaml_comment(trimmed).trim();
        if code.is_empty() {
            continue;
        }

        // Flush pending checkout if we moved out of its step block.
        if let Some(ref checkout) = pending_checkout {
            let is_new_step = code.starts_with("- ") && indent <= checkout.step_indent;
            let exited_step = indent < checkout.step_indent;
            if is_new_step || exited_step {
                if let Some(done) = pending_checkout.take() {
                    finalize_checkout(path, &done, handles_pull_requests, options, &mut findings);
                }
            }
        }

        // Top-level keys (indent == 0).
        if indent == 0 {
            in_top_permissions = false;
            if let Some(done) = current_job.take() {
                finalize_job(path, &done, options, &mut findings);
            }
            if let Some(rest) = code.strip_prefix("permissions:") {
                let value = rest.trim().to_ascii_lowercase();
                if value == "write-all" {
                    push_finding(
                        &mut findings,
                        WorkflowRuleId::BroadPermissions,
                        path,
                        line_no,
                        "Workflow grants `permissions: write-all` to GITHUB_TOKEN".to_owned(),
                        trimmed,
                    );
                } else if value.is_empty() {
                    in_top_permissions = true;
                }
            } else if code.starts_with("jobs:") {
                in_jobs = true;
                jobs_indent = indent;
            } else {
                in_jobs = false;
            }
            continue;
        }

        // Top-level `permissions:` mapping entries.
        if in_top_permissions {
            if let Some((scope, val)) = split_yaml_kv(code) {
                let scope_lower = scope.to_ascii_lowercase();
                let val_lower = val.to_ascii_lowercase();
                if val_lower == "write"
                    && HIGH_PRIVILEGE_WRITE_SCOPES.contains(&scope_lower.as_str())
                {
                    push_finding(
                        &mut findings,
                        WorkflowRuleId::BroadPermissions,
                        path,
                        line_no,
                        format!("Top-level `permissions` grants `{scope}: write` across all jobs"),
                        trimmed,
                    );
                }
            }
            continue;
        }

        // Job-level `permissions: write-all`.
        if let Some(rest) = code.strip_prefix("permissions:") {
            if rest.trim().eq_ignore_ascii_case("write-all") {
                push_finding(
                    &mut findings,
                    WorkflowRuleId::BroadPermissions,
                    path,
                    line_no,
                    "Job grants `permissions: write-all` to GITHUB_TOKEN".to_owned(),
                    trimmed,
                );
            }
        }

        // Track job boundaries directly under `jobs:`.
        if in_jobs {
            let is_job_header = match &current_job {
                Some(job) => indent == job.indent && code.ends_with(':') && !code.starts_with('-'),
                None => indent > jobs_indent && code.ends_with(':') && !code.starts_with('-'),
            };
            if is_job_header {
                if let Some(done) = current_job.take() {
                    finalize_job(path, &done, options, &mut findings);
                }
                let job_name = code.trim_end_matches(':').trim().to_owned();
                job_count += 1;
                current_job = Some(ActiveJob {
                    name: job_name,
                    line: line_no,
                    indent,
                    has_timeout: false,
                    is_reusable_call: false,
                });
                continue;
            }
        }

        // Inspect job properties (timeout-minutes, runs-on, reusable workflow uses).
        if let Some(ref mut job) = current_job {
            if indent > job.indent {
                let effective = code.strip_prefix("- ").map(str::trim).unwrap_or(code);
                if let Some((key, val)) = split_yaml_kv(effective) {
                    if key == "timeout-minutes" && !val.is_empty() {
                        job.has_timeout = true;
                    } else if key == "runs-on" && handles_pull_requests {
                        let lower_val = val.to_ascii_lowercase();
                        if lower_val.contains("self-hosted") {
                            push_finding(
                                &mut findings,
                                WorkflowRuleId::SelfHostedRunnerOnPullRequest,
                                path,
                                line_no,
                                format!(
                                    "Job `{}` runs on a self-hosted runner in a pull-request workflow",
                                    job.name
                                ),
                                trimmed,
                            );
                        }
                    } else if key == "uses" && indent == job.indent + 2 && !code.starts_with('-') {
                        job.is_reusable_call = true;
                    }
                }
            }
        }

        // Inspect step `with:` keys for an active `actions/checkout` step.
        if let Some(ref mut checkout) = pending_checkout {
            if let Some((key, val)) = split_yaml_kv(code) {
                if key == "persist-credentials" && val.eq_ignore_ascii_case("false") {
                    checkout.persist_disabled = true;
                } else if key == "ref"
                    && has_pull_request_target
                    && !checkout.flagged_untrusted_ref
                    && contains_any_case_insensitive(val, UNTRUSTED_PR_CHECKOUT_REFS)
                {
                    checkout.flagged_untrusted_ref = true;
                    push_finding(
                        &mut findings,
                        WorkflowRuleId::PullRequestTargetCheckout,
                        path,
                        line_no,
                        format!(
                            "Checkout under `pull_request_target` references untrusted PR head (`{val}`)"
                        ),
                        trimmed,
                    );
                }
            }
        }

        // Inspect `uses:` and `run:` keys on steps or reusable workflow calls.
        let effective = code.strip_prefix("- ").map(str::trim).unwrap_or(code);
        if let Some((key, val)) = split_yaml_kv(effective) {
            if key == "uses" && !val.is_empty() {
                let reference = val.trim_matches('"').trim_matches('\'');
                uses_count += 1;
                let exempt = options
                    .allowed_unpinned_prefixes
                    .iter()
                    .any(|prefix| reference.starts_with(prefix.as_str()));
                if is_pinned_action_ref(reference) {
                    pinned_uses_count += 1;
                } else {
                    unpinned_uses_count += 1;
                    if !exempt {
                        push_finding(
                            &mut findings,
                            WorkflowRuleId::UnpinnedAction,
                            path,
                            line_no,
                            format!(
                                "Action `{reference}` is not pinned to a full 40-character commit SHA"
                            ),
                            trimmed,
                        );
                    }
                }

                if reference
                    .to_ascii_lowercase()
                    .starts_with("actions/checkout@")
                {
                    pending_checkout = Some(PendingCheckout {
                        line: line_no,
                        step_indent: indent,
                        snippet: truncate_snippet(trimmed),
                        persist_disabled: false,
                        flagged_untrusted_ref: false,
                    });
                }
            } else if key == "run" {
                let run_val = val.trim();
                if run_val.starts_with('|') || run_val.starts_with('>') {
                    run_block_indent = Some(indent);
                } else if !run_val.is_empty() {
                    check_script_injection(path, line_no, raw_line, &mut findings);
                }
            }
        }
    }

    if let Some(done) = pending_checkout.take() {
        finalize_checkout(path, &done, handles_pull_requests, options, &mut findings);
    }
    if let Some(done) = current_job.take() {
        finalize_job(path, &done, options, &mut findings);
    }

    findings.sort_by(|a, b| {
        b.severity
            .cmp(&a.severity)
            .then_with(|| a.line.cmp(&b.line))
            .then_with(|| a.rule.cmp(&b.rule))
    });
    if options.max_findings_per_file > 0 {
        findings.truncate(options.max_findings_per_file);
    }

    let summary = WorkflowFileSummary {
        path: path.to_owned(),
        has_pull_request_target,
        handles_pull_requests,
        uses_count,
        pinned_uses_count,
        unpinned_uses_count,
        job_count,
        findings_count: findings.len(),
    };

    (summary, findings)
}

fn detect_triggers(lines: &[&str]) -> (bool, bool) {
    let mut in_on_block = false;
    let mut has_pr_target = false;
    let mut has_pr = false;

    for raw in lines {
        let indent = leading_spaces(raw);
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let code = strip_yaml_comment(trimmed).trim();
        if indent == 0 {
            if let Some(rest) = code.strip_prefix("on:") {
                let val = rest.trim().to_ascii_lowercase();
                if val.is_empty() {
                    in_on_block = true;
                } else {
                    in_on_block = false;
                    if val.contains("pull_request_target") {
                        has_pr_target = true;
                        has_pr = true;
                    }
                    if val.contains("pull_request") {
                        has_pr = true;
                    }
                }
            } else {
                in_on_block = false;
            }
        } else if in_on_block {
            let lower = code.to_ascii_lowercase();
            let key = lower
                .strip_prefix("- ")
                .unwrap_or(&lower)
                .split(':')
                .next()
                .unwrap_or("")
                .trim();
            if key == "pull_request_target" {
                has_pr_target = true;
                has_pr = true;
            } else if key == "pull_request" {
                has_pr = true;
            }
        }
    }

    (has_pr_target, has_pr)
}

fn finalize_checkout(
    path: &str,
    checkout: &PendingCheckout,
    handles_pull_requests: bool,
    options: &WorkflowAuditOptions,
    findings: &mut Vec<WorkflowFinding>,
) {
    if options.check_persist_credentials && handles_pull_requests && !checkout.persist_disabled {
        findings.push(WorkflowFinding {
            rule: WorkflowRuleId::CheckoutPersistCredentials,
            path: path.to_owned(),
            line: checkout.line,
            severity: WorkflowRuleId::CheckoutPersistCredentials.default_severity(),
            confidence: WorkflowRuleId::CheckoutPersistCredentials.default_confidence(),
            message: "`actions/checkout` on a pull-request workflow leaves git credentials persisted in `.git/config`"
                .to_owned(),
            snippet: checkout.snippet.clone(),
            remediation: WorkflowRuleId::CheckoutPersistCredentials.remediation(),
        });
    }
}

fn finalize_job(
    path: &str,
    job: &ActiveJob,
    options: &WorkflowAuditOptions,
    findings: &mut Vec<WorkflowFinding>,
) {
    if options.check_missing_timeouts && !job.has_timeout && !job.is_reusable_call {
        findings.push(WorkflowFinding {
            rule: WorkflowRuleId::MissingJobTimeout,
            path: path.to_owned(),
            line: job.line,
            severity: WorkflowRuleId::MissingJobTimeout.default_severity(),
            confidence: WorkflowRuleId::MissingJobTimeout.default_confidence(),
            message: format!("Job `{}` does not specify `timeout-minutes`", job.name),
            snippet: format!("{}:", job.name),
            remediation: WorkflowRuleId::MissingJobTimeout.remediation(),
        });
    }
}

fn check_script_injection(
    path: &str,
    line_no: usize,
    raw_line: &str,
    findings: &mut Vec<WorkflowFinding>,
) {
    let mut rest = raw_line;
    while let Some(start) = rest.find("${{") {
        let after = &rest[start + 3..];
        let Some(end) = after.find("}}") else {
            break;
        };
        let expr = after[..end].trim();
        let lower_expr = expr.to_ascii_lowercase();
        if let Some(matched) = UNTRUSTED_EXPRESSIONS
            .iter()
            .find(|&&pattern| lower_expr.contains(pattern))
        {
            push_finding(
                findings,
                WorkflowRuleId::ScriptInjection,
                path,
                line_no,
                format!(
                    "Untrusted expression `{matched}` is interpolated directly into a shell command"
                ),
                raw_line.trim(),
            );
            break;
        }
        rest = &after[end + 2..];
    }
}

fn push_finding(
    findings: &mut Vec<WorkflowFinding>,
    rule: WorkflowRuleId,
    path: &str,
    line: usize,
    message: String,
    snippet_source: &str,
) {
    findings.push(WorkflowFinding {
        rule,
        path: path.to_owned(),
        line,
        severity: rule.default_severity(),
        confidence: rule.default_confidence(),
        message,
        snippet: truncate_snippet(snippet_source),
        remediation: rule.remediation(),
    });
}

fn leading_spaces(line: &str) -> usize {
    line.bytes().take_while(|&b| b == b' ').count()
}

fn strip_yaml_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    for (idx, &b) in bytes.iter().enumerate() {
        match b {
            b'\'' if !in_double => in_single = !in_single,
            b'"' if !in_single => in_double = !in_double,
            b'#' if !in_single
                && !in_double
                && (idx == 0 || bytes[idx - 1].is_ascii_whitespace()) =>
            {
                return &line[..idx];
            }
            _ => {}
        }
    }
    line
}

fn split_yaml_kv(line: &str) -> Option<(&str, &str)> {
    let (key, val) = line.split_once(':')?;
    let key = key.trim();
    if key.is_empty() || key.contains(' ') {
        return None;
    }
    Some((key, val.trim()))
}

fn contains_any_case_insensitive(haystack: &str, needles: &[&str]) -> bool {
    let lower = haystack.to_ascii_lowercase();
    needles.iter().any(|needle| lower.contains(needle))
}

fn truncate_snippet(text: &str) -> String {
    const MAX_LEN: usize = 120;
    let trimmed = text.trim();
    if trimmed.chars().count() <= MAX_LEN {
        trimmed.to_owned()
    } else {
        let mut out: String = trimmed.chars().take(MAX_LEN - 3).collect();
        out.push_str("...");
        out
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    const PINNED_SHA: &str = "11bd71901bbe5b1630ceea73d27597364c9af683";

    #[test]
    fn recognizes_github_workflow_paths() {
        assert!(is_workflow_path(".github/workflows/ci.yml"));
        assert!(is_workflow_path(".github/workflows/release.YAML"));
        assert!(is_workflow_path(".github\\workflows\\deploy.yml"));
        assert!(!is_workflow_path(".github/dependabot.yml"));
        assert!(!is_workflow_path("workflows/ci.yml"));
    }

    #[test]
    fn classifies_pinned_and_unpinned_action_references() {
        assert!(is_pinned_action_ref(&format!(
            "actions/checkout@{PINNED_SHA}"
        )));
        assert!(is_pinned_action_ref("./.github/actions/local-build"));
        assert!(is_pinned_action_ref(
            "docker://alpine@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
        ));
        assert!(!is_pinned_action_ref("actions/checkout@v4"));
        assert!(!is_pinned_action_ref("actions/checkout@main"));
        assert!(!is_pinned_action_ref("docker://alpine:3.20"));
    }

    #[test]
    fn hardened_workflow_produces_zero_findings() {
        let yaml = format!(
            "name: CI\n\
             on:\n\
               pull_request:\n\
             permissions:\n\
               contents: read\n\
             jobs:\n\
               test:\n\
                 runs-on: ubuntu-latest\n\
                 timeout-minutes: 15\n\
                 steps:\n\
                   - uses: actions/checkout@{PINNED_SHA}\n\
                     with:\n\
                       persist-credentials: false\n\
                   - name: Safe env usage\n\
                     env:\n\
                       PR_TITLE: ${{{{ github.event.pull_request.title }}}}\n\
                     run: |\n\
                       echo \"$PR_TITLE\"\n\
                       echo \"${{{{ github.sha }}}}\"\n"
        );
        let (summary, findings) = audit_workflow_yaml(
            ".github/workflows/ci.yml",
            &yaml,
            &WorkflowAuditOptions::default(),
        );
        assert!(
            findings.is_empty(),
            "expected no findings, got {findings:?}"
        );
        assert_eq!(summary.uses_count, 1);
        assert_eq!(summary.pinned_uses_count, 1);
        assert_eq!(summary.unpinned_uses_count, 0);
        assert_eq!(summary.job_count, 1);
        assert!(summary.handles_pull_requests);
        assert!(!summary.has_pull_request_target);
    }

    #[test]
    fn detects_pull_request_target_checkout_and_script_injection() {
        let yaml = "\
name: PR Triage
on:
  pull_request_target:
permissions: write-all
jobs:
  triage:
    runs-on: self-hosted
    steps:
      - uses: actions/checkout@v4
        with:
          ref: ${{ github.event.pull_request.head.sha }}
      - name: Print title
        run: |
          echo \"Title: ${{ github.event.pull_request.title }}\"
";
        let (summary, findings) = audit_workflow_yaml(
            ".github/workflows/triage.yml",
            yaml,
            &WorkflowAuditOptions::default(),
        );
        assert!(summary.has_pull_request_target);
        assert_eq!(summary.unpinned_uses_count, 1);

        let rules: Vec<WorkflowRuleId> = findings.iter().map(|f| f.rule).collect();
        assert!(rules.contains(&WorkflowRuleId::PullRequestTargetCheckout));
        assert!(rules.contains(&WorkflowRuleId::ScriptInjection));
        assert!(rules.contains(&WorkflowRuleId::BroadPermissions));
        assert!(rules.contains(&WorkflowRuleId::UnpinnedAction));
        assert!(rules.contains(&WorkflowRuleId::SelfHostedRunnerOnPullRequest));
        assert!(rules.contains(&WorkflowRuleId::CheckoutPersistCredentials));
        assert!(rules.contains(&WorkflowRuleId::MissingJobTimeout));

        // Findings are sorted descending by severity (Critical first).
        assert_eq!(findings[0].severity, Severity::Critical);
    }

    #[test]
    fn flags_top_level_write_permissions_and_inline_run_injection() {
        let yaml = "\
on: [issue_comment]
permissions:
  contents: write
  id-token: write
jobs:
  comment:
    runs-on: ubuntu-latest
    timeout-minutes: 10
    steps:
      - run: echo ${{ github.event.comment.body }}
";
        let (_, findings) = audit_workflow_yaml(
            ".github/workflows/comment.yml",
            yaml,
            &WorkflowAuditOptions::default(),
        );
        assert_eq!(
            findings
                .iter()
                .filter(|f| f.rule == WorkflowRuleId::BroadPermissions)
                .count(),
            2
        );
        assert_eq!(
            findings
                .iter()
                .filter(|f| f.rule == WorkflowRuleId::ScriptInjection)
                .count(),
            1
        );
    }

    #[test]
    fn respects_allowed_unpinned_prefixes_and_option_toggles() {
        let yaml = "\
on: pull_request
jobs:
  build:
    runs-on: ubuntu-latest
    steps:
      - uses: my-org/internal-setup@v2
      - uses: actions/checkout@v4
";
        let opts = WorkflowAuditOptions {
            allowed_unpinned_prefixes: vec!["my-org/".to_owned()],
            check_missing_timeouts: false,
            check_persist_credentials: false,
            max_findings_per_file: 50,
        };
        let (summary, findings) = audit_workflow_yaml(".github/workflows/build.yml", yaml, &opts);
        assert_eq!(summary.uses_count, 2);
        assert_eq!(summary.unpinned_uses_count, 2);
        assert_eq!(findings.len(), 1);
        assert!(findings[0].message.contains("actions/checkout@v4"));
    }

    #[test]
    fn aggregates_multi_workflow_report_with_pinning_ratio() {
        let safe = format!(
            "on: push\njobs:\n  a:\n    runs-on: ubuntu-latest\n    timeout-minutes: 10\n    steps:\n      - uses: actions/checkout@{PINNED_SHA}\n"
        );
        let risky = "\
on: push
jobs:
  b:
    runs-on: ubuntu-latest
    timeout-minutes: 10
    steps:
      - uses: actions/setup-node@v4
";
        let report = audit_workflows(
            [
                (".github/workflows/b.yml", risky),
                (".github/workflows/a.yml", safe.as_str()),
            ],
            &WorkflowAuditOptions::default(),
        );
        assert_eq!(report.total_workflows, 2);
        assert_eq!(report.total_uses, 2);
        assert_eq!(report.pinned_uses, 1);
        assert_eq!(report.pinning_ratio, 0.5);
        assert_eq!(report.warning_count, 1);
        assert_eq!(report.critical_count, 0);
        assert_eq!(report.files[0].path, ".github/workflows/a.yml");
        assert_eq!(report.files[1].path, ".github/workflows/b.yml");
    }
}
