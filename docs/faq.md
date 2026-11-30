# Frequently asked questions

## General

**What is RepoDNA?**
An open-source, local-first tool that analyzes a software repository (its structure,
languages, architecture, dependencies, history, tests, build, documentation, and security
signals) and explains every conclusion with the evidence behind it. It runs as a command
line, a local web interface, and a desktop app.

**Is it free?**
Yes. RepoDNA is open source under the [Apache License 2.0](../LICENSE). Every feature works
without an account, a subscription, or a network connection.

**Does it upload my code?**
No. Analysis runs on your machine and results are stored on your machine. RepoDNA uses the
network only to clone a Git URL you give it and, if you configure one, to reach an AI
provider. It collects no telemetry. See [privacy](privacy.md).

**Does it need AI?**
No. The analysis is deterministic. AI explanations are an optional extra, off by default;
see [AI](ai.md).

**Which languages does it support?**
65 built-in languages: 25 with lexical analysis (imports, symbols, complexity) and 40 with
line counting. See the [list](../README.md#supported-languages). Plugins can add more.

## Results

**How accurate is it?**
It is as accurate as static, lexical analysis can be, and it tells you how sure it is. Each
finding has a confidence level and states its method and limitations. Imports computed at
run time, reflection, and code generated at build time are invisible to it. Treat findings
as signals that tell you where to look.

**Is this a code quality score?**
No. RepoDNA reports measurements and signals, not grades. The DNA fingerprint describes a
repository (for example how many languages it uses or how concentrated its changes are);
a high or low value is neither good nor bad on its own.

**Why is a finding reported that does not apply to my project?**
Heuristics have false positives. Suppress it with a reason in `repodna.toml`
(see [configuration](configuration.md#suppress-accept-known-findings)), and if the rule
is wrong in general, please [open an issue](https://github.com/sanskarIN/RepoDNA/issues/new/choose).

**Does it find vulnerabilities in my dependencies?**
No. It reads manifests and lockfiles offline and has no advisory database. It does look
for committed secrets and risky code patterns; see [security](security.md).

**Does it judge contributors?**
No. History describes how a repository was worked on, not the quality of anyone's work.
Contributor data can be anonymized (`--anonymize`) or replaced with pseudonyms in shared
reports (`--privacy public`).

**Why is there no history?**
History needs Git and the root of a working tree; see
[troubleshooting](troubleshooting.md#analysis).

## Usage

**Can I analyze a folder without downloading the desktop app?**
Yes. Use the [static web version](web.md#the-web-version) to select a local
project folder or archive in your browser. Source files are analyzed there,
but Git history is not available. See the
[browser workflow](workflows.md#explore-a-local-repository-in-a-browser).

**What is the difference between a Findings export and a complete analysis?**
The Findings page downloads the current *filtered findings* as CSV, JSON or
Markdown, including matching results beyond the first displayed page. In the
v1.5.0 stable web and desktop interfaces, it first displays a local,
bounded sample and requires **Save full export**; the sample is not redaction
or secret scanning. The older v1.4.5 desktop installer did not include this
confirmation.
The JSON is an array of findings, **not** a RepositoryDNA artifact.
Use **Reports & export** or `repodna analyze . --format json` for a
complete artifact. See [sharing a review](workflows.md#share-a-review-without-sharing-source-code).

**Why does the web interface show a feature that the latest installer does not?**
The hosted web interface is deployed from `main` and can be newer than
published desktop and CLI builds. As of **November 30, 2026**, the latest
published stable release is **[v1.5.5](https://github.com/sanskarIN/RepoDNA/releases/tag/v1.5.5)**;
local Findings export review and CI per-file module ownership first shipped in v1.5.0.
New features merged to `main` after that release may still be web-only until
a later tagged release.
See the [version-aware review guide](reviewing-changes.md).

**Can I analyze a repository I do not trust?**
Yes, that is a design goal: analysis is read-only, Git runs with hardened settings, archives
are extracted safely, and nothing from the repository is executed unless you enable command
execution in your own configuration. See [security](security.md#how-repodna-protects-you).

**How big a repository can it handle?**
The fixture with 5,000 files and 120 commits takes under a second with the standard
profile on a machine with four logical CPUs; see the [benchmarks](../benchmarks/README.md).
Limits such as `max_commits` and `max_file_bytes` keep very large repositories manageable.

**Can I use it in CI?**
Yes: `repodna ci --fail-on warning` exits with code 5 when findings at that severity exist,
and `--format github` adds annotations. See the [example workflow](../examples/ci/repodna.yml).

**Is there a GitHub Action?**
Yes. Use the official [`sanskarIN/RepoDNA` GitHub Action](github-action.md) at a
versioned tag; it supports automated repository analysis in your CI workflow.
The [example workflow](../examples/ci/repodna.yml) also shows the available inputs.

**Can I share results without sharing my code?**
Yes. Reports, cards, and `.repodna` exports contain the analysis, not the source code, and
privacy presets remove more before you share. Anyone can open a `.repodna` file with
`repodna import` or in the web interface.

**Where are my analyses stored?**
See [privacy](privacy.md#what-is-stored-and-where). `repodna list` shows them and
`repodna clean` deletes them.

## Project

**Who makes RepoDNA?**
RepoDNA was created by [Sanskar](https://github.com/sanskarIN) and is developed in the open
with its contributors. See [MAINTAINERS.md](../MAINTAINERS.md). More open-source projects by
Sanskar are at [sanskarin.github.io](https://sanskarin.github.io).

**How can I help?**
Report bugs, suggest features, add a language or an ecosystem, improve the documentation,
or share RepoDNA with others. See [CONTRIBUTING.md](../CONTRIBUTING.md). You can also
support the project through [Buy Me a Coffee](https://buymeacoffee.com/sanskarIN) or
[Razorpay](https://razorpay.me/@SanskarCodes), or
[PayPal](https://paypal.me/SanskarCodes).
