//! Go modules: `go.mod`, `go.work`, and `go.sum`.

use std::collections::BTreeMap;

use repodna_core::model::dependencies::{DependencyScope, GoChecksumRecord, ManifestKind};

use crate::model::{
    DeclaredDependency, EcosystemProvider, FileMatch, ParsedLockfile, ParsedManifest, file_name,
};

/// Go provider.
pub struct Go;

/// Iterates the logical directive lines of a `go.mod`/`go.work` file, expanding
/// parenthesized blocks into `(directive, entry)` pairs.
fn directives(content: &str) -> Vec<(String, String)> {
    let mut entries = Vec::new();
    let mut block: Option<String> = None;
    for raw in content.lines() {
        let line = raw.split("//").next().unwrap_or(raw).trim();
        let indirect = raw.contains("// indirect");
        if line.is_empty() {
            continue;
        }
        if let Some(directive) = &block {
            if line == ")" {
                block = None;
            } else {
                let entry = if indirect {
                    format!("{line} indirect")
                } else {
                    line.to_owned()
                };
                entries.push((directive.clone(), entry));
            }
            continue;
        }
        let (directive, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        let rest = rest.trim();
        if rest == "(" {
            block = Some(directive.to_owned());
        } else {
            let entry = if indirect {
                format!("{rest} indirect")
            } else {
                rest.to_owned()
            };
            entries.push((directive.to_owned(), entry));
        }
    }
    entries
}

const MAX_SUM_BYTES: usize = 4 * 1024 * 1024;
const MAX_SUM_LINES: usize = 16_384;
const MAX_SUM_RECORDS: usize = 4_096;

pub(crate) fn observe_sums(content: &str) -> Result<Vec<GoChecksumRecord>, &'static str> {
    if content.len() > MAX_SUM_BYTES {
        return Err("Go checksum byte budget exceeded");
    }
    type SumRows<'a> = BTreeMap<(&'a str, &'a str), (Option<&'a str>, Option<&'a str>)>;
    let mut observed = SumRows::new();
    for (index, line) in content.lines().enumerate() {
        if index == MAX_SUM_LINES {
            return Err("Go checksum line budget exceeded");
        }
        if line.trim().is_empty() {
            continue;
        }
        let mut fields = line.split_ascii_whitespace();
        let (Some(module), Some(version), Some(digest), None) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            return Err("invalid Go checksum row");
        };
        let (version, is_manifest) = version
            .strip_suffix("/go.mod")
            .map_or((version, false), |version| (version, true));
        let valid_module = !module.is_empty()
            && module.len() <= 512
            && module.split('/').all(|part| {
                !matches!(part, "" | "." | "..")
                    && part
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_.~".contains(&b))
            });
        let valid_version = version.len() <= 128
            && version.strip_prefix('v').is_some_and(|rest| {
                rest.as_bytes().first().is_some_and(u8::is_ascii_digit)
                    && rest
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b".+-".contains(&b))
            });
        if !valid_module || !valid_version {
            return Err("invalid Go module checksum identity");
        }
        // Shape only: do not decode the digest or verify external content.
        let digest = digest
            .strip_prefix("h1:")
            .filter(|value| {
                let unpadded = value.trim_end_matches('=');
                !unpadded.is_empty()
                    && value.len() <= 128
                    && value.len() - unpadded.len() <= 2
                    && unpadded
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"+/".contains(&b))
            })
            .ok_or("unsupported Go checksum row format")?;
        let key = (module, version);
        if observed.len() == MAX_SUM_RECORDS && !observed.contains_key(&key) {
            return Err("Go checksum module/version budget exceeded");
        }
        let (archive, manifest) = observed.entry(key).or_default();
        let slot = if is_manifest { manifest } else { archive };
        if slot.is_some_and(|old| old != digest) {
            return Err("conflicting Go checksum records");
        }
        *slot = Some(digest);
    }
    Ok(observed
        .into_iter()
        .map(
            |((module, version), (archive, manifest))| GoChecksumRecord {
                module: module.to_owned(),
                version: version.to_owned(),
                archive: archive.is_some(),
                manifest: manifest.is_some(),
            },
        )
        .collect())
}

impl EcosystemProvider for Go {
    fn ecosystem(&self) -> &'static str {
        "go"
    }

    fn matches(&self, path: &str) -> Option<FileMatch> {
        let kind = match file_name(path) {
            "go.mod" | "go.work" => ManifestKind::Manifest,
            "go.sum" => ManifestKind::Lockfile,
            _ => return None,
        };
        Some(FileMatch { kind })
    }

    fn parse_manifest(&self, path: &str, content: &str) -> Result<ParsedManifest, String> {
        let mut manifest = ParsedManifest::default();
        let is_work = file_name(path) == "go.work";
        if is_work {
            manifest.workspace_tool = Some("go-work".to_owned());
        }
        for (directive, entry) in directives(content) {
            let mut fields = entry.split_whitespace();
            match directive.as_str() {
                "module" => {
                    manifest.package_name = fields.next().map(|m| m.trim_matches('"').to_owned())
                }
                "go" => {
                    if let Some(version) = fields.next() {
                        manifest
                            .requirements
                            .push(("Go".to_owned(), version.to_owned()));
                    }
                }
                "toolchain" => {
                    if let Some(version) = fields.next() {
                        manifest.requirements.push((
                            "Go toolchain".to_owned(),
                            version.trim_start_matches("go").to_owned(),
                        ));
                    }
                }
                "require" if !entry.ends_with(" indirect") => {
                    if let (Some(module), Some(version)) = (fields.next(), fields.next()) {
                        manifest.dependencies.push(DeclaredDependency::registry(
                            module,
                            Some(version.to_owned()),
                            DependencyScope::Runtime,
                        ));
                    }
                }
                "use" if is_work => {
                    if let Some(member) = fields.next() {
                        manifest
                            .workspace_members
                            .push(member.trim_start_matches("./").to_owned());
                    }
                }
                _ => {}
            }
        }
        if manifest.package_name.is_none() && !is_work {
            return Err("go.mod has no module directive".to_owned());
        }
        Ok(manifest)
    }

    fn parse_lockfile(&self, _path: &str, content: &str) -> Result<ParsedLockfile, String> {
        // The report publishes these as checksum observations, never pins.
        observe_sums(content).map_err(str::to_owned)?;
        Ok(ParsedLockfile::default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_go_mod() {
        let manifest = Go
            .parse_manifest(
                "go.mod",
                "module github.com/acme/api\n\ngo 1.22\ntoolchain go1.22.3\n\nrequire github.com/gorilla/mux v1.8.1\n\nrequire (\n\tgithub.com/lib/pq v1.10.9\n\tgolang.org/x/sys v0.20.0 // indirect\n)\n",
            )
            .unwrap();
        assert_eq!(
            manifest.package_name.as_deref(),
            Some("github.com/acme/api")
        );
        let names: Vec<_> = manifest
            .dependencies
            .iter()
            .map(|d| d.name.as_str())
            .collect();
        assert_eq!(names, vec!["github.com/gorilla/mux", "github.com/lib/pq"]);
        assert!(
            manifest
                .requirements
                .contains(&("Go".into(), "1.22".into()))
        );
        assert!(Go.parse_manifest("go.mod", "go 1.22\n").is_err());
    }

    #[test]
    fn parses_go_work_and_go_sum() {
        let work = Go
            .parse_manifest("go.work", "go 1.22\n\nuse (\n\t./api\n\t./worker\n)\n")
            .unwrap();
        assert_eq!(work.workspace_members, vec!["api", "worker"]);
        let sum = Go
            .parse_lockfile(
                "go.sum",
                "github.com/lib/pq v1.10.9 h1:abc=\ngithub.com/lib/pq v1.10.9/go.mod h1:def=\n",
            )
            .unwrap();
        assert!(sum.packages.is_empty());
    }

    #[test]
    fn go_sum_record_kinds_are_distinct_and_invalid_rows_withhold_evidence() {
        let observed = observe_sums(concat!(
            "example.org/a v1.0.0/go.mod h1:abc=\n",
            "example.org/a v1.0.0/go.mod h1:abc=\n",
            "example.org/a v2.0.0 h1:def=\n",
            "example.org/a v2.0.0/go.mod h1:ghi=\n",
        ))
        .unwrap();
        assert_eq!(observed.len(), 2);
        assert!(!observed[0].archive && observed[0].manifest);
        assert!(observed[1].archive && observed[1].manifest);
        assert!(!format!("{observed:?}").contains("abc="));
        assert!(
            observe_sums("example.org/a v1.0.0 h1:abc=\nexample.org/a v1.0.0 h1:def=\n").is_err()
        );
        assert!(observe_sums("example.org/a v1.0.0 h1:abc=\ninvalid\n").is_err());
        assert!(observe_sums("example.org/a v1.0.0 h2:abc=\n").is_err());
    }
}
