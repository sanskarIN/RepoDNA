//! End-to-end tests of the `repodna` binary. Each test uses its own storage directory
//! (`REPODNA_HOME`), so nothing touches the user's real configuration or data.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use repodna_testkit::{GitRepo, git_available, write_tree};
use tempfile::TempDir;

struct Env {
    home: TempDir,
    work: TempDir,
}

impl Env {
    fn new() -> Self {
        Self {
            home: TempDir::new().expect("temporary home"),
            work: TempDir::new().expect("temporary working directory"),
        }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_repodna"));
        command
            .args(args)
            .current_dir(self.work.path())
            .env("REPODNA_HOME", self.home.path())
            .env("NO_COLOR", "1")
            .env("SOURCE_DATE_EPOCH", "1790000000")
            .env_remove("COLUMNS");
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args)
            .output()
            .expect("the repodna binary runs")
    }

    fn work(&self, name: &str) -> PathBuf {
        self.work.path().join(name)
    }
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn code(output: &Output) -> i32 {
    output.status.code().unwrap_or(-1)
}

/// A small repository without Git metadata.
fn sample_repo(root: &Path, with_readme: bool) {
    write_tree(
        root,
        &[
            (
                "Cargo.toml",
                "[package]\nname = \"widget\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nserde = \"1\"\n",
            ),
            (
                "src/lib.rs",
                "//! Widgets.\n\nmod parse;\n\npub use parse::parse;\n\n/// Adds.\npub fn add(a: u32, b: u32) -> u32 {\n    if a > b { a + b } else { b + a }\n}\n",
            ),
            (
                "src/parse.rs",
                "/// Parses.\npub fn parse(text: &str) -> usize {\n    // TODO: handle errors\n    text.len()\n}\n",
            ),
            (
                "tests/add.rs",
                "#[test]\nfn adds() {\n    assert_eq!(widget::add(1, 2), 3);\n}\n",
            ),
        ],
    );
    if with_readme {
        write_tree(
            root,
            &[(
                "README.md",
                "# Widget\n\nA small widget library.\n\n## Usage\n\n```sh\ncargo test\n```\n",
            )],
        );
    }
}

fn path(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

#[test]
fn validates_remote_revision_cli_options_without_network() {
    let env = Env::new();
    let conflicts = env.run(&[
        "analyze",
        "https://github.com/org/repo",
        "--branch",
        "main",
        "--tag",
        "v1.0.0",
    ]);
    assert_eq!(code(&conflicts), 2, "{}", stderr(&conflicts));

    let invalid = env.run(&[
        "analyze",
        "https://github.com/org/repo",
        "--branch",
        "invalid..ref",
    ]);
    assert_eq!(code(&invalid), 3, "{}", stderr(&invalid));
    assert!(stderr(&invalid).contains("invalid"));

    let non_remote = env.run(&["analyze", ".", "--branch", "main"]);
    assert_eq!(code(&non_remote), 3, "{}", stderr(&non_remote));
    assert!(stderr(&non_remote).contains("remote Git URL"));
}

#[test]
fn rejects_encoded_git_hostnames_before_network_access() {
    let env = Env::new();
    for url in [
        "https://%6cocalhost/org/repo.git",
        "https://github%2ecom/org/repo.git",
        "ssh://git@%6cocalhost/org/repo.git",
    ] {
        let output = env.run(&["analyze", url]);
        assert_eq!(code(&output), 3, "{url}: {}", stderr(&output));
        assert!(
            stderr(&output).contains("percent-encoded remote hosts"),
            "{url}: {}",
            stderr(&output)
        );
    }
}

#[test]
fn malformed_remote_input_does_not_expose_credentials_in_cli_progress() {
    let env = Env::new();
    let url = concat!(
        "https://github.com/org/repo/tree/feature/runtime",
        "https://user:synthetic-secret@github.com/org/repo"
    );
    let output = env.run(&["analyze", url, "--no-store"]);
    assert_eq!(code(&output), 3, "{}", stderr(&output));
    let diagnostic = stderr(&output);
    assert!(diagnostic.contains("multiple repository URLs"));
    assert!(!diagnostic.contains("synthetic-secret"));
    assert!(!stdout(&output).contains("synthetic-secret"));
}

#[test]
fn remote_refs_cli_validates_sources_and_has_help_without_network() {
    let env = Env::new();
    let help = env.run(&["remote-refs", "--help"]);
    assert_eq!(code(&help), 0);
    assert!(stdout(&help).contains("--kind"));
    assert!(stdout(&help).contains("--search"));
    for input in [
        "/local/path",
        "https://127.0.0.1/org/repo",
        "https://github.com/org/repo/pull/1",
    ] {
        let output = env.run(&["remote-refs", input, "--json"]);
        assert_eq!(code(&output), 3, "{}", stderr(&output));
        assert!(stdout(&output).is_empty());
    }
    let long = "a".repeat(513);
    let invalid_search = env.run(&[
        "remote-refs",
        "https://github.com/org/repo",
        "--search",
        &long,
    ]);
    assert_eq!(code(&invalid_search), 3);
    assert!(stderr(&invalid_search).contains("reference search"));
    let bad = env.run(&[
        "remote-refs",
        "https://github.com/org/repo",
        "--kind",
        "commit",
    ]);
    assert_eq!(code(&bad), 2);
}

#[test]
fn analysis_view_commands_do_not_echo_invalid_remote_credentials() {
    let env = Env::new();
    let url = concat!(
        "https://github.com/org/repo/tree/feature/runtime",
        "https://user:synthetic-secret@github.com/org/repo"
    );
    for command in ["show", "architecture", "history", "dependencies", "ci"] {
        let output = if command == "show" {
            env.run(&[command, url, "--no-store", "--section", "summary"])
        } else {
            env.run(&[command, url, "--no-store"])
        };
        assert_eq!(code(&output), 3, "{command}: {}", stderr(&output));
        assert!(
            stderr(&output).contains("multiple repository URLs"),
            "{command}"
        );
        assert!(!stderr(&output).contains("synthetic-secret"), "{command}");
        assert!(!stdout(&output).contains("synthetic-secret"), "{command}");
    }
}

#[test]
fn prints_version_help_and_usage_errors() {
    let env = Env::new();
    let version = env.run(&["version"]);
    assert_eq!(code(&version), 0);
    assert!(stdout(&version).starts_with(&format!("RepoDNA {}", env!("CARGO_PKG_VERSION"))));
    assert!(stdout(&version).contains("More open-source projects: https://sanskarin.github.io"));
    let json: serde_json::Value =
        serde_json::from_str(&stdout(&env.run(&["version", "--json"]))).unwrap();
    assert_eq!(json["schemaVersion"], "1.0");
    assert_eq!(json["author"]["url"], "https://sanskarin.github.io");

    let help = env.run(&["--help"]);
    assert_eq!(code(&help), 0);
    assert!(stdout(&help).contains("Exit codes:"));

    // Windows WinGet installation validation also probes the binary with no
    // arguments. A plain launch must be useful and return success, not exit 2.
    let plain_launch = env.run(&[]);
    assert_eq!(code(&plain_launch), 0, "{}", stderr(&plain_launch));
    assert!(stdout(&plain_launch).contains("Usage:"));
    assert!(stdout(&plain_launch).contains("Exit codes:"));
    assert!(stderr(&plain_launch).is_empty());

    let version_flag = env.run(&["--version"]);
    assert_eq!(code(&version_flag), 0);
    assert!(stdout(&version_flag).contains(env!("CARGO_PKG_VERSION")));
    assert_eq!(code(&env.run(&["no-such-command"])), 2);
    assert_eq!(code(&env.run(&["compare", "only-one"])), 2);
    let completions = env.run(&["completions", "bash"]);
    assert_eq!(code(&completions), 0);
    assert!(stdout(&completions).contains("repodna"));
}

#[test]
fn analyzes_views_reports_and_exports() {
    let env = Env::new();
    // Not directly in the working directory, so that `widget` names the stored repository.
    let repo = env.work("repos/widget");
    sample_repo(&repo, true);
    let repo_arg = path(&repo);

    let analyzed = env.run(&["analyze", &repo_arg]);
    assert_eq!(code(&analyzed), 0, "{}", stderr(&analyzed));
    let text = stdout(&analyzed);
    assert!(text.contains("widget"), "{text}");
    assert!(text.contains("Files"), "{text}");
    assert!(stderr(&analyzed).contains("Stored as analysis"));

    let json = env.run(&["analyze", &repo_arg, "--format", "json", "-q"]);
    let artifact: serde_json::Value = serde_json::from_str(&stdout(&json)).unwrap();
    assert_eq!(artifact["schemaVersion"], "1.0");
    assert_eq!(artifact["identity"]["name"], "widget");

    let architecture = env.run(&["architecture", &repo_arg, "--format", "json", "-q"]);
    let value: serde_json::Value = serde_json::from_str(&stdout(&architecture)).unwrap();
    assert!(value["architecture"]["modules"].is_array());
    let view = env.run(&["dependencies", &repo_arg, "-q"]);
    assert_eq!(code(&view), 0);
    assert!(stdout(&view).contains("serde"), "{}", stdout(&view));
    let findings = env.run(&["findings", &repo_arg, "--format", "json", "-q"]);
    assert!(
        serde_json::from_str::<serde_json::Value>(&stdout(&findings))
            .unwrap()
            .is_array()
    );
    let show = env.run(&["show", &repo_arg, "--section", "summary,tests", "-q"]);
    assert!(stdout(&show).contains("Tests"), "{}", stdout(&show));

    // Stored analyses are listed and can be read by name.
    let list = env.run(&["list"]);
    assert!(stdout(&list).contains("widget"));
    let stored = env.run(&["hotspots", "widget"]);
    assert_eq!(code(&stored), 0, "{}", stderr(&stored));
    assert!(stderr(&stored).contains("Using the stored analysis"));

    // Report bundles never overwrite user files.
    let out = env.work("report");
    let report = env.run(&["report", "widget", "--output", &path(&out), "-q"]);
    assert_eq!(code(&report), 0, "{}", stderr(&report));
    assert!(out.join("index.html").is_file());
    assert!(out.join(".repodna-output").is_file());
    assert!(out.join("data/findings.csv").is_file());
    assert_eq!(
        code(&env.run(&["report", "widget", "--output", &path(&out), "-q"])),
        0
    );
    let mine = env.work("mine");
    std::fs::create_dir_all(&mine).unwrap();
    std::fs::write(mine.join("notes.txt"), "keep").unwrap();
    let refused = env.run(&["report", "widget", "--output", &path(&mine), "-q"]);
    assert_eq!(code(&refused), 3);
    assert!(stderr(&refused).contains("hint:"));
    assert_eq!(
        std::fs::read_to_string(mine.join("notes.txt")).unwrap(),
        "keep"
    );

    let md = env.run(&["report", "widget", "--format", "markdown", "-q"]);
    assert!(stdout(&md).contains("repodna-signature"));
    let card = env.run(&[
        "card",
        "widget",
        "--output",
        &path(&env.work("card.svg")),
        "-q",
    ]);
    assert_eq!(code(&card), 0, "{}", stderr(&card));
    assert!(
        std::fs::read_to_string(env.work("card.svg"))
            .unwrap()
            .contains("<svg")
    );

    // Export, then import into a second, empty storage directory.
    let exported = env.work("widget.repodna");
    assert_eq!(
        code(&env.run(&["export", "widget", "--output", &path(&exported), "-q"])),
        0
    );
    let other = Env::new();
    let imported = other.run(&["import", &path(&exported)]);
    assert_eq!(code(&imported), 0, "{}", stderr(&imported));
    assert!(stdout(&imported).contains("snapshot"));
    let from_file = other.run(&["show", &path(&exported), "--section", "summary", "-q"]);
    assert_eq!(code(&from_file), 0);

    let compare = env.run(&[
        "compare",
        "widget",
        &path(&exported),
        "--format",
        "json",
        "-q",
    ]);
    assert_eq!(code(&compare), 0, "{}", stderr(&compare));
    assert!(serde_json::from_str::<serde_json::Value>(&stdout(&compare)).is_ok());
}

#[test]
fn leaves_out_confidence_when_no_architecture_is_inferred() {
    let env = Env::new();
    let repo = env.work("notes");
    write_tree(
        &repo,
        &[
            ("README.md", "# Notes\n\nPlain notes, no code.\n"),
            ("notes.txt", "nothing to build\n"),
        ],
    );
    let output = env.run(&["analyze", &path(&repo)]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    let text = stdout(&output);
    assert!(text.contains("Architecture  Unknown, 0 modules"), "{text}");
    assert!(!text.contains("unavailable confidence"), "{text}");
}

#[test]
fn ci_fails_only_when_asked() {
    let env = Env::new();
    let repo = env.work("widget");
    sample_repo(&repo, false);
    let repo_arg = path(&repo);
    let report_only = env.run(&["ci", &repo_arg, "-q"]);
    assert_eq!(code(&report_only), 0, "{}", stderr(&report_only));
    assert!(stdout(&report_only).contains("not formal guarantees"));
    let failing = env.run(&["ci", &repo_arg, "--fail-on", "attention", "-q"]);
    assert_eq!(code(&failing), 5, "{}", stdout(&failing));
    let summary = env.work("summary.md");
    let github = env.run(&[
        "ci",
        &repo_arg,
        "--format",
        "github",
        "--summary-file",
        &path(&summary),
        "-q",
    ]);
    assert_eq!(code(&github), 0);
    assert!(
        std::fs::read_to_string(&summary)
            .unwrap()
            .contains("RepoDNA")
    );
}

#[test]
fn ci_github_new_only_does_not_annotate_unchanged_findings() {
    let env = Env::new();
    let repo = env.work("widget");
    sample_repo(&repo, false);
    let repo_arg = path(&repo);

    // Use a real baseline artifact produced by the CLI, not a mocked finding.
    let analyzed = env.run(&["analyze", &repo_arg, "--format", "json", "-q"]);
    assert_eq!(code(&analyzed), 0, "{}", stderr(&analyzed));
    let baseline = env.work("baseline.json");
    std::fs::write(&baseline, &analyzed.stdout).unwrap();
    let baseline_arg = path(&baseline);

    let all = env.run(&[
        "ci",
        &repo_arg,
        "--format",
        "github",
        "--baseline",
        &baseline_arg,
        "--fail-on",
        "attention",
        "-q",
    ]);
    assert_eq!(code(&all), 5, "{}", stderr(&all));
    assert!(
        stdout(&all)
            .lines()
            .any(|line| line.starts_with("::notice ") || line.starts_with("::warning ")),
        "expected at least one existing finding annotation: {}",
        stdout(&all)
    );

    let new_only = env.run(&[
        "ci",
        &repo_arg,
        "--format",
        "github",
        "--baseline",
        &baseline_arg,
        "--new-only",
        "--fail-on",
        "attention",
        "-q",
    ]);
    assert_eq!(code(&new_only), 0, "{}", stderr(&new_only));
    assert!(
        !stdout(&new_only)
            .lines()
            .any(|line| line.starts_with("::notice ") || line.starts_with("::warning ")),
        "unchanged findings must not become PR annotations: {}",
        stdout(&new_only)
    );
    assert!(stdout(&new_only).contains("New findings"));
}

#[test]
fn ci_include_escalated_requires_both_baseline_and_new_only() {
    let env = Env::new();
    let without_baseline = env.run(&["ci", "--include-escalated"]);
    assert_eq!(code(&without_baseline), 2, "{}", stderr(&without_baseline));
    assert!(stderr(&without_baseline).contains("--baseline"));
    let without_new_only = env.run(&["ci", "--baseline", "unused.json", "--include-escalated"]);
    assert_eq!(code(&without_new_only), 2, "{}", stderr(&without_new_only));
    assert!(stderr(&without_new_only).contains("--new-only"));
}

#[test]
fn ci_exports_sarif_from_real_repository_and_filters_existing_baseline() {
    let env = Env::new();
    let repo = env.work("widget");
    sample_repo(&repo, false);
    let repo_arg = path(&repo);
    let analyzed = env.run(&["analyze", &repo_arg, "--format", "json", "-q"]);
    assert_eq!(code(&analyzed), 0, "{}", stderr(&analyzed));
    let baseline = env.work("baseline.json");
    std::fs::write(&baseline, &analyzed.stdout).unwrap();
    let baseline_arg = path(&baseline);

    let all = env.run(&["ci", &repo_arg, "--format", "sarif", "-q"]);
    assert_eq!(code(&all), 0, "{}", stderr(&all));
    let full: serde_json::Value = serde_json::from_str(&stdout(&all)).unwrap();
    assert_eq!(full["version"], "2.1.0");
    assert_eq!(full["runs"][0]["tool"]["driver"]["name"], "RepoDNA");
    assert!(full["runs"][0]["results"].as_array().is_some());
    assert!(
        full["runs"][0]["tool"]["driver"]["rules"]
            .as_array()
            .is_some()
    );

    let scoped = env.run(&[
        "ci",
        &repo_arg,
        "--baseline",
        &baseline_arg,
        "--new-only",
        "--format",
        "sarif",
        "-q",
    ]);
    assert_eq!(code(&scoped), 0, "{}", stderr(&scoped));
    let filtered: serde_json::Value = serde_json::from_str(&stdout(&scoped)).unwrap();
    assert_eq!(filtered["runs"][0]["results"].as_array().unwrap().len(), 0);
    assert_eq!(
        filtered["runs"][0]["tool"]["driver"]["rules"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
}

#[test]
fn ci_markdown_baseline_impact_appears_in_job_summary() {
    let env = Env::new();
    let repo = env.work("widget");
    sample_repo(&repo, false);
    let repo_arg = path(&repo);
    let analyzed = env.run(&["analyze", &repo_arg, "--format", "json", "-q"]);
    assert_eq!(code(&analyzed), 0, "{}", stderr(&analyzed));
    let baseline = env.work("baseline.json");
    std::fs::write(&baseline, &analyzed.stdout).unwrap();
    let baseline_arg = path(&baseline);
    let summary = env.work("summary.md");
    let summary_arg = path(&summary);

    let result = env.run(&[
        "ci",
        &repo_arg,
        "--baseline",
        &baseline_arg,
        "--format",
        "markdown",
        "--summary-file",
        &summary_arg,
        "-q",
    ]);
    assert_eq!(code(&result), 0, "{}", stderr(&result));
    assert!(stdout(&result).contains("#### Baseline impact"));
    assert!(stdout(&result).contains("0 added, 0 removed, 0 modified"));
    let job_summary = std::fs::read_to_string(&summary).unwrap();
    assert!(job_summary.contains("#### Baseline impact"));

    let without_baseline = env.run(&["ci", &repo_arg, "--format", "markdown", "-q"]);
    assert_eq!(code(&without_baseline), 0, "{}", stderr(&without_baseline));
    assert!(!stdout(&without_baseline).contains("#### Baseline impact"));
}

#[test]
fn errors_explain_what_to_do() {
    let env = Env::new();
    let missing = env.run(&["analyze", &path(&env.work("missing"))]);
    assert_eq!(code(&missing), 3);
    assert!(stderr(&missing).contains("error:"));
    assert!(stderr(&missing).contains("hint:"));

    let repo = env.work("widget");
    sample_repo(&repo, true);
    let explain = env.run(&["explain", &path(&repo), "-q"]);
    assert_eq!(code(&explain), 4);
    assert!(stderr(&explain).contains("AI features are off"));

    assert_eq!(code(&env.run(&["cache", "reset"])), 2);
    assert_eq!(code(&env.run(&["init", &path(&repo)])), 0);
    assert_eq!(code(&env.run(&["init", &path(&repo)])), 3);
    assert_eq!(code(&env.run(&["config", "validate", &path(&repo)])), 0);

    std::fs::write(
        repo.join("repodna.toml"),
        "[analysis]\nprofile = \"fastest\"\n",
    )
    .unwrap();
    let invalid = env.run(&["analyze", &path(&repo), "-q"]);
    assert_eq!(code(&invalid), 4, "{}", stderr(&invalid));
}

#[test]
fn manages_configuration_cache_and_plugins() {
    let env = Env::new();
    let config_path = env.home.path().join("config.toml");
    let before = env.run(&["config", "path"]);
    assert_eq!(code(&before), 0, "{}", stderr(&before));
    assert_eq!(stdout(&before), format!("{}\n", config_path.display()));
    assert!(stderr(&before).contains("does not exist yet"));
    let init = env.run(&["config", "init"]);
    assert_eq!(code(&init), 0, "{}", stderr(&init));
    assert!(config_path.is_file());
    let after = env.run(&["config", "path"]);
    assert_eq!(stdout(&after), format!("{}\n", config_path.display()));
    assert!(!stderr(&after).contains("does not exist yet"));
    let enable = env.run(&["plugins", "enable", "zig-language"]);
    assert_eq!(code(&enable), 0, "{}", stderr(&enable));
    let text = std::fs::read_to_string(&config_path).unwrap();
    assert!(text.contains("zig-language"));
    assert!(text.contains("# RepoDNA user configuration."));
    assert_eq!(code(&env.run(&["plugins", "disable", "zig-language"])), 0);

    let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins");
    let check = env.run(&["plugins", "check", &path(&examples.join("zig-language"))]);
    assert_eq!(code(&check), 0, "{}", stderr(&check));
    assert!(stdout(&check).contains("The plugin is valid"));

    let repo = env.work("zigrepo");
    write_tree(
        &repo,
        &[(
            "src/main.zig",
            "const std = @import(\"std\");\npub fn main() void {}\n",
        )],
    );
    let analyzed = env.run(&[
        "analyze",
        &path(&repo),
        "--plugin-dir",
        &path(&examples),
        "--plugin",
        "zig-language",
        "--format",
        "json",
        "-q",
    ]);
    assert_eq!(code(&analyzed), 0, "{}", stderr(&analyzed));
    let artifact: serde_json::Value = serde_json::from_str(&stdout(&analyzed)).unwrap();
    assert_eq!(artifact["languages"]["languages"][0]["id"], "zig");

    let stats = env.run(&["cache", "stats", "--json"]);
    let value: serde_json::Value = serde_json::from_str(&stdout(&stats)).unwrap();
    assert_eq!(value["repositories"], 1);
    assert_eq!(value["unindexedArtifacts"], 0);
    assert_eq!(code(&env.run(&["cache", "clear"])), 0);
    let doctor = env.run(&["doctor"]);
    assert_eq!(code(&doctor), 0, "{}\n{}", stdout(&doctor), stderr(&doctor));
    assert!(stdout(&doctor).contains("storage"));

    let dry = env.run(&["clean", "--all"]);
    assert!(stdout(&dry).contains("Run again with --yes"));
    assert_eq!(code(&env.run(&["clean", "--all", "--yes"])), 0);
    assert!(stdout(&env.run(&["list"])).contains("No stored analyses"));
}

#[test]
fn cache_reset_preserves_analysis_files_and_repair_restores_history() {
    let env = Env::new();
    let repo = env.work("saved/widget");
    sample_repo(&repo, true);
    let analysis = env.run(&["analyze", &path(&repo), "-q"]);
    assert_eq!(code(&analysis), 0, "{}", stderr(&analysis));
    assert!(stdout(&env.run(&["list"])).contains("widget"));

    let artifacts = env.home.path().join("artifacts");
    let stored_files: Vec<PathBuf> = std::fs::read_dir(&artifacts)
        .unwrap()
        .flat_map(|entry| std::fs::read_dir(entry.unwrap().path()).unwrap())
        .map(|entry| entry.unwrap().path())
        .collect();
    let files: Vec<_> = stored_files
        .iter()
        .filter(|file| file.extension().is_some_and(|ext| ext == "json"))
        .map(|file| (file.clone(), std::fs::read(file).unwrap()))
        .collect();
    assert!(
        files.len() >= 2,
        "scan JSON and repository descriptor expected"
    );

    let config = env.home.path().join("config.toml");
    std::fs::write(&config, "[performance]\ncache = true\n").unwrap();
    let explanations = env.home.path().join("explanations");
    std::fs::create_dir_all(&explanations).unwrap();
    let old_explanation = explanations.join("old.json");
    std::fs::write(&old_explanation, r#"{"cached":true}"#).unwrap();

    let refused = env.run(&["cache", "reset"]);
    assert_eq!(code(&refused), 2);
    assert!(stderr(&refused).contains("pass --yes"));
    let reset = env.run(&["cache", "reset", "--yes"]);
    assert_eq!(code(&reset), 0, "{}", stderr(&reset));
    assert!(!env.home.path().join("repodna.db").exists());
    assert!(!old_explanation.exists());
    assert_eq!(
        std::fs::read_to_string(&config).unwrap(),
        "[performance]\ncache = true\n"
    );
    for (file, content) in &files {
        assert_eq!(std::fs::read(file).unwrap(), *content);
    }

    // A cache reset leaves JSON on disk but no matching SQLite rows. Never
    // report "Nothing to delete" or silently skip the remaining private data.
    let stats = env.run(&["cache", "stats", "--json"]);
    assert_eq!(code(&stats), 0, "{}", stderr(&stats));
    let stats: serde_json::Value = serde_json::from_str(&stdout(&stats)).unwrap();
    assert_eq!(stats["repositories"], 0);
    assert_eq!(stats["scans"], 0);
    assert_eq!(stats["artifacts"], 1);
    assert_eq!(stats["unindexedArtifacts"], 1);

    for args in [
        vec!["clean", "--all"],
        vec!["clean", "--all", "--yes"],
        vec!["clean", "widget", "--yes"],
    ] {
        let blocked = env.run(&args);
        assert_eq!(code(&blocked), 3, "{}", stderr(&blocked));
        assert!(stdout(&blocked).is_empty());
        assert!(stderr(&blocked).contains("1 saved artifact"));
        assert!(stderr(&blocked).contains("cache repair"));
        for (file, content) in &files {
            assert_eq!(std::fs::read(file).unwrap(), *content);
        }
    }

    // The SQLite index was reset, but the original saved scans are recoverable.
    assert!(stdout(&env.run(&["list"])).contains("No stored analyses"));
    let repaired = env.run(&["cache", "repair"]);
    assert_eq!(code(&repaired), 0, "{}", stderr(&repaired));
    assert!(stdout(&repaired).contains("Re-indexed 1 stored analyses"));
    assert!(stdout(&env.run(&["list"])).contains("widget"));
    let stored = env.run(&["show", "widget", "--section", "summary", "-q"]);
    assert_eq!(code(&stored), 0, "{}", stderr(&stored));
    for (file, content) in &files {
        assert_eq!(std::fs::read(file).unwrap(), *content);
    }

    // With a rebuilt index, the explicit deletion command can now report
    // and actually delete every stored analysis rather than leaving orphans.
    let dry = env.run(&["clean", "--all"]);
    assert_eq!(code(&dry), 0, "{}", stderr(&dry));
    assert!(stdout(&dry).contains("Would delete 1 stored analyses"));
    let cleaned = env.run(&["clean", "--all", "--yes"]);
    assert_eq!(code(&cleaned), 0, "{}", stderr(&cleaned));
    assert!(stdout(&cleaned).contains("Deleted 1 stored analyses"));
    for (file, _) in &files {
        assert!(!file.exists());
    }
    let stats: serde_json::Value =
        serde_json::from_str(&stdout(&env.run(&["cache", "stats", "--json"]))).unwrap();
    assert_eq!(stats["artifacts"], 0);
    assert_eq!(stats["unindexedArtifacts"], 0);
}

#[cfg(unix)]
#[test]
fn explains_with_a_local_command_provider() {
    let env = Env::new();
    std::fs::write(
        env.home.path().join("config.toml"),
        r#"[ai]
provider = "command"
command = ["sh", "-c", "cat >/dev/null; printf '%s' '{\"summary\":\"A widget library.\",\"points\":[{\"text\":\"It is named widget.\",\"evidence\":[\"E1\"]}],\"confidence\":\"medium\",\"limitations\":[]}'"]
"#,
    )
    .unwrap();
    let repo = env.work("widget");
    sample_repo(&repo, true);
    let dry = env.run(&["explain", &path(&repo), "--dry-run", "-q"]);
    assert_eq!(code(&dry), 0, "{}", stderr(&dry));
    assert!(stdout(&dry).contains("Dry run: nothing was sent."));
    assert!(stdout(&dry).contains("<evidence>"));
    let explained = env.run(&["explain", &path(&repo), "-q"]);
    assert_eq!(code(&explained), 0, "{}", stderr(&explained));
    let text = stdout(&explained);
    assert!(text.contains("(AI-generated)"), "{text}");
    assert!(text.contains("A widget library."), "{text}");
    let json = env.run(&["explain", &path(&repo), "--format", "json", "-q"]);
    let value: serde_json::Value = serde_json::from_str(&stdout(&json)).unwrap();
    assert_eq!(value["format"], "repodna-explanation/1");
}

#[test]
fn doctor_exports_diagnostics_without_the_home_directory() {
    let env = Env::new();
    // The storage directory lies inside the home directory, so its path must be redacted.
    let home = env.home.path().parent().expect("a parent directory");
    let export = |args: &[&str]| {
        env.command(args)
            .env("HOME", home)
            .env("USERPROFILE", home)
            .output()
            .expect("the repodna binary runs")
    };
    let written = export(&["doctor", "--export", "diagnostics.zip"]);
    assert_eq!(code(&written), 0, "{}", stderr(&written));
    assert!(stderr(&written).contains("Wrote diagnostics to diagnostics.zip"));

    let file = std::fs::File::open(env.work("diagnostics.zip")).unwrap();
    let mut archive = zip::ZipArchive::new(file).unwrap();
    let names: Vec<String> = archive
        .file_names()
        .map(|name| name.expect("valid ZIP entry name").into_owned())
        .collect();
    let expected = [
        "README.txt",
        "doctor.json",
        "environment.json",
        "configuration.json",
        "storage.json",
        "plugins.json",
    ];
    assert_eq!(
        names,
        expected.map(|name| format!("repodna-diagnostics/{name}"))
    );
    let home_text = home.to_string_lossy().into_owned();
    for name in &names {
        let mut text = String::new();
        std::io::Read::read_to_string(&mut archive.by_name(name).unwrap(), &mut text).unwrap();
        assert!(
            !text.contains(&home_text),
            "{name} names the home directory"
        );
        if let Some(json) = name.strip_suffix(".json") {
            let value: serde_json::Value = serde_json::from_str(&text).unwrap();
            if json.ends_with("storage") {
                assert_eq!(value["analyses"], 0);
                assert!(value["directory"].as_str().unwrap().starts_with('~'));
            }
            if json.ends_with("environment") {
                assert_eq!(value["repodna"]["version"], env!("CARGO_PKG_VERSION"));
            }
        }
    }

    // RepoDNA replaces its own bundle, but not a file it did not write, unless forced.
    assert_eq!(code(&export(&["doctor", "--export", "diagnostics.zip"])), 0);
    std::fs::write(env.work("notes.zip"), "not a diagnostics bundle").unwrap();
    let refused = export(&["doctor", "--export", "notes.zip"]);
    assert_eq!(code(&refused), 3);
    assert!(stderr(&refused).contains("refusing to overwrite"));
    assert_eq!(
        std::fs::read_to_string(env.work("notes.zip")).unwrap(),
        "not a diagnostics bundle"
    );
    assert_eq!(
        code(&export(&["doctor", "--export", "notes.zip", "--force"])),
        0
    );
    assert_eq!(code(&env.run(&["doctor", "--force"])), 2);
}

#[test]
fn analyzes_git_history_when_available() {
    if !git_available() {
        return;
    }
    let env = Env::new();
    let repo = GitRepo::new();
    repo.write("src/main.py", "print('one')\n");
    repo.commit(
        "Start",
        "Ada",
        "ada@example.invalid",
        "2024-01-01T10:00:00Z",
    );
    repo.write("src/main.py", "print('two')\n");
    repo.commit(
        "Change",
        "Grace",
        "grace@example.invalid",
        "2024-02-01T10:00:00Z",
    );
    let history = env.run(&["history", &path(repo.path()), "--format", "json", "-q"]);
    assert_eq!(code(&history), 0, "{}", stderr(&history));
    let value: serde_json::Value = serde_json::from_str(&stdout(&history)).unwrap();
    assert_eq!(value["git"]["commitCount"], 2);
    let anonymized = env.run(&[
        "history",
        &path(repo.path()),
        "--format",
        "json",
        "--privacy",
        "public",
        "-q",
    ]);
    assert!(!stdout(&anonymized).contains("Grace"));
}

#[test]
fn serves_the_local_api() {
    use std::io::{BufRead, BufReader, Read, Write};
    let env = Env::new();
    let mut child = Command::new(env!("CARGO_BIN_EXE_repodna"))
        .args(["serve", "--port", "0"])
        .env("REPODNA_HOME", env.home.path())
        .env("NO_COLOR", "1")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let stdout = child.stdout.take().unwrap();
    let mut lines = BufReader::new(stdout).lines();
    let login = lines
        .by_ref()
        .map_while(Result::ok)
        .find(|line| line.contains("?token="))
        .unwrap();
    let url = login.trim();
    let address = url
        .trim_start_matches("http://")
        .split('/')
        .next()
        .unwrap()
        .to_owned();
    let mut stream = std::net::TcpStream::connect(&address).unwrap();
    write!(
        stream,
        "GET /api/health HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    let _ = child.kill();
    let _ = child.wait();
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert!(response.contains("\"status\": \"ok\""), "{response}");
}

#[test]
fn published_schemas_are_current() {
    let env = Env::new();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schemas");
    for (kind, file) in [
        ("artifact", "repodna-artifact.schema.json"),
        ("config", "repodna-config.schema.json"),
    ] {
        let output = env.run(&["schema", kind]);
        assert_eq!(code(&output), 0);
        let published = std::fs::read_to_string(root.join(file)).unwrap();
        assert_eq!(
            stdout(&output).replace("\r\n", "\n"),
            published.replace("\r\n", "\n"),
            "schemas/{file} is out of date: run `repodna schema {kind} > schemas/{file}`"
        );
    }
}

#[test]
fn impact_uses_real_static_edges_from_directory_and_portable_artifact() {
    let env = Env::new();
    let dir = env.work("impact source");
    write_tree(
        &dir,
        &[
            ("src/base.ts", "export const base = 1;\n"),
            (
                "src/middle.ts",
                "import { base } from './base';\nexport const mid = base;\n",
            ),
            (
                "tests/use.test.ts",
                "import { mid } from '../src/middle';\nconsole.log(mid);\n",
            ),
        ],
    );
    let target = dir.to_str().expect("UTF-8 test path");
    let args = [
        "impact",
        target,
        "--changed",
        "src\\base.ts",
        "--changed",
        "missing.ts",
        "--format",
        "json",
        "--no-store",
    ];
    let first = env.run(&args);
    assert_eq!(code(&first), 0, "{}", stderr(&first));
    let got: serde_json::Value = serde_json::from_slice(&first.stdout).expect("change report");
    assert_eq!(got["schemaVersion"], 1);
    assert_eq!(got["changeSource"]["kind"], "explicit");
    assert_eq!(got["changes"][0]["observation"], "unobserved");
    assert_eq!(got["files"]["matched"], 2);
    assert_eq!(
        got["files"]["dependents"][1]["witness"][1]["to"],
        "src/base.ts"
    );
    let artifact = env.work("impact artifact.json");
    let scan = env.run(&["analyze", target, "--format", "json", "--no-store"]);
    assert_eq!(code(&scan), 0, "{}", stderr(&scan));
    std::fs::write(&artifact, &scan.stdout).expect("write portable artifact");
    let second = env.run(&[
        "impact",
        artifact.to_str().expect("UTF-8"),
        "--changed",
        "src/base.ts",
        "--changed",
        "missing.ts",
        "--format",
        "json",
    ]);
    assert_eq!(code(&second), 0, "{}", stderr(&second));
    assert_eq!(first.stdout, second.stdout);

    let mut csv_args = args;
    csv_args[7] = "csv";
    let csv = env.run(&csv_args);
    assert_eq!(code(&csv), 0, "{}", stderr(&csv));
    let mut artifact_csv_args = csv_args;
    artifact_csv_args[1] = artifact.to_str().expect("UTF-8 test path");
    let artifact_csv = env.run(&artifact_csv_args);
    assert_eq!(code(&artifact_csv), 0, "{}", stderr(&artifact_csv));
    assert_eq!(csv.stdout, artifact_csv.stdout);
    let csv_text = String::from_utf8(csv.stdout).expect("UTF-8 CSV");
    assert!(csv_text.starts_with("record,view,dependent,distance,confidence,seed,edge_index,from,to,edge_confidence,edge_kind,line,supporting_file_edges,message\r\n"));
    let witnesses: Vec<_> = csv_text
        .lines()
        .filter(|line| line.starts_with("witness,file,"))
        .collect();
    assert_eq!(witnesses.len(), 3);
    assert!(witnesses[1].contains(",2,"));
    assert!(witnesses[2].contains(",2,src/middle.ts,src/base.ts,"));
    assert!(csv_text.contains("unobserved changed paths: 1 of 2"));
    assert!(csv_text.contains("Empty or partial results are not proof of no impact."));

    let mut html_args = artifact_csv_args;
    html_args[5] = r#"src/<mark & "local">.ts"#;
    html_args[7] = "html";
    let html = env.run(&html_args);
    assert_eq!(code(&html), 0, "{}", stderr(&html));
    let html = stdout(&html);
    assert!(html.starts_with("<!doctype html>"));
    assert!(html.contains("Content-Security-Policy"));
    assert!(html.contains("default-src &#39;none&#39;"));
    assert!(html.contains("src/&lt;mark &amp; &quot;local&quot;&gt;.ts"));
    assert!(!html.contains(r#"<mark & "local">"#));
    assert!(!html.contains("<script src="));
    assert!(!html.contains("href=\"https://"));
    assert!(html.contains("Explicit changed paths on the selected snapshot"));
    assert!(html.contains("Missing or partial observations do not establish no impact"));
    assert!(html.contains("File impact"));
    assert!(html.contains("tests/use.test.ts"));
    assert!(html.contains("src/middle.ts"));
}

#[test]
fn impact_git_mode_checks_clean_exact_head_and_handles_removed_paths() {
    if !git_available() {
        return;
    }
    let env = Env::new();
    let git = GitRepo::new();
    git.write("src/base.ts", "export const base = 1;\n");
    git.write("src/obsolete.ts", "export const gone = 1;\n");
    git.write(
        "src/use.ts",
        "import { base } from './base';\nconsole.log(base);\n",
    );
    git.commit(
        "initial",
        "Ada",
        "ada@example.invalid",
        "2024-01-01T00:00:00Z",
    );
    git.write("src/base.ts", "export const base = 2;\n");
    std::fs::remove_file(git.path().join("src/obsolete.ts")).expect("remove source");
    git.commit(
        "edited",
        "Ada",
        "ada@example.invalid",
        "2024-01-02T00:00:00Z",
    );
    let target = git.path().to_str().expect("UTF-8 test path");
    let args = [
        "impact",
        target,
        "--git-base",
        "HEAD^",
        "--format",
        "json",
        "--no-store",
    ];
    let out = env.run(&args);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).expect("impact diff JSON");
    assert_eq!(doc["changeSource"]["kind"], "git");
    assert_eq!(doc["changeSource"]["headCommit"], doc["revision"]);
    assert_eq!(doc["changes"][1]["path"], "src/obsolete.ts");
    assert_eq!(doc["changes"][1]["observation"], "unobserved");
    assert_eq!(doc["files"]["dependents"][0]["id"], "src/use.ts");
    git.write("src/base.ts", "unsaved Git change\n");
    let dirty = env.run(&args);
    assert_eq!(code(&dirty), 3);
    assert!(stderr(&dirty).contains("clean worktree"));
    assert!(dirty.stdout.is_empty());
}

#[test]
fn impact_git_reports_rename_provenance_without_baseline_edges() {
    if !git_available() {
        return;
    }
    let env = Env::new();
    let git = GitRepo::new();
    let old = "src/\u{65e7}.ts";
    git.write(old, "export const renamed = 100;\n");
    let copy_source = "src/template.ts";
    let copy_target = "src/template-copy.ts";
    let copy_contents = "export const unmodifiedTemplate = 'copied without modifying source';\n";
    git.write(copy_source, copy_contents);
    git.write(
        "src/use.ts",
        "import { renamed } from './new';\nconsole.log(renamed);\n",
    );
    let story = (0..30)
        .map(|i| format!("export const original{i} = {i};\n"))
        .collect::<String>();
    git.write("src/story-old.ts", &story);
    git.write(
        "src/delete.ts",
        "export const discard = 'old unmatched contents';\n",
    );
    git.commit(
        "baseline",
        "Ada",
        "ada@example.invalid",
        "2024-01-01T00:00:00Z",
    );
    std::fs::rename(git.path().join(old), git.path().join("src/new.ts")).expect("rename");
    std::fs::remove_file(git.path().join("src/story-old.ts")).expect("remove old story");
    git.write("src/story-new.ts", &(story + "export const extra = 101;\n"));
    std::fs::remove_file(git.path().join("src/delete.ts")).expect("remove standalone");
    git.write("src/added.ts", "console.log(789900);\n");
    git.write(copy_target, copy_contents);
    git.commit(
        "changed",
        "Ada",
        "ada@example.invalid",
        "2024-01-02T00:00:00Z",
    );

    let args = [
        "impact",
        git.path().to_str().expect("UTF-8 path"),
        "--git-base",
        "HEAD^",
        "--format",
        "json",
        "--no-store",
    ];
    let out = env.run(&args);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).expect("impact diff JSON");
    assert_eq!(doc["schemaVersion"], 1);
    assert_eq!(
        doc["changeSource"]["renameDetection"],
        serde_json::json!({
            "similarityThresholdPercent": 50,
            "inexactCandidateLimit": 256,
            "inexactPhaseCompletion": "unknown",
            "absenceProvesNoRename": false,
        })
    );
    let mut markdown_args = args;
    markdown_args[5] = "markdown";
    let markdown = env.run(&markdown_args);
    assert_eq!(code(&markdown), 0, "{}", stderr(&markdown));
    let markdown = String::from_utf8(markdown.stdout).expect("Markdown UTF-8");
    assert!(markdown.contains("no reported rename does not prove no rename occurred"));
    let records = doc["changeSource"]["records"]
        .as_array()
        .expect("Git provenance");
    assert!(records.iter().any(|r| r["kind"] == "renamed"
        && r["oldPath"] == old
        && r["newPath"] == "src/new.ts"
        && r["similarity"] == 100));
    assert!(records.iter().any(|r| r["kind"] == "renamed"
        && r["oldPath"] == "src/story-old.ts"
        && r["newPath"] == "src/story-new.ts"
        && matches!(r["similarity"].as_u64(), Some(50..=99))));
    assert!(
        records
            .iter()
            .any(|r| r["kind"] == "deleted" && r["path"] == "src/delete.ts")
    );
    assert!(
        records
            .iter()
            .any(|r| r["kind"] == "added" && r["path"] == "src/added.ts")
    );
    assert_eq!(records.len(), 5, "exact committed change set");
    assert!(
        records
            .iter()
            .any(|r| r["kind"] == "added" && r["path"] == copy_target)
    );
    let changes = doc["changes"].as_array().expect("HEAD evidence");
    assert!(!changes.iter().any(|r| r["path"] == copy_source));
    for new_path in ["src/new.ts", "src/story-new.ts", copy_target] {
        let new_row = changes
            .iter()
            .find(|r| r["path"] == new_path)
            .expect("new endpoint evidence");
        assert_eq!(new_row["observation"], "in-inventory");
    }
    for old_path in [old, "src/story-old.ts"] {
        let old_row = changes
            .iter()
            .find(|r| r["path"] == old_path)
            .expect("old endpoint evidence");
        assert_eq!(old_row["observation"], "unobserved");
    }
    let consumer = doc["files"]["dependents"]
        .as_array()
        .expect("dependents")
        .iter()
        .find(|r| r["id"] == "src/use.ts")
        .expect("direct consumer at HEAD");
    assert_eq!(consumer["kind"], "direct");
    assert_eq!(consumer["seed"], "src/new.ts");
    assert_eq!(consumer["distance"], 1);
    let witness = consumer["witness"].as_array().expect("direct chain");
    assert_eq!(witness.len(), 1);
    assert_eq!(witness[0]["from"], "src/use.ts");
    assert_eq!(witness[0]["to"], "src/new.ts");
}

#[test]
fn compare_architecture_edges_reads_only_two_local_artifacts_and_keeps_default_compare() {
    use repodna_core::model::{
        SectionStatus,
        architecture::{EdgeKind, FileEdge},
        artifact::RepositoryDna,
    };
    let env = Env::new();
    let mut before = RepositoryDna::new(Default::default(), Default::default());
    before.architecture.status = SectionStatus::Analyzed;
    before.structure.status = SectionStatus::Analyzed;
    before.architecture.file_edges.push(FileEdge {
        from: "src/consumer.ts".into(),
        to: "src/dependency.ts".into(),
        kind: EdgeKind::Import,
        line: 4,
        confidence: repodna_core::confidence::Confidence::High,
        specifier: None,
    });
    let mut after = RepositoryDna::new(Default::default(), Default::default());
    after.architecture.status = SectionStatus::Partial;
    let a = env.work("before.json");
    let b = env.work("after.json");
    repodna_core::io::write_artifact(&a, &before, false).unwrap();
    repodna_core::io::write_artifact(&b, &after, false).unwrap();
    let (a, b) = (a.to_str().unwrap(), b.to_str().unwrap());
    let out = env.run(&["compare", a, b, "--architecture-edges", "--format", "json"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["schemaVersion"], 1);
    assert_eq!(doc["edges"][0]["from"], "src/consumer.ts");
    assert_eq!(doc["edges"][0]["to"], "src/dependency.ts");
    assert_eq!(doc["edges"][0]["disposition"], "notObservedAfter");
    let ordinary = env.run(&["compare", a, b, "--format", "json"]);
    assert_eq!(code(&ordinary), 0, "{}", stderr(&ordinary));
    let ordinary: serde_json::Value = serde_json::from_slice(&ordinary.stdout).unwrap();
    assert!(ordinary.get("beforeCoverage").is_none());
    for invalid in [
        env.run(&["compare", a, b, "--architecture-edges"]),
        env.run(&[
            "compare",
            a,
            b,
            "--architecture-edges",
            "--format",
            "json",
            "--privacy",
            "public",
        ]),
        env.run(&[
            "compare",
            "https://example.invalid/repo",
            b,
            "--architecture-edges",
            "--format",
            "json",
        ]),
    ] {
        assert_ne!(code(&invalid), 0);
        assert!(invalid.stdout.is_empty());
    }
}

#[test]
fn architecture_rules_are_explicit_and_never_claim_a_pass_without_observations() {
    let env = Env::new();
    let snapshot = env.work("partial.json");
    let rules = env.work("boundaries.json");
    let mut dna =
        repodna_core::model::artifact::RepositoryDna::new(Default::default(), Default::default());
    dna.architecture.status = repodna_core::model::SectionStatus::Partial;
    repodna_core::io::write_artifact(&snapshot, &dna, false).unwrap();
    std::fs::write(
        &rules,
        r#"[{
        "id":"no-ui-db","dependent":"ui","dependency":"db","minimumConfidence":"medium"
    }]"#,
    )
    .unwrap();
    let snapshot = snapshot.to_str().unwrap();
    let rules_arg = rules.to_str().unwrap();
    let default = env.run(&["architecture", snapshot, "--format", "json"]);
    assert_eq!(code(&default), 0, "{}", stderr(&default));
    let default: serde_json::Value = serde_json::from_slice(&default.stdout).unwrap();
    assert!(default.get("architecture").is_some());
    let opted = env.run(&[
        "architecture",
        snapshot,
        "--format",
        "json",
        "--rules-file",
        rules_arg,
    ]);
    assert_eq!(code(&opted), 0, "{}", stderr(&opted));
    let opted: serde_json::Value = serde_json::from_slice(&opted.stdout).unwrap();
    assert_eq!(opted["rules"][0]["rule"]["id"], "no-ui-db");
    assert_eq!(opted["rules"][0]["outcome"], "endpointNotObserved");
    assert!(opted["rules"][0]["evidence"].is_null());
    let private = env.run(&[
        "architecture",
        snapshot,
        "--format",
        "json",
        "--privacy",
        "public",
        "--rules-file",
        rules_arg,
    ]);
    assert_ne!(code(&private), 0);
    assert!(private.stdout.is_empty());
    std::fs::write(&rules, vec![b' '; 65_537]).unwrap();
    let oversized = env.run(&[
        "architecture",
        snapshot,
        "--format",
        "json",
        "--rules-file",
        rules_arg,
    ]);
    assert_ne!(code(&oversized), 0);
    assert!(stderr(&oversized).contains("64 KiB"));
}

#[test]
fn architecture_observations_reports_separate_graph_and_workspace_coverage() {
    let env = Env::new();
    let root = env.work("observations");
    sample_repo(&root, true);
    let target = root.to_str().expect("UTF-8 fixture path");
    let output = env.run(&["architecture", target, "--observations", "--format", "json"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).expect("report JSON");
    assert_eq!(report["schemaVersion"], 1);
    assert_eq!(report["graph"]["schemaVersion"], 1);
    assert_eq!(report["workspace"]["schemaVersion"], 1);
    assert_eq!(report["workspace"]["exclusionsEvaluated"], false);
    assert!(report["graph"]["modules"].is_array());
    assert!(report["workspace"]["roots"].is_array());
}

#[test]
fn architecture_observations_rejects_report_modes_before_loading_target() {
    let env = Env::new();
    for extra in [
        vec!["--format", "text"],
        vec!["--format", "json", "--privacy", "public"],
        vec!["--format", "json", "--rules-file", "not-read.json"],
    ] {
        let mut args = vec!["architecture", "not-read", "--observations"];
        args.extend(extra);
        let output = env.run(&args);
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert!(
            stderr(&output).contains("--observations"),
            "{}",
            stderr(&output)
        );
    }
}

#[test]
fn architecture_cargo_bindings_only_use_a_live_same_scan() {
    let env = Env::new();
    let root = env.work("cargo-workspace");
    write_tree(
        &root,
        &[
            ("Cargo.toml", "[workspace]\nmembers = [\"a\", \"b\"]\n"),
            (
                "a/Cargo.toml",
                "[package]\nname='a'\nversion='0.1.0'\n[dependencies]\nb={path='../b'}\n",
            ),
            ("b/Cargo.toml", "[package]\nname='b'\nversion='0.1.0'\n"),
            ("a/src/lib.rs", "pub fn a() {}"),
            ("b/src/lib.rs", "pub fn b() {}"),
        ],
    );
    let target = root.to_str().unwrap();
    let live = env.run(&["architecture", target, "--observations", "--format", "json"]);
    assert!(live.status.success(), "{}", stderr(&live));
    let json: serde_json::Value = serde_json::from_slice(&live.stdout).unwrap();
    assert_eq!(json["cargoStatus"], "captured");
    let row = &json["cargoBindings"]["rows"][0];
    assert_eq!(row["sourceManifest"], "a/Cargo.toml");
    assert!(
        row["sourceModule"]
            .as_str()
            .is_some_and(|id| !id.is_empty())
    );
    assert_eq!(
        row["observation"]["recordedCandidate"]["manifest"],
        "b/Cargo.toml"
    );
    assert!(!stdout(&live).contains("../b"));

    let scan = env.run(&["analyze", target, "--format", "json", "--no-store", "-q"]);
    assert!(scan.status.success(), "{}", stderr(&scan));
    let path = env.work("cargo-observations-artifact.json");
    std::fs::write(&path, scan.stdout).unwrap();
    let saved = env.run(&[
        "architecture",
        path.to_str().unwrap(),
        "--observations",
        "--format",
        "json",
    ]);
    assert!(saved.status.success(), "{}", stderr(&saved));
    let json: serde_json::Value = serde_json::from_slice(&saved.stdout).unwrap();
    assert_eq!(json["sourceKind"], "saved_artifact");
    assert_eq!(json["cargoStatus"], "unavailable");
    assert!(json["cargoBindings"].is_null());
}

#[test]
fn timeline_preserves_machine_and_human_recent_movement_scope() {
    use repodna_core::model::{
        SectionStatus,
        artifact::RepositoryDna,
        insights::{
            HistoricalDirectoryMovement, HistoricalDirectoryMovements, HistoricalRenameWitness,
            RecentChanges,
        },
    };
    use repodna_core::time::Timestamp;

    let env = Env::new();
    let legacy = env.work("timeline-legacy.json");
    let captured = env.work("timeline-captured.json");
    let mut dna = RepositoryDna::new(Default::default(), Default::default());
    dna.evolution.status = SectionStatus::Analyzed;
    repodna_core::io::write_artifact(&legacy, &dna, false).unwrap();

    let date = Timestamp::from_unix(1_700_000_000);
    dna.insights.recent_changes = Some(RecentChanges {
        window_days: 30,
        until: Some(date),
        directory_movements: Some(HistoricalDirectoryMovements {
            history_truncated: true,
            projection_truncated: false,
            groups: vec![HistoricalDirectoryMovement {
                revision: "1".repeat(40),
                date,
                from_directory: "private-before".into(),
                to_directory: "private-after".into(),
                observed_renames: 1,
                witnesses: vec![HistoricalRenameWitness {
                    from: "private-before/a.rs".into(),
                    to: "private-after/a.rs".into(),
                }],
            }],
        }),
        ..RecentChanges::default()
    });
    repodna_core::io::write_artifact(&captured, &dna, false).unwrap();
    let legacy = legacy.to_str().expect("UTF-8 fixture path");
    let captured = captured.to_str().expect("UTF-8 fixture path");

    let output = env.run(&["timeline", captured, "--format", "json"]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let recent = &value["recentDirectoryMovements"];
    assert_eq!(recent["windowDays"], 30);
    assert_eq!(recent["evidence"]["historyTruncated"], true);
    assert_eq!(recent["evidence"]["groups"][0]["observedRenames"], 1);
    assert_eq!(
        recent["evidence"]["groups"][0]["witnesses"][0]["from"],
        "private-before/a.rs"
    );
    assert!(value.get("evolution").is_some());

    let markdown = env.run(&["timeline", captured, "--format", "markdown"]);
    assert_eq!(code(&markdown), 0, "{}", stderr(&markdown));
    let markdown = String::from_utf8(markdown.stdout).unwrap();
    assert!(markdown.contains("Observed file moves between directories"));
    assert!(markdown.contains("private-before"));

    for args in [
        vec!["timeline", legacy, "--format", "json"],
        vec![
            "timeline",
            captured,
            "--format",
            "json",
            "--privacy",
            "share",
        ],
        vec![
            "timeline",
            captured,
            "--format",
            "json",
            "--privacy",
            "public",
        ],
    ] {
        let output = env.run(&args);
        assert_eq!(code(&output), 0, "{}", stderr(&output));
        let data: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(data.get("evolution").is_some());
        assert!(data.get("recentDirectoryMovements").is_none());
        assert!(
            !String::from_utf8(output.stdout)
                .unwrap()
                .contains("private-before")
        );
    }
}

#[test]
fn architecture_npm_pairs_reports_observed_siblings_only_on_local_scan() {
    let env = Env::new();
    let root = env.work("npm-siblings");
    write_tree(
        &root,
        &[
            (
                "package.json",
                r#"{"name":"app","version":"1","dependencies":{"a":"unique-literal"}}"#,
            ),
            (
                "package-lock.json",
                r#"{"lockfileVersion":3,"packages":{"":{"name":"app","version":"1","dependencies":{"a":"unique-literal"}}}}"#,
            ),
            ("index.js", "export const a = 1;"),
        ],
    );
    let target = root.to_str().unwrap();
    let live = env.run(&["architecture", target, "--observations", "--format", "json"]);
    assert!(live.status.success(), "{}", stderr(&live));
    let report: serde_json::Value = serde_json::from_slice(&live.stdout).unwrap();
    let pair = &report["npmDeclarationPairs"]["pairs"][0];
    assert_eq!(pair["observedLock"], "package-lock.json");
    assert_eq!(pair["competingCoverage"], "unknownOutsideObservedInputs");
    assert_eq!(
        pair["coverage"]["rows"][0]["outcome"],
        "sameRecordedRequest"
    );
    assert!(!stdout(&live).contains("unique-literal"));
    let scan = env.run(&["analyze", target, "--format", "json", "--no-store", "-q"]);
    assert!(scan.status.success(), "{}", stderr(&scan));
    let path = env.work("npm-siblings-artifact.json");
    std::fs::write(&path, scan.stdout).unwrap();
    let saved = env.run(&[
        "architecture",
        path.to_str().unwrap(),
        "--observations",
        "--format",
        "json",
    ]);
    assert!(saved.status.success(), "{}", stderr(&saved));
    let report: serde_json::Value = serde_json::from_slice(&saved.stdout).unwrap();
    assert_eq!(report["npmDeclarationPairs"]["status"], "unavailable");
}
