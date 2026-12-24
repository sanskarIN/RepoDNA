//! Offline observation of Cargo.lock package rows and literal edge references.

use std::collections::BTreeMap;

use repodna_core::model::dependencies::{
    CargoLockEdge, CargoLockNode, CargoLockProvenance, CargoLockTarget,
};

const MAX_INPUT: usize = 4 * 1024 * 1024;
const MAX_NODES: usize = 4096;
const MAX_EDGES: usize = 8192;
const MAX_SOURCE: usize = 2048;

fn atom(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 128
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.+".contains(&b))
}

fn valid_source(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= MAX_SOURCE
        && !text.chars().any(|ch| ch.is_whitespace() || ch.is_control())
        && !text.contains(['(', ')'])
}

fn dependency(reference: &str) -> Option<(&str, Option<&str>, Option<&str>)> {
    if reference.len() > 258 + MAX_SOURCE + 4 {
        return None;
    }
    let (prefix, source) = if let Some((prefix, suffix)) = reference.split_once(" (") {
        let source = suffix.strip_suffix(')')?;
        if !valid_source(source) {
            return None;
        }
        (prefix, Some(source))
    } else {
        (reference, None)
    };
    let (name, version) = match prefix.split_once(' ') {
        Some((name, version)) if atom(version) => (name, Some(version)),
        Some(_) => return None,
        None if source.is_none() => (prefix, None),
        None => return None,
    };
    atom(name).then_some((name, version, source))
}

#[derive(Clone, Copy)]
enum Match {
    One(u32),
    Many,
}

fn index<K: Ord>(map: &mut BTreeMap<K, Match>, key: K, row: u32) {
    map.entry(key)
        .and_modify(|result| *result = Match::Many)
        .or_insert(Match::One(row));
}

fn string_value<'a>(item: &'a toml::Table, field: &str) -> Option<&'a str> {
    item.get(field)
        .and_then(toml::Value::as_str)
        .filter(|text| atom(text))
}

pub(crate) fn observe(content: &str) -> CargoLockProvenance {
    graph(content).unwrap_or_else(|reason| CargoLockProvenance::Unavailable {
        reason: reason.to_owned(),
    })
}

fn graph(content: &str) -> Result<CargoLockProvenance, &'static str> {
    if content.len() > MAX_INPUT {
        return Err("Cargo lockfile byte budget exceeded");
    }
    let table: toml::Table = content.parse().map_err(|_| "malformed Cargo lockfile")?;
    if table.contains_key("root") {
        return Err("legacy Cargo root-edge coverage is unavailable");
    }
    let rows = match table.get("package") {
        Some(rows) => rows
            .as_array()
            .map(Vec::as_slice)
            .ok_or("invalid package inventory")?,
        None if table
            .get("version")
            .and_then(toml::Value::as_integer)
            .is_some_and(|version| version > 0) =>
        {
            &[]
        }
        None => return Err("no recognizable package inventory"),
    };
    if rows.len() > MAX_NODES {
        return Err("Cargo package provenance row budget exceeded");
    }
    let mut by_name = BTreeMap::new();
    let mut by_version = BTreeMap::new();
    let mut by_source = BTreeMap::new();
    let mut nodes = Vec::with_capacity(rows.len());
    let mut references = Vec::with_capacity(rows.len());
    let mut edge_count = 0usize;
    for (offset, item) in rows.iter().enumerate() {
        let item = item.as_table().ok_or("invalid package row")?;
        let name = string_value(item, "name").ok_or("invalid package name")?;
        let version = string_value(item, "version").ok_or("invalid package version")?;
        let row = (offset + 1) as u32; // limited to MAX_NODES
        index(&mut by_name, name, row);
        index(&mut by_version, (name, version), row);
        if let Some(source) = item.get("source") {
            let source = source
                .as_str()
                .filter(|value| valid_source(value))
                .ok_or("invalid package source qualifier")?;
            index(&mut by_source, (name, version, source), row);
        }
        let outgoing = match item.get("dependencies") {
            Some(value) => value
                .as_array()
                .map(Vec::as_slice)
                .ok_or("invalid dependency array")?,
            None => &[],
        };
        edge_count = edge_count
            .checked_add(outgoing.len())
            .ok_or("Cargo edge budget exceeded")?;
        if edge_count > MAX_EDGES {
            return Err("Cargo edge budget exceeded");
        }
        references.push(outgoing);
        nodes.push(CargoLockNode {
            row,
            name: name.to_owned(),
            version: version.to_owned(),
        });
    }
    let mut edges = Vec::with_capacity(edge_count);
    for (node, references) in nodes.iter().zip(references) {
        for reference in references {
            let reference = reference.as_str().ok_or("invalid dependency reference")?;
            let (name, version, source) =
                dependency(reference).ok_or("invalid dependency reference")?;
            let matched = match (version, source) {
                (Some(version), Some(source)) => by_source.get(&(name, version, source)),
                (Some(version), None) => by_version.get(&(name, version)),
                (None, None) => by_name.get(name),
                (None, Some(_)) => return Err("invalid dependency reference qualifiers"),
            };
            let target = match matched {
                Some(Match::One(row)) => CargoLockTarget::Resolved { row: *row },
                Some(Match::Many) => CargoLockTarget::Ambiguous,
                None => CargoLockTarget::Unobserved,
            };
            edges.push(CargoLockEdge {
                from_row: node.row,
                name: name.to_owned(),
                version: version.map(str::to_owned),
                source_qualified: source.is_some(),
                target,
            });
        }
    }
    Ok(CargoLockProvenance::Observed {
        nodes, edges,
        note: "Literal edges between pinned lockfile packages, not manifest directness, feature activation, or registry resolution.".into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_literal_edges_and_unknown_identity_without_exposing_source() {
        let lock = r#"
version = 4
[[package]]
name = "app"
version = "1.0.0"
dependencies = ["leaf", "leaf 2.0.0", "leaf 2.0.0 (git+https://private.invalid/repo)", "missing"]
[[package]]
name = "leaf"
version = "1.0.0"
[[package]]
name = "leaf"
version = "2.0.0"
source = "git+https://private.invalid/repo"
dependencies = ["terminal"]
[[package]]
name = "leaf"
version = "2.0.0"
source = "registry+https://elsewhere.invalid"
[[package]]
name = "terminal"
version = "1.0.0"
"#;
        let report = observe(lock);
        let CargoLockProvenance::Observed { nodes, edges, .. } = &report else {
            panic!("graph missing")
        };
        assert_eq!(nodes.len(), 5);
        assert_eq!(edges.len(), 5);
        assert_eq!(edges[0].target, CargoLockTarget::Ambiguous);
        assert_eq!(edges[1].target, CargoLockTarget::Ambiguous);
        assert_eq!(edges[2].target, CargoLockTarget::Resolved { row: 3 });
        assert!(edges[2].source_qualified);
        assert_eq!(edges[3].target, CargoLockTarget::Unobserved);
        assert_eq!(edges[4].from_row, 3);
        assert_eq!(edges[4].target, CargoLockTarget::Resolved { row: 5 });
        assert!(!format!("{report:?}").contains("private.invalid"));
    }

    #[test]
    fn failed_or_over_budget_input_does_not_emit_partial_edges() {
        let mixed =
            "version=4\n[[package]]\nname='valid'\nversion='1.0.0'\ndependencies=['valid', 42]";
        assert!(matches!(
            observe(mixed),
            CargoLockProvenance::Unavailable { .. }
        ));
        assert!(matches!(
            observe(&" ".repeat(MAX_INPUT + 1)),
            CargoLockProvenance::Unavailable { .. }
        ));
        let too_many = format!(
            "version=4\n{}",
            "[[package]]\nname='valid'\nversion='1.0.0'\n".repeat(MAX_NODES + 1)
        );
        assert!(matches!(
            observe(&too_many),
            CargoLockProvenance::Unavailable { .. }
        ));
    }
}
