//! Scoped, local-only package-lock v2/v3 placement observations.
use std::collections::{BTreeMap, BTreeSet};

use repodna_core::model::dependencies::DependencyScope;
pub use repodna_core::model::dependencies::{NpmLockEdge, NpmLockPlacement as Placement};
use serde_json::Value;

const MAX_INPUT: usize = 4 * 1024 * 1024;
const MAX_NODES: usize = 4096;
const MAX_EDGES: usize = 8192;
const MAX_COMPONENTS: usize = 64;

fn atom(s: &str) -> bool {
    !matches!(s, "" | "." | "..")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"@._-".contains(&b))
}

fn location(s: &str) -> bool {
    s.is_empty()
        || (s.len() <= 1024 && s.split('/').count() <= MAX_COMPONENTS && s.split('/').all(atom))
}

pub(crate) fn name(s: &str) -> bool {
    if s.len() > 214 {
        return false;
    }
    if let Some(scoped) = s.strip_prefix('@') {
        scoped.split_once('/').is_some_and(|(scope, package)| {
            atom(scope) && atom(package) && !scope.contains('@') && !package.contains('@')
        })
    } else {
        atom(s) && !s.contains('@')
    }
}

fn nearest(locations: &BTreeMap<&str, bool>, from: &str, name: &str) -> Placement {
    let mut ancestor = from;
    loop {
        // Node does not search node_modules/node_modules when ascending.
        if ancestor.rsplit('/').next() != Some("node_modules") {
            let candidate = if ancestor.is_empty() {
                format!("node_modules/{name}")
            } else {
                format!("{ancestor}/node_modules/{name}")
            };
            if let Some(link) = locations.get(candidate.as_str()) {
                // A declaration referring to the package's own lock location
                // cannot be substantiated by that same row. Self-reference may
                // be handled through package exports; the lock does not record
                // the conditions required to prove it. Do not fall back to a
                // more distant location and report a different unproved edge.
                if candidate == from {
                    return Placement::Unobserved;
                }
                return if *link {
                    Placement::LinkedUnknown(candidate)
                } else {
                    Placement::Observed(candidate)
                };
            }
        }
        if ancestor.is_empty() {
            return Placement::Unobserved;
        }
        ancestor = ancestor.rsplit_once('/').map_or("", |(parent, _)| parent);
    }
}

/// Observe local lockfile placements, never requirements satisfaction or runtime resolution.
pub fn observe_npm_lock_edges(content: &str) -> Result<Vec<NpmLockEdge>, &'static str> {
    if content.len() > MAX_INPUT {
        return Err("npm lockfile byte budget exceeded");
    }
    // Check valid JSON and reject duplicate decoded keys before deriving any evidence.
    let value: Value = serde_json::from_str(content).map_err(|_| "malformed npm lockfile")?;
    reject_duplicate_keys(content)?;
    if !matches!(
        value.get("lockfileVersion").and_then(Value::as_u64),
        Some(2 | 3)
    ) {
        return Err("npm placement evidence requires package-lock v2 or v3");
    }
    let packages = value
        .get("packages")
        .and_then(Value::as_object)
        .ok_or("missing package-lock packages mapping")?;
    if !packages.contains_key("") || packages.len() > MAX_NODES {
        return Err("missing npm root or package location budget exceeded");
    }
    let mut locations = BTreeMap::new();
    for (path, row) in packages {
        if !location(path) || !row.is_object() {
            return Err("invalid npm package location or row");
        }
        let link = match row.get("link") {
            Some(value) => value.as_bool().ok_or("invalid npm link flag")?,
            None => false,
        };
        locations.insert(path.as_str(), link);
    }
    let mut edges = Vec::new();
    for (from, row) in packages {
        let mut mentions = BTreeMap::<&str, Vec<DependencyScope>>::new();
        for (key, scope) in [
            ("dependencies", DependencyScope::Runtime),
            ("devDependencies", DependencyScope::Development),
            ("optionalDependencies", DependencyScope::Optional),
            ("peerDependencies", DependencyScope::Peer),
        ] {
            let Some(entries) = row.get(key) else {
                continue;
            };
            for (dependency, request) in entries
                .as_object()
                .ok_or("invalid npm dependency mapping")?
            {
                if !name(dependency) || request.as_str().is_none_or(str::is_empty) {
                    return Err("invalid npm dependency reference");
                }
                if edges.len() == MAX_EDGES {
                    return Err("npm edge observation budget exceeded");
                }
                edges.push(NpmLockEdge {
                    from: from.clone(),
                    name: dependency.clone(),
                    scope,
                    placement: Placement::Unobserved,
                });
                mentions.entry(dependency).or_default().push(scope);
            }
        }
        for edge in edges.iter_mut().rev().take_while(|edge| edge.from == *from) {
            edge.placement = if edge.scope == DependencyScope::Peer {
                Placement::PeerNotEvaluated
            } else if mentions[edge.name.as_str()]
                .iter()
                .filter(|scope| **scope != DependencyScope::Peer)
                .count()
                > 1
            {
                Placement::ConflictingScopes
            } else if locations[from.as_str()] {
                Placement::LinkedUnknown(from.clone())
            } else {
                nearest(&locations, from, &edge.name)
            };
        }
    }
    Ok(edges)
}

// JSON syntax has already been validated. This bounded lexical pass examines decoded
// object keys without serializing or reporting values, including escaped duplicate keys.
pub(crate) fn reject_duplicate_keys(content: &str) -> Result<(), &'static str> {
    enum Frame {
        Object(BTreeSet<String>),
        Array,
    }
    let mut frames = Vec::new();
    let mut bytes = content.as_bytes().iter().copied().enumerate().peekable();
    while let Some((start, byte)) = bytes.next() {
        match byte {
            b'{' => frames.push(Frame::Object(BTreeSet::new())),
            b'[' => frames.push(Frame::Array),
            b'}' | b']' => {
                frames.pop();
            }
            b'"' => {
                let end = loop {
                    match bytes.next() {
                        Some((end, b'"')) => break end + 1,
                        Some((_, b'\\')) => {
                            bytes.next();
                        }
                        Some(_) => {}
                        None => return Err("invalid npm lockfile string"),
                    }
                };
                while bytes
                    .peek()
                    .is_some_and(|(_, byte)| byte.is_ascii_whitespace())
                {
                    bytes.next();
                }
                if matches!(bytes.peek(), Some((_, b':')))
                    && let Some(Frame::Object(keys)) = frames.last_mut()
                {
                    let key = serde_json::from_str::<String>(&content[start..end])
                        .map_err(|_| "invalid npm lockfile key")?;
                    if !keys.insert(key) {
                        return Err("duplicate npm lockfile object key");
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguishes_nested_hoisted_linked_and_optional_placements() {
        let lock = r#"{"lockfileVersion":3,"packages":{
            "":{"dependencies":{"app":"file:private","peerish":"^1"}},
            "node_modules/app":{"dependencies":{"nested":"^1","hoisted":"^2","multi":"^1"},
              "optionalDependencies":{"missing":"*","multi":"*"},"peerDependencies":{"peerish":"*"}},
            "node_modules/app/node_modules/nested":{"version":"1.2.3"},
            "node_modules/hoisted":{"version":"2.0.0","resolved":"https://private.invalid"},
            "node_modules/peerish":{"link":true,"resolved":"private-target"}
        }}"#;
        let edges = observe_npm_lock_edges(lock).unwrap();
        let app = |name: &str, scope: DependencyScope| {
            edges
                .iter()
                .find(|e| e.from == "node_modules/app" && e.name == name && e.scope == scope)
                .unwrap()
        };
        assert_eq!(
            app("nested", DependencyScope::Runtime).placement,
            Placement::Observed("node_modules/app/node_modules/nested".into())
        );
        assert_eq!(
            app("hoisted", DependencyScope::Runtime).placement,
            Placement::Observed("node_modules/hoisted".into())
        );
        assert_eq!(
            app("missing", DependencyScope::Optional).placement,
            Placement::Unobserved
        );
        assert_eq!(
            app("multi", DependencyScope::Optional).placement,
            Placement::ConflictingScopes
        );
        assert_eq!(
            app("peerish", DependencyScope::Peer).placement,
            Placement::PeerNotEvaluated
        );
        assert!(edges.iter().any(|e| e.from.is_empty()
            && e.name == "peerish"
            && e.placement == Placement::LinkedUnknown("node_modules/peerish".into())));
        assert!(!format!("{edges:?}").contains("private"));
    }

    #[test]
    fn own_lock_location_is_not_evidence_of_a_dependency_placement() {
        let lock = r#"{"lockfileVersion":3,"packages":{
            "":{},
            "node_modules/self":{"version":"1.0.0"},
            "node_modules/parent":{"version":"2.0.0"},
            "node_modules/parent/node_modules/self":{
                "version":"3.0.0","dependencies":{"self":"^1","parent":"^2"}
            }
        }}"#;
        let edges = observe_npm_lock_edges(lock).unwrap();
        let from = "node_modules/parent/node_modules/self";
        let placement = |name| {
            &edges
                .iter()
                .find(|e| e.from == from && e.name == name)
                .unwrap()
                .placement
        };
        assert_eq!(placement("self"), &Placement::Unobserved);
        assert_eq!(
            placement("parent"),
            &Placement::Observed("node_modules/parent".into())
        );
    }

    #[test]
    fn rejects_duplicate_or_unsupported_or_malformed_evidence() {
        for lock in [
            r#"{"lockfileVersion":1,"packages":{"":{}}}"#,
            r#"{"lockfileVersion":3,"packages":{"":{},"":{}}}"#,
            r#"{"lockfileVersion":3,"packages":{"":{"dependencies":{"a":"x","\u0061":"y"}}}}"#,
            r#"{"lockfileVersion":3,"packages":{"":{"dependencies":{"a":false}}}}"#,
        ] {
            assert!(observe_npm_lock_edges(lock).is_err(), "{lock}");
        }
    }
}
