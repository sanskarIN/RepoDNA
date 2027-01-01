//! Privacy-safe redaction policy for full report and finding exports.
//!
//! Unlike bounded preview sanitization, every helper in this module operates linearly
//! across the full text, finding list, CSV table, Markdown export, or [`RepositoryDna`]
//! artifact without backtracking regular expressions.
//!
//! Three policies are supported:
//!
//! * [`RedactionPolicy::None`] leaves content untouched (except optional CSV formula
//!   neutralization when using [`redact_csv_cell`] or [`redact_csv_row`]).
//! * [`RedactionPolicy::Standard`] redacts high-confidence secret tokens, credentialed
//!   URLs, and local user home paths (Windows and POSIX).
//! * [`RedactionPolicy::Strict`] additionally redacts e-mail addresses and non-loopback
//!   IPv4 literals.

use repodna_core::finding::Finding;
use repodna_core::model::artifact::RepositoryDna;
use serde::{Deserialize, Serialize};

/// Controls how aggressively sensitive strings are scrubbed before export.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RedactionPolicy {
    /// Do not redact text content.
    None,
    /// Redact secret-like tokens, credentialed URLs, and local user home paths.
    #[default]
    Standard,
    /// Apply [`RedactionPolicy::Standard`] plus e-mail addresses and IPv4 literals.
    Strict,
}

/// Counts of redactions performed during an export pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RedactionSummary {
    /// High-confidence secret or API token values redacted.
    pub tokens: u64,
    /// URLs containing embedded userinfo credentials redacted.
    pub url_credentials: u64,
    /// Local user home directory prefixes rewritten to `~`.
    pub home_paths: u64,
    /// E-mail addresses redacted (strict mode).
    pub emails: u64,
    /// IPv4 literals redacted (strict mode).
    pub ipv4_addresses: u64,
    /// CSV cells neutralized against spreadsheet formula injection.
    pub csv_formulas_neutralized: u64,
}

impl RedactionSummary {
    /// Total number of redactions or neutralizations recorded.
    #[must_use]
    pub const fn total(&self) -> u64 {
        self.tokens
            + self.url_credentials
            + self.home_paths
            + self.emails
            + self.ipv4_addresses
            + self.csv_formulas_neutralized
    }

    /// Returns `true` when no redactions were needed.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.total() == 0
    }

    /// Adds counts from `other` into `self`.
    pub fn merge(&mut self, other: Self) {
        self.tokens += other.tokens;
        self.url_credentials += other.url_credentials;
        self.home_paths += other.home_paths;
        self.emails += other.emails;
        self.ipv4_addresses += other.ipv4_addresses;
        self.csv_formulas_neutralized += other.csv_formulas_neutralized;
    }
}

/// Known high-confidence secret token prefixes and minimum total token lengths.
const TOKEN_PREFIXES: &[(&str, usize)] = &[
    ("github_pat_", 24),
    ("ghp_", 20),
    ("gho_", 20),
    ("ghu_", 20),
    ("ghs_", 20),
    ("ghr_", 20),
    ("glpat-", 20),
    ("xoxb-", 20),
    ("xoxp-", 20),
    ("xoxa-", 20),
    ("xoxr-", 20),
    ("AKIA", 20),
    ("ASIA", 20),
    ("AIza", 30),
    ("npm_", 24),
    ("pypi-", 24),
    ("sk-proj-", 24),
    ("sk-live-", 20),
    ("sk_live_", 20),
    ("rk_live_", 20),
    ("sq0atp-", 20),
    ("sq0csp-", 20),
    ("SG.", 24),
    ("eyJ", 36),
];

/// Placeholder emitted for redacted secret tokens.
pub const REDACTED_TOKEN: &str = "[REDACTED_TOKEN]";
/// Placeholder emitted for redacted e-mail addresses.
pub const REDACTED_EMAIL: &str = "[REDACTED_EMAIL]";
/// Placeholder emitted for redacted IPv4 addresses.
pub const REDACTED_IP: &str = "[REDACTED_IP]";

fn is_token_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.')
}

fn is_boundary_before(bytes: &[u8], index: usize) -> bool {
    if index == 0 {
        return true;
    }
    let prev = bytes[index - 1];
    !(prev.is_ascii_alphanumeric() || prev == b'_')
}

fn is_url_char(byte: u8) -> bool {
    byte.is_ascii_graphic()
        && !matches!(byte, b'"' | b'\'' | b'<' | b'>' | b')' | b']' | b'}' | b',')
}

fn is_path_segment_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.')
}

fn is_email_local_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'%' | b'+' | b'-')
}

fn is_email_domain_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-')
}

fn url_scheme_prefix_len(rest: &str) -> Option<usize> {
    for prefix in [
        concat!("https:", "//"),
        concat!("http:", "//"),
        concat!("ssh:", "//"),
        concat!("git:", "//"),
    ] {
        if rest.starts_with(prefix) {
            return Some(prefix.len());
        }
    }
    None
}

/// Redacts embedded credentials from URLs containing `userinfo@host`.
fn redact_url_credentials(input: &str, summary: &mut RedactionSummary) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < bytes.len() {
        let rest = &input[i..];
        if let Some(slen) = url_scheme_prefix_len(rest) {
            let after_scheme = i + slen;
            let mut end = after_scheme;
            while end < bytes.len() && is_url_char(bytes[end]) {
                end += 1;
            }
            let authority_and_path = &input[after_scheme..end];
            let authority_end = authority_and_path
                .find(['/', '?', '#'])
                .unwrap_or(authority_and_path.len());
            let authority = &authority_and_path[..authority_end];
            if let Some(at_pos) = authority.rfind('@') {
                let userinfo = &authority[..at_pos];
                let host = &authority[at_pos + 1..];
                if !userinfo.is_empty() && !host.is_empty() && userinfo != "<redacted>" {
                    out.push_str(&input[i..after_scheme]);
                    out.push_str("<redacted>@");
                    out.push_str(&authority_and_path[at_pos + 1..]);
                    summary.url_credentials += 1;
                    i = end;
                    continue;
                }
            }
        }
        let ch = input[i..].chars().next().unwrap_or('\0');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Rewrites Windows (`C:\Users\alice\...`) and POSIX (`/Users/alice/...`,
/// `/home/alice/...`) home directory prefixes to `~`.
fn redact_home_paths(input: &str, summary: &mut RedactionSummary) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < bytes.len() {
        if i + 9 < bytes.len()
            && bytes[i].is_ascii_alphabetic()
            && bytes[i + 1] == b':'
            && matches!(bytes[i + 2], b'\\' | b'/')
            && is_boundary_before(bytes, i)
        {
            let sep = bytes[i + 2];
            let rest = &input[i + 3..];
            if rest.len() >= 6
                && rest[..5].eq_ignore_ascii_case("users")
                && rest.as_bytes()[5] == sep
            {
                let user_start = i + 9;
                let mut user_end = user_start;
                while user_end < bytes.len() && is_path_segment_char(bytes[user_end]) {
                    user_end += 1;
                }
                if user_end > user_start
                    && (user_end == bytes.len()
                        || matches!(
                            bytes[user_end],
                            b'\\' | b'/' | b' ' | b'"' | b'\'' | b')' | b',' | b':' | b'\n' | b'\r'
                        ))
                {
                    out.push('~');
                    summary.home_paths += 1;
                    i = user_end;
                    continue;
                }
            }
        }

        if bytes[i] == b'/' && is_boundary_before(bytes, i) {
            let rest = &input[i..];
            let prefix_len = if rest.starts_with("/Users/") {
                Some(7)
            } else if rest.starts_with("/home/") {
                Some(6)
            } else {
                None
            };
            if let Some(plen) = prefix_len {
                let user_start = i + plen;
                let mut user_end = user_start;
                while user_end < bytes.len() && is_path_segment_char(bytes[user_end]) {
                    user_end += 1;
                }
                if user_end > user_start
                    && (user_end == bytes.len()
                        || matches!(
                            bytes[user_end],
                            b'/' | b' ' | b'"' | b'\'' | b')' | b',' | b':' | b'\n' | b'\r'
                        ))
                {
                    out.push('~');
                    summary.home_paths += 1;
                    i = user_end;
                    continue;
                }
            }
        }

        let ch = input[i..].chars().next().unwrap_or('\0');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Redacts high-confidence API tokens, JWTs, and `Bearer <token>` headers.
fn redact_tokens(input: &str, summary: &mut RedactionSummary) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < bytes.len() {
        let rest = &input[i..];

        if rest.len() > 20
            && rest[..7].eq_ignore_ascii_case("bearer ")
            && is_boundary_before(bytes, i)
        {
            let token_start = i + 7;
            let mut token_end = token_start;
            while token_end < bytes.len() && is_token_char(bytes[token_end]) {
                token_end += 1;
            }
            if token_end - token_start >= 16 {
                out.push_str(&input[i..token_start]);
                out.push_str(REDACTED_TOKEN);
                summary.tokens += 1;
                i = token_end;
                continue;
            }
        }

        if is_boundary_before(bytes, i) {
            let mut matched_end = None;
            for &(prefix, min_len) in TOKEN_PREFIXES {
                if rest.starts_with(prefix) {
                    let mut end = i + prefix.len();
                    while end < bytes.len() && is_token_char(bytes[end]) {
                        end += 1;
                    }
                    let token = &input[i..end];
                    let valid_jwt = prefix != "eyJ" || token.matches('.').count() == 2;
                    if token.len() >= min_len && valid_jwt {
                        matched_end = Some(end);
                        break;
                    }
                }
            }
            if let Some(end) = matched_end {
                out.push_str(REDACTED_TOKEN);
                summary.tokens += 1;
                i = end;
                continue;
            }
        }

        let ch = input[i..].chars().next().unwrap_or('\0');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Redacts e-mail addresses (used in [`RedactionPolicy::Strict`]).
fn redact_emails(input: &str, summary: &mut RedactionSummary) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < bytes.len() {
        if is_email_local_char(bytes[i]) && is_boundary_before(bytes, i) {
            let mut at = i;
            while at < bytes.len() && is_email_local_char(bytes[at]) {
                at += 1;
            }
            if at > i && at < bytes.len() && bytes[at] == b'@' {
                let domain_start = at + 1;
                let mut domain_end = domain_start;
                while domain_end < bytes.len() && is_email_domain_char(bytes[domain_end]) {
                    domain_end += 1;
                }
                let domain = &input[domain_start..domain_end];
                let trimmed_domain = domain.trim_end_matches('.');
                let actual_end = domain_start + trimmed_domain.len();
                if let Some((_, tld)) = trimmed_domain.rsplit_once('.')
                    && trimmed_domain.len() >= 4
                    && tld.len() >= 2
                    && tld.bytes().all(|b| b.is_ascii_alphabetic())
                    && !trimmed_domain.starts_with('.')
                    && !trimmed_domain.contains("..")
                {
                    out.push_str(REDACTED_EMAIL);
                    summary.emails += 1;
                    i = actual_end;
                    continue;
                }
            }
        }
        let ch = input[i..].chars().next().unwrap_or('\0');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn parse_ipv4_at(bytes: &[u8], start: usize) -> Option<(usize, [u8; 4])> {
    let mut idx = start;
    let mut octets = [0u8; 4];
    for (part, slot) in octets.iter_mut().enumerate() {
        if part > 0 {
            if idx >= bytes.len() || bytes[idx] != b'.' {
                return None;
            }
            idx += 1;
        }
        let digit_start = idx;
        let mut value: u16 = 0;
        while idx < bytes.len() && bytes[idx].is_ascii_digit() {
            value = value * 10 + u16::from(bytes[idx] - b'0');
            if value > 255 {
                return None;
            }
            idx += 1;
        }
        let digits = idx - digit_start;
        if digits == 0 || digits > 3 {
            return None;
        }
        *slot = value as u8;
    }
    if idx < bytes.len() && (bytes[idx].is_ascii_alphanumeric() || bytes[idx] == b'.') {
        return None;
    }
    Some((idx, octets))
}

/// Redacts non-loopback IPv4 literals (used in [`RedactionPolicy::Strict`]).
///
/// Preserves `127.0.0.1` and `0.0.0.0` since they are generic local-binding examples.
fn redact_ipv4(input: &str, summary: &mut RedactionSummary) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit()
            && (i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'.'))
            && let Some((end, octets)) = parse_ipv4_at(bytes, i)
            && octets != [127, 0, 0, 1]
            && octets != [0, 0, 0, 0]
        {
            out.push_str(REDACTED_IP);
            summary.ipv4_addresses += 1;
            i = end;
            continue;
        }
        let ch = input[i..].chars().next().unwrap_or('\0');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Redacts a single text string according to `policy`.
#[must_use]
pub fn redact_text(input: &str, policy: RedactionPolicy) -> (String, RedactionSummary) {
    let mut summary = RedactionSummary::default();
    if policy == RedactionPolicy::None || input.is_empty() {
        return (input.to_owned(), summary);
    }
    let stage1 = redact_url_credentials(input, &mut summary);
    let stage2 = redact_home_paths(&stage1, &mut summary);
    let stage3 = redact_tokens(&stage2, &mut summary);
    if policy == RedactionPolicy::Strict {
        let stage4 = redact_emails(&stage3, &mut summary);
        let stage5 = redact_ipv4(&stage4, &mut summary);
        (stage5, summary)
    } else {
        (stage3, summary)
    }
}

/// Redacts a Markdown document according to `policy`.
#[must_use]
pub fn redact_markdown(markdown: &str, policy: RedactionPolicy) -> (String, RedactionSummary) {
    redact_text(markdown, policy)
}

/// Redacts a CSV cell and neutralizes leading spreadsheet formula triggers
/// (`=`, `+`, `-`, `@`, `\t`, `\r`) by prefixing a single quote.
#[must_use]
pub fn redact_csv_cell(cell: &str, policy: RedactionPolicy) -> (String, RedactionSummary) {
    let (mut text, mut summary) = redact_text(cell, policy);
    if text
        .as_bytes()
        .first()
        .is_some_and(|b| matches!(b, b'=' | b'+' | b'-' | b'@' | b'\t' | b'\r'))
    {
        text.insert(0, '\'');
        summary.csv_formulas_neutralized += 1;
    }
    (text, summary)
}

/// Redacts an entire CSV row and neutralizes formula injection in every cell.
#[must_use]
pub fn redact_csv_row(row: &[String], policy: RedactionPolicy) -> (Vec<String>, RedactionSummary) {
    let mut summary = RedactionSummary::default();
    let redacted = row
        .iter()
        .map(|cell| {
            let (value, cell_summary) = redact_csv_cell(cell, policy);
            summary.merge(cell_summary);
            value
        })
        .collect();
    (redacted, summary)
}

fn scrub_string(slot: &mut String, policy: RedactionPolicy, summary: &mut RedactionSummary) {
    if slot.is_empty() {
        return;
    }
    let (redacted, delta) = redact_text(slot, policy);
    if !delta.is_empty() {
        *slot = redacted;
        summary.merge(delta);
    }
}

/// Redacts all user-facing text fields in a slice of [`Finding`]s.
#[must_use]
pub fn redact_findings(
    findings: &[Finding],
    policy: RedactionPolicy,
) -> (Vec<Finding>, RedactionSummary) {
    let mut summary = RedactionSummary::default();
    let mut out = findings.to_vec();
    if policy == RedactionPolicy::None {
        return (out, summary);
    }
    for finding in &mut out {
        scrub_string(&mut finding.title, policy, &mut summary);
        scrub_string(&mut finding.summary, policy, &mut summary);
        scrub_string(&mut finding.rationale, policy, &mut summary);
        scrub_string(&mut finding.method, policy, &mut summary);
        for item in &mut finding.limitations {
            scrub_string(item, policy, &mut summary);
        }
        for step in &mut finding.next_steps {
            scrub_string(step, policy, &mut summary);
        }
        for path in &mut finding.paths {
            scrub_string(path, policy, &mut summary);
        }
        if let Some(suppressed) = &mut finding.suppressed {
            scrub_string(&mut suppressed.reason, policy, &mut summary);
        }
    }
    (out, summary)
}

/// Applies `policy` across the full [`RepositoryDna`] artifact (findings, commit subjects,
/// code-quality markers, build/test command tails) and records a human-readable redaction
/// notice when any sensitive values were scrubbed.
#[must_use]
pub fn redact_artifact(
    artifact: &RepositoryDna,
    policy: RedactionPolicy,
) -> (RepositoryDna, RedactionSummary) {
    let mut out = artifact.clone();
    let mut summary = RedactionSummary::default();
    if policy == RedactionPolicy::None {
        return (out, summary);
    }

    let (findings, finding_summary) = redact_findings(&out.findings, policy);
    out.findings = findings;
    summary.merge(finding_summary);

    for commit in &mut out.git.commits {
        scrub_string(&mut commit.subject, policy, &mut summary);
    }
    for item in &mut out.code_quality.markers.items {
        scrub_string(&mut item.text, policy, &mut summary);
    }
    for execution in out
        .builds
        .executions
        .iter_mut()
        .chain(out.tests.executions.iter_mut())
    {
        scrub_string(&mut execution.output_tail, policy, &mut summary);
    }

    if !summary.is_empty() {
        let note = format!(
            "Export redaction ({:?}) scrubbed {} sensitive item(s).",
            policy,
            summary.total()
        );
        if !out
            .analysis_metadata
            .privacy
            .redactions
            .iter()
            .any(|existing| existing == &note)
        {
            out.analysis_metadata.privacy.redactions.push(note);
        }
    }

    (out, summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use repodna_core::confidence::Confidence;
    use repodna_core::finding::{FindingCategory, Suppression};
    use repodna_core::model::identity::RepositoryIdentity;
    use repodna_core::model::metadata::AnalysisMetadata;
    use repodna_core::severity::Severity;

    fn sample_artifact() -> RepositoryDna {
        RepositoryDna::new(
            RepositoryIdentity {
                name: "sample".into(),
                ..RepositoryIdentity::default()
            },
            AnalysisMetadata::default(),
        )
    }

    #[test]
    fn none_policy_preserves_text_verbatim() {
        let raw = "Token ghp_1234567890abcdefghij at C:\\Users\\alice\\repo";
        let (out, summary) = redact_text(raw, RedactionPolicy::None);
        assert_eq!(out, raw);
        assert!(summary.is_empty());
    }

    #[test]
    fn redacts_windows_and_posix_home_paths() {
        let input =
            "Opened C:\\Users\\sanskar\\Projects\\RepoDNA and /home/alice/work and /Users/bob/src";
        let (out, summary) = redact_text(input, RedactionPolicy::Standard);
        assert_eq!(out, "Opened ~\\Projects\\RepoDNA and ~/work and ~/src");
        assert_eq!(summary.home_paths, 3);
    }

    #[test]
    fn redacts_url_credentials_and_preserves_host_and_path() {
        let input = concat!(
            "Clone https:",
            "//alice:s3cr3t@example.invalid/org/repo.git and ssh:",
            "//bot:tok@git.example.invalid/a/b"
        );
        let expected = concat!(
            "Clone https:",
            "//<redacted>@example.invalid/org/repo.git and ssh:",
            "//<redacted>@git.example.invalid/a/b"
        );
        let (out, summary) = redact_text(input, RedactionPolicy::Standard);
        assert_eq!(out, expected);
        assert_eq!(summary.url_credentials, 2);

        let (second, second_summary) = redact_text(&out, RedactionPolicy::Standard);
        assert_eq!(second, out);
        assert!(second_summary.is_empty());
    }

    #[test]
    fn redacts_known_tokens_jwts_and_bearer_headers() {
        let jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.abc123def456ghi789";
        let input = format!(
            "ghp_abcdefghijklmnopqrstuvwxyz123456 AKIAIOSFODNN7EXAMPLE Bearer supersecrettokenvalue1234 {jwt}"
        );
        let (out, summary) = redact_text(&input, RedactionPolicy::Standard);
        assert_eq!(
            out,
            format!("{REDACTED_TOKEN} {REDACTED_TOKEN} Bearer {REDACTED_TOKEN} {REDACTED_TOKEN}")
        );
        assert_eq!(summary.tokens, 4);
    }

    #[test]
    fn does_not_falsely_redact_normal_identifiers_or_short_prefixes() {
        let input = "fn github_pat_parser() { let x = \"AKIA\"; let y = \"eyJshort\"; }";
        let (out, summary) = redact_text(input, RedactionPolicy::Standard);
        assert_eq!(out, input);
        assert!(summary.is_empty());
    }

    #[test]
    fn strict_mode_redacts_emails_and_non_loopback_ipv4() {
        let input =
            "Contact dev@example.invalid at 10.24.5.99 (local 127.0.0.1 and version 1.6.3.0.1)";
        let (standard, std_summary) = redact_text(input, RedactionPolicy::Standard);
        assert_eq!(standard, input);
        assert!(std_summary.is_empty());

        let (strict, strict_summary) = redact_text(input, RedactionPolicy::Strict);
        assert_eq!(
            strict,
            format!(
                "Contact {REDACTED_EMAIL} at {REDACTED_IP} (local 127.0.0.1 and version 1.6.3.0.1)"
            )
        );
        assert_eq!(strict_summary.emails, 1);
        assert_eq!(strict_summary.ipv4_addresses, 1);
    }

    #[test]
    fn csv_cells_neutralize_formula_injection_and_redact_secrets() {
        let row = vec![
            "=CMD|'/C calc'!A0".to_owned(),
            "+1+1".to_owned(),
            "safe text".to_owned(),
            "@SUM(A1:A2) ghp_abcdefghijklmnopqrstuvwxyz123456".to_owned(),
        ];
        let (redacted, summary) = redact_csv_row(&row, RedactionPolicy::Standard);
        assert_eq!(redacted[0], "'=CMD|'/C calc'!A0");
        assert_eq!(redacted[1], "'+1+1");
        assert_eq!(redacted[2], "safe text");
        assert_eq!(redacted[3], format!("'@SUM(A1:A2) {REDACTED_TOKEN}"));
        assert_eq!(summary.csv_formulas_neutralized, 3);
        assert_eq!(summary.tokens, 1);
    }

    #[test]
    fn redacts_findings_and_records_artifact_redaction_notice() {
        let mut artifact = sample_artifact();
        let mut finding = Finding::new(
            "security.token",
            "src/config.rs",
            FindingCategory::Security,
            Severity::Warning,
            Confidence::High,
            "Token near C:\\Users\\dev\\repo",
        );
        finding.summary = concat!("Found https:", "//user:pw@internal.invalid/api").into();
        finding.suppressed = Some(Suppression {
            reason: "Reviewed by sec@internal.invalid".into(),
            source: "repodna.toml".into(),
        });
        artifact.findings.push(finding);

        let (redacted, summary) = redact_artifact(&artifact, RedactionPolicy::Strict);
        assert_eq!(redacted.findings[0].title, "Token near ~\\repo");
        assert_eq!(
            redacted.findings[0].summary,
            concat!("Found https:", "//<redacted>@internal.invalid/api")
        );
        assert_eq!(
            redacted.findings[0].suppressed.as_ref().unwrap().reason,
            format!("Reviewed by {REDACTED_EMAIL}")
        );
        assert_eq!(summary.home_paths, 1);
        assert_eq!(summary.url_credentials, 1);
        assert_eq!(summary.emails, 1);
        assert!(
            redacted
                .analysis_metadata
                .privacy
                .redactions
                .iter()
                .any(|note| note.contains("scrubbed 3 sensitive item(s)"))
        );
    }
}
