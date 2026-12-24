//! Positive same-sibling manifest/lock declaration agreement, not package placement.
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

const MAX_BYTES: usize = 2 * 1024 * 1024;
const MAX_ROWS: usize = 2048;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Agreement {
    SameRecordedRequest,
    DifferentRecordedRequest,
    NotRecordedInLockRoot,
    OnlyRecordedInLockRoot,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Coverage {
    Unavailable,
    AmbiguousLockInputs,
    LimitExceeded,
    Recorded(Vec<Row>),
}

#[derive(Debug, PartialEq, Eq)]
pub struct Row {
    pub dependency: String,
    pub scope: &'static str,
    pub outcome: Agreement,
}

/// Call only for one observed package.json and locks in its exact same directory.
/// A missing input is an availability result, not a dependency conclusion.
pub(crate) fn reconcile_npm_siblings(
    manifest: Option<&str>,
    package_lock: Option<&str>,
    shrinkwrap: Option<&str>,
) -> Coverage {
    let lock = match (package_lock, shrinkwrap) {
        (Some(_), Some(_)) => return Coverage::AmbiguousLockInputs,
        (Some(lock), None) | (None, Some(lock)) => lock,
        (None, None) => return Coverage::Unavailable,
    };
    let Some(manifest) = manifest else {
        return Coverage::Unavailable;
    };
    if manifest.len() > MAX_BYTES || lock.len() > MAX_BYTES {
        return Coverage::LimitExceeded;
    }
    let Ok(manifest_value) = serde_json::from_str::<Value>(manifest) else {
        return Coverage::Unavailable;
    };
    let Ok(lock_value) = serde_json::from_str::<Value>(lock) else {
        return Coverage::Unavailable;
    };
    if super::npm_lock_edges::reject_duplicate_keys(manifest).is_err()
        || super::npm_lock_edges::reject_duplicate_keys(lock).is_err()
    {
        return Coverage::Unavailable;
    }
    if !matches!(
        lock_value.get("lockfileVersion").and_then(Value::as_u64),
        Some(2 | 3)
    ) {
        return Coverage::Unavailable;
    }
    let Some(root) = lock_value
        .get("packages")
        .and_then(|p| p.get(""))
        .filter(|root| root.is_object())
    else {
        return Coverage::Unavailable;
    };
    for field in ["name", "version"] {
        let Some(value) = manifest_value
            .get(field)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            return Coverage::Unavailable;
        };
        if root.get(field).and_then(Value::as_str) != Some(value) {
            return Coverage::Unavailable;
        }
    }
    let mut rows = Vec::new();
    for (field, scope) in [
        ("dependencies", "runtime"),
        ("devDependencies", "development"),
        ("optionalDependencies", "optional"),
        ("peerDependencies", "peer"),
    ] {
        let map = |v: &Value| -> Option<BTreeMap<String, String>> {
            let Some(value) = v.get(field) else {
                return Some(BTreeMap::new());
            };
            let entries = value.as_object()?;
            if entries.len() > MAX_ROWS {
                return None;
            }
            entries
                .iter()
                .map(|(key, value)| {
                    let literal = value.as_str()?;
                    if !super::npm_lock_edges::name(key) || literal.len() > 1024 {
                        return None;
                    }
                    Some((key.clone(), literal.to_owned()))
                })
                .collect()
        };
        let (Some(declared), Some(recorded)) = (map(&manifest_value), map(root)) else {
            return Coverage::Unavailable;
        };
        let names: BTreeSet<_> = declared.keys().chain(recorded.keys()).collect();
        if rows.len().saturating_add(names.len()) > MAX_ROWS {
            return Coverage::LimitExceeded;
        }
        for dependency in names {
            let outcome = match (declared.get(dependency), recorded.get(dependency)) {
                (Some(left), Some(right)) if left == right => Agreement::SameRecordedRequest,
                (Some(_), Some(_)) => Agreement::DifferentRecordedRequest,
                (Some(_), None) => Agreement::NotRecordedInLockRoot,
                (None, Some(_)) => Agreement::OnlyRecordedInLockRoot,
                (None, None) => unreachable!("names came from one of the two maps"),
            };
            rows.push(Row {
                dependency: dependency.to_owned(),
                scope,
                outcome,
            });
        }
    }
    Coverage::Recorded(rows)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn compares_literal_requests_without_reporting_literals_or_installed_versions() {
        let manifest =
            r#"{"name":"app","version":"1","dependencies":{"a":"^1","b":"^2","c":"hidden"}}"#;
        let lock = r#"{"lockfileVersion":3,"packages":{"":{"name":"app","version":"1","dependencies":{"a":"^1","b":"^3","d":"lock-only-private"}}}}"#;
        let Coverage::Recorded(rows) = reconcile_npm_siblings(Some(manifest), Some(lock), None)
        else {
            panic!("recorded local siblings");
        };
        assert_eq!(
            rows.iter().map(|row| row.outcome).collect::<Vec<_>>(),
            [
                Agreement::SameRecordedRequest,
                Agreement::DifferentRecordedRequest,
                Agreement::NotRecordedInLockRoot,
                Agreement::OnlyRecordedInLockRoot
            ]
        );
        assert!(!format!("{rows:?}").contains("hidden"));
        assert!(!format!("{rows:?}").contains("lock-only-private"));
        assert_eq!(
            reconcile_npm_siblings(Some(manifest), None, None),
            Coverage::Unavailable
        );
        assert_eq!(
            reconcile_npm_siblings(Some(manifest), Some(lock), Some(lock)),
            Coverage::AmbiguousLockInputs
        );
    }
}
/// Transient output uses only positively retained same-scan files. It cannot
/// rule out an ignored competing lock or alternate package-manager authority.
#[derive(Debug, PartialEq, Eq)]
pub struct ObservedPair {
    pub manifest: String,
    pub observed_lock: Option<String>,
    pub competing_coverage: CompetingCoverage,
    pub coverage: Coverage,
}

#[derive(Debug, PartialEq, Eq)]
pub enum CompetingCoverage {
    UnknownOutsideObservedInputs,
    MultipleLocksObserved,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ObservedPairs {
    Unavailable,
    LimitExceeded,
    Recorded(Vec<ObservedPair>),
}

pub fn observe_same_scan_npm_pairs(contents: &BTreeMap<String, String>) -> ObservedPairs {
    const MAX_PAIRS: usize = 128;
    const MAX_REPORT_ROWS: usize = 4096;
    const MAX_TOTAL_INPUT: usize = 16 * 1024 * 1024;
    let mut report = Vec::new();
    let mut total_input_bytes = 0usize;
    let mut total_rows = 0usize;
    for (manifest, manifest_content) in contents {
        let stem = if manifest == "package.json" {
            ""
        } else if let Some(stem) = manifest.strip_suffix("/package.json") {
            stem
        } else {
            continue;
        };
        if manifest.len() > 1024
            || manifest.starts_with('/')
            || manifest.contains(['\\', ':'])
            || manifest.chars().any(char::is_control)
            || manifest
                .split('/')
                .any(|part| matches!(part, "" | "." | ".."))
        {
            continue;
        }
        let lock = |name: &str| {
            if stem.is_empty() {
                return contents.get_key_value(name);
            }
            contents.get_key_value(&format!("{stem}/{name}"))
        };
        let package = lock("package-lock.json");
        let shrinkwrap = lock("npm-shrinkwrap.json");
        if package.is_none() && shrinkwrap.is_none() {
            continue; // This is not a finding about a missing lock.
        }
        if report.len() == MAX_PAIRS {
            return ObservedPairs::LimitExceeded;
        }
        total_input_bytes = total_input_bytes
            .saturating_add(manifest_content.len())
            .saturating_add(package.map_or(0, |(_, content)| content.len()))
            .saturating_add(shrinkwrap.map_or(0, |(_, content)| content.len()));
        if total_input_bytes > MAX_TOTAL_INPUT {
            return ObservedPairs::LimitExceeded;
        }
        let conflicting = package.is_some() && shrinkwrap.is_some();
        let coverage = reconcile_npm_siblings(
            Some(manifest_content),
            package.map(|(_, r)| r.as_str()),
            shrinkwrap.map(|(_, r)| r.as_str()),
        );
        if let Coverage::Recorded(rows) = &coverage {
            total_rows += rows.len();
        }
        if total_rows > MAX_REPORT_ROWS {
            return ObservedPairs::LimitExceeded;
        }
        report.push(ObservedPair {
            manifest: manifest.to_owned(),
            observed_lock: if conflicting {
                None
            } else {
                package.or(shrinkwrap).map(|(path, _)| path.to_owned())
            },
            competing_coverage: if conflicting {
                CompetingCoverage::MultipleLocksObserved
            } else {
                CompetingCoverage::UnknownOutsideObservedInputs
            },
            coverage,
        });
    }
    if report.is_empty() {
        ObservedPairs::Unavailable
    } else {
        ObservedPairs::Recorded(report)
    }
}

#[cfg(test)]
mod captured_pair_tests {
    use super::*;

    #[test]
    fn checks_only_the_exact_observed_sibling_and_does_not_assert_competing_absence() {
        let manifest = r#"{"name":"app","version":"1","dependencies":{"a":"^1"}}"#;
        let lock = r#"{"lockfileVersion":3,"packages":{"":{"name":"app","version":"1","dependencies":{"a":"^1"}}}}"#;
        let mut scan = BTreeMap::from([
            ("root/a/package.json".into(), manifest.into()),
            ("root/package-lock.json".into(), lock.into()),
        ]);
        assert_eq!(
            observe_same_scan_npm_pairs(&scan),
            ObservedPairs::Unavailable
        );
        scan.insert("root/a/package-lock.json".into(), lock.into());
        let ObservedPairs::Recorded(rows) = observe_same_scan_npm_pairs(&scan) else {
            panic!("sibling capture");
        };
        assert_eq!(
            rows[0].competing_coverage,
            CompetingCoverage::UnknownOutsideObservedInputs
        );
        assert_eq!(
            rows[0].observed_lock.as_deref(),
            Some("root/a/package-lock.json")
        );
        scan.insert("root/a/npm-shrinkwrap.json".into(), lock.into());
        let ObservedPairs::Recorded(rows) = observe_same_scan_npm_pairs(&scan) else {
            panic!("ambiguous capture");
        };
        assert_eq!(
            rows[0].competing_coverage,
            CompetingCoverage::MultipleLocksObserved
        );
        assert_eq!(rows[0].coverage, Coverage::AmbiguousLockInputs);
    }
}
