//! Rust / Cargo: `Cargo.toml` and `Cargo.lock`.

use repodna_core::model::dependencies::{DependencyScope, ManifestKind};
use repodna_core::model::structure::EntrypointKind;

use crate::model::{
    DeclaredDependency, EcosystemProvider, FileMatch, ParsedLockfile, ParsedManifest, file_name,
};

/// Cargo provider.
pub struct Cargo;

fn as_str(value: Option<&toml::Value>) -> Option<String> {
    value.and_then(toml::Value::as_str).map(str::to_owned)
}

fn cargo_lock_text<'a>(row: &'a toml::Table, field: &str) -> Option<&'a str> {
    row.get(field)
        .and_then(toml::Value::as_str)
        .filter(|value| {
            !value.is_empty()
                && !value
                    .chars()
                    .any(|ch| ch.is_whitespace() || ch.is_control())
        })
}

fn direct_cargo_path(table: &toml::Table) -> Option<String> {
    let path = table.get("path")?.as_str()?;
    if path.is_empty()
        || path.len() > 1024
        || path.starts_with('/')
        || path.contains(['\\', ':', '*', '?', '[', ']', '{', '}'])
        || path.chars().any(char::is_control)
        || path
            .strip_suffix('/')
            .unwrap_or(path)
            .split('/')
            .any(str::is_empty)
    {
        return None;
    }
    Some(path.to_owned())
}

fn dependency(name: &str, value: &toml::Value, scope: DependencyScope) -> DeclaredDependency {
    match value {
        toml::Value::String(requirement) => {
            DeclaredDependency::registry(name, Some(requirement.clone()), scope)
        }
        toml::Value::Table(table) => {
            let package = as_str(table.get("package")).unwrap_or_else(|| name.to_owned());
            let optional = table
                .get("optional")
                .and_then(toml::Value::as_bool)
                .unwrap_or(false);
            let scope = if optional && scope == DependencyScope::Runtime {
                DependencyScope::Optional
            } else {
                scope
            };
            let requirement = as_str(table.get("version"));
            let source = if table.contains_key("path") {
                "path"
            } else if table.contains_key("git") {
                "git"
            } else if table.get("workspace").and_then(toml::Value::as_bool) == Some(true) {
                // `{ workspace = true }` inherits the entry from `[workspace.dependencies]`,
                // which may be a registry package or a path within the repository.
                "inherited"
            } else {
                "registry"
            };
            let mut dependency =
                DeclaredDependency::registry(package, requirement, scope).with_source(source);
            if source == "path" {
                dependency.direct_cargo_path = direct_cargo_path(table);
            }
            dependency
        }
        _ => DeclaredDependency::registry(name, None, scope),
    }
}

fn collect(table: &toml::Table, manifest: &mut ParsedManifest) {
    let sections = [
        ("dependencies", DependencyScope::Runtime),
        ("dev-dependencies", DependencyScope::Development),
        ("build-dependencies", DependencyScope::Build),
    ];
    for (section, scope) in sections {
        if let Some(entries) = table.get(section).and_then(toml::Value::as_table) {
            for (name, value) in entries {
                manifest.dependencies.push(dependency(name, value, scope));
            }
        }
    }
}

impl EcosystemProvider for Cargo {
    fn ecosystem(&self) -> &'static str {
        "cargo"
    }

    fn matches(&self, path: &str) -> Option<FileMatch> {
        match file_name(path) {
            "Cargo.toml" => Some(FileMatch {
                kind: ManifestKind::Manifest,
            }),
            "Cargo.lock" => Some(FileMatch {
                kind: ManifestKind::Lockfile,
            }),
            _ => None,
        }
    }

    fn parse_manifest(&self, _path: &str, content: &str) -> Result<ParsedManifest, String> {
        let table: toml::Table = content
            .parse()
            .map_err(|error: toml::de::Error| error.to_string())?;
        let mut manifest = ParsedManifest::default();
        if let Some(package) = table.get("package").and_then(toml::Value::as_table) {
            manifest.package_name = as_str(package.get("name"));
            manifest.workspace_root = as_str(package.get("workspace"));
            manifest.package_version = as_str(package.get("version"));
            manifest.description = as_str(package.get("description"));
            if let Some(rust) = as_str(package.get("rust-version")) {
                manifest.requirements.push(("Rust".to_owned(), rust));
            }
        }
        collect(&table, &mut manifest);
        if let Some(path) = table
            .get("lib")
            .and_then(|lib| lib.get("path"))
            .and_then(toml::Value::as_str)
        {
            manifest
                .entrypoints
                .push((path.to_owned(), EntrypointKind::Library));
        }
        if let Some(bins) = table.get("bin").and_then(toml::Value::as_array) {
            for bin in bins {
                if let Some(path) = bin.get("path").and_then(toml::Value::as_str) {
                    manifest
                        .entrypoints
                        .push((path.to_owned(), EntrypointKind::Binary));
                }
            }
        }
        if let Some(targets) = table.get("target").and_then(toml::Value::as_table) {
            for target in targets.values().filter_map(toml::Value::as_table) {
                collect(target, &mut manifest);
            }
        }
        if let Some(workspace) = table.get("workspace").and_then(toml::Value::as_table) {
            manifest.workspace_tool = Some("cargo-workspace".to_owned());
            manifest.cargo_workspace_excludes = match workspace.get("exclude") {
                None => Some(Vec::new()),
                Some(value) => value
                    .as_array()
                    .filter(|items| items.len() <= 4096)
                    .and_then(|items| {
                        items
                            .iter()
                            .map(|item| {
                                item.as_str()
                                    .filter(|s| {
                                        s.len() <= 1024
                                            && !s.starts_with('/')
                                            && !s.contains(['\\', ':'])
                                            && !s.split('/').any(|part| part == "..")
                                            && !s.chars().any(char::is_control)
                                    })
                                    .map(str::to_owned)
                            })
                            .collect::<Option<Vec<_>>>()
                    }),
            };
            if manifest.cargo_workspace_excludes.is_none() {
                manifest.partial = true;
            }
            if let Some(members) = workspace.get("members").and_then(toml::Value::as_array) {
                manifest.workspace_members = members
                    .iter()
                    .filter_map(toml::Value::as_str)
                    .map(str::to_owned)
                    .collect();
            }
            if let Some(package) = workspace.get("package").and_then(toml::Value::as_table) {
                if let Some(rust) = as_str(package.get("rust-version")) {
                    manifest.requirements.push(("Rust".to_owned(), rust));
                }
                if manifest.description.is_none() {
                    manifest.description = as_str(package.get("description"));
                }
            }
            if let Some(entries) = workspace
                .get("dependencies")
                .and_then(toml::Value::as_table)
            {
                manifest.shared_dependencies = entries
                    .iter()
                    .map(|(name, value)| dependency(name, value, DependencyScope::Runtime))
                    .collect();
            }
        }
        Ok(manifest)
    }

    fn parse_lockfile(&self, _path: &str, content: &str) -> Result<ParsedLockfile, String> {
        let table: toml::Table = content
            .parse()
            .map_err(|error: toml::de::Error| error.to_string())?;
        let versioned = match table.get("version") {
            Some(value) if value.as_integer().is_some_and(|version| version > 0) => true,
            Some(_) => return Err("invalid Cargo lockfile format version".to_owned()),
            None => false,
        };
        // Unversioned Cargo v1 can place the root package in [root]. It was
        // not previously counted as a pinned [[package]], so retain that rule.
        let legacy_root = match table.get("root") {
            Some(value) if !versioned => {
                let root = value
                    .as_table()
                    .ok_or("invalid legacy Cargo lockfile root")?;
                if cargo_lock_text(root, "name").is_none()
                    || cargo_lock_text(root, "version").is_none()
                {
                    return Err("invalid legacy Cargo lockfile root".to_owned());
                }
                true
            }
            Some(_) => return Err("unexpected root in versioned Cargo lockfile".to_owned()),
            None => false,
        };
        let rows = match table.get("package") {
            Some(value) => value
                .as_array()
                .map(Vec::as_slice)
                .ok_or("Cargo lockfile package records are not an array")?,
            None if (versioned || legacy_root)
                && table.keys().all(|key| {
                    matches!(key.as_str(), "version" | "root")
                        || matches!(key.as_str(), "metadata" | "patch")
                            && table.get(key).is_some_and(toml::Value::is_table)
                }) =>
            {
                &[]
            }
            None => return Err("no recognizable Cargo lockfile package inventory".to_owned()),
        };
        // This is a package inventory, not a solver. Withhold the entire
        // inventory if any row cannot support its basic name/version claim.
        let mut packages = Vec::with_capacity(rows.len());
        for (index, entry) in rows.iter().enumerate() {
            let invalid = || {
                format!(
                    "invalid Cargo lockfile package record {}: expected name and version",
                    index + 1
                )
            };
            let package = entry.as_table().ok_or_else(invalid)?;
            let name = cargo_lock_text(package, "name").ok_or_else(invalid)?;
            let version = cargo_lock_text(package, "version").ok_or_else(invalid)?;
            packages.push((name.to_owned(), version.to_owned()));
        }
        Ok(ParsedLockfile { packages })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cargo_manifests() {
        let manifest = Cargo
            .parse_manifest(
                "Cargo.toml",
                r#"
[package]
name = "demo"
version = "0.3.0"
description = "A demo"
rust-version = "1.80"

[dependencies]
serde = { version = "1", features = ["derive"] }
regex = "1.10"
local = { path = "../local" }
fork = { git = "https://example.invalid/fork" }
shared = { workspace = true }
extra = { version = "2", optional = true }
renamed = { package = "real-name", version = "3" }

[dev-dependencies]
tempfile = "3"

[build-dependencies]
cc = "1"

[target.'cfg(windows)'.dependencies]
winapi = "0.3"

[[bin]]
name = "demo-cli"
path = "src/bin/cli.rs"
"#,
            )
            .unwrap();
        assert_eq!(manifest.package_name.as_deref(), Some("demo"));
        assert_eq!(manifest.requirements, vec![("Rust".into(), "1.80".into())]);
        assert_eq!(
            manifest.entrypoints,
            vec![("src/bin/cli.rs".to_owned(), EntrypointKind::Binary)]
        );
        let find = |name: &str| {
            manifest
                .dependencies
                .iter()
                .find(|d| d.name == name)
                .unwrap()
        };
        assert_eq!(find("serde").requirement.as_deref(), Some("1"));
        assert_eq!(find("local").source, "path");
        assert_eq!(find("fork").source, "git");
        assert_eq!(find("shared").source, "inherited");
        assert_eq!(find("extra").scope, DependencyScope::Optional);
        assert_eq!(find("real-name").requirement.as_deref(), Some("3"));
        assert_eq!(find("tempfile").scope, DependencyScope::Development);
        assert_eq!(find("cc").scope, DependencyScope::Build);
        assert_eq!(find("winapi").scope, DependencyScope::Runtime);
    }

    #[test]
    fn records_shared_workspace_dependencies() {
        let manifest = Cargo
            .parse_manifest(
                "Cargo.toml",
                "[workspace]\nmembers = [\"crates/*\"]\n[workspace.package]\ndescription = \"Tools\"\n[workspace.dependencies]\nserde = { version = \"1\", features = [\"derive\"] }\ncore = { path = \"crates/core\" }\nregex = \"1.10\"\n",
            )
            .unwrap();
        assert!(manifest.dependencies.is_empty());
        assert_eq!(manifest.description.as_deref(), Some("Tools"));
        let shared: Vec<(&str, Option<&str>, &str)> = manifest
            .shared_dependencies
            .iter()
            .map(|d| (d.name.as_str(), d.requirement.as_deref(), d.source.as_str()))
            .collect();
        assert_eq!(
            shared,
            vec![
                ("core", None, "path"),
                ("regex", Some("1.10"), "registry"),
                ("serde", Some("1"), "registry")
            ]
        );
    }

    #[test]
    fn fails_closed_on_cargo_lockfile_inventory_damage() {
        for invalid in [
            "",
            "version = '4'",
            "version = 0",
            "version = 4\npackages = []",
            "version = 4\npackage = {}",
            "version = 4\npackage = [1]",
            "version = 4\nmetadata = 1",
            "[[package]]\nname = ' '\nversion = '1'",
            "[[package]]\nname = 'foo'\nversion = 1",
            "[root]\nname = 'old-root'",
        ] {
            assert!(
                Cargo.parse_lockfile("Cargo.lock", invalid).is_err(),
                "{invalid:?}"
            );
        }
        for empty in [
            "version = 4",
            "version = 4\npackage = []",
            "[root]\nname = 'old-root'\nversion = '1.0.0'\n[metadata]",
        ] {
            assert!(
                Cargo
                    .parse_lockfile("Cargo.lock", empty)
                    .unwrap()
                    .packages
                    .is_empty()
            );
        }
    }

    #[test]
    fn parses_workspaces_and_lockfiles() {
        let manifest = Cargo
            .parse_manifest("Cargo.toml", "[workspace]\nmembers = [\"crates/*\"]\n")
            .unwrap();
        assert_eq!(manifest.workspace_tool.as_deref(), Some("cargo-workspace"));
        assert_eq!(manifest.workspace_members, vec!["crates/*"]);
        let lock = Cargo
            .parse_lockfile(
                "Cargo.lock",
                "version = 3\n[[package]]\nname = \"a\"\nversion = \"1.0.0\"\n[[package]]\nname = \"a\"\nversion = \"2.0.0\"\n",
            )
            .unwrap();
        assert_eq!(
            lock.packages,
            vec![("a".into(), "1.0.0".into()), ("a".into(), "2.0.0".into())]
        );
        assert!(Cargo.parse_manifest("Cargo.toml", "[package\n").is_err());
    }
}

#[cfg(test)]
mod workspace_exclusion_tests {
    use super::{Cargo, EcosystemProvider};

    #[test]
    fn parses_cargo_workspace_exclusions_without_dropping_bad_entries() {
        for (content, expected, is_partial) in [
            ("[workspace]\nmembers = [\"apps/*\"]\n", Some(vec![]), false),
            (
                "[workspace]\nexclude = [\"apps/a\", \"staging/*\"]\n",
                Some(vec!["apps/a".to_owned(), "staging/*".to_owned()]),
                false,
            ),
            ("[workspace]\nexclude = [\"apps/a\", 1]\n", None, true),
            ("[workspace]\nexclude = \"apps/a\"\n", None, true),
        ] {
            let parsed = Cargo
                .parse_manifest("Cargo.toml", content)
                .expect("valid TOML");
            assert_eq!(parsed.cargo_workspace_excludes, expected);
            assert_eq!(parsed.partial, is_partial);
        }
        let parsed = Cargo
            .parse_manifest("Cargo.toml", "[package]\nname = \"x\"\n")
            .unwrap();
        assert!(parsed.cargo_workspace_excludes.is_none());
    }
}

#[cfg(test)]
mod direct_cargo_locator_tests {
    use super::{Cargo, EcosystemProvider};

    #[test]
    fn direct_cargo_locator_retains_alias_target_without_allowing_absolute_values() {
        let parsed = Cargo
            .parse_manifest(
                "app/Cargo.toml",
                r#"
[dependencies]
shared_alias = { package = "shared", path = "../shared" }
outside = { path = "C:/elsewhere" }
inherited = { workspace = true }
"#,
            )
            .unwrap();
        let shared = parsed
            .dependencies
            .iter()
            .find(|row| row.name == "shared")
            .unwrap();
        assert_eq!(shared.direct_cargo_path.as_deref(), Some("../shared"));
        for name in ["outside", "inherited"] {
            let row = parsed
                .dependencies
                .iter()
                .find(|row| row.name == name)
                .unwrap();
            assert!(row.direct_cargo_path.is_none());
        }
    }
}
