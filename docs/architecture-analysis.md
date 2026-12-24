# Architecture analysis

RepoDNA infers a repository's architecture from its layout, its package manifests, and the
imports in its source files: which modules exist, how they depend on each other, which
layers they form, and where the structure is tangled.

```sh
repodna architecture
repodna architecture --format json | jq '.modules[] | {name, files, fanIn, fanOut}'
```

![Architecture view of RepoDNA's own analysis](https://raw.githubusercontent.com/sanskarIN/RepoDNA/images/screenshots/v1.3.3/desktop/architecture-dark.png)

Everything here is static and lexical. Imports computed at run time, dependency injection,
reflection, configuration-driven loading, and generated code are invisible, and reports say
so in their method notes.

## Compare recorded edges between two saved snapshots

Run the native CLI with two existing local analysis artifacts, then open the output in
**Architecture evidence diff** in the shared browser or desktop app. You can also reach
this viewer from the Architecture page. No active analysis is needed there.

```sh
repodna compare before.repodna after.repodna --architecture-edges --format json --output edges.json
```

The report compares directed file and module evidence, not commits, versions, releases or
observed runtime behavior. File edge mechanisms remain distinct. The earliest recorded
source line is context, not edge identity; moving an otherwise equivalent import to another
line does not change the edge. An endpoint observed only on one side may be missing from
the other report. If that side's coverage is incomplete, the viewer specifically labels
it not observed. Neither label proves a deletion, and totals can include nonlisted edges
when the CLI truncates display rows.

Open one architecture comparison v1 JSON file up to 16 MiB. This is a separate local
report, not a RepositoryDna analysis artifact, dependency JSON, generic comparison,
or a Time Machine snapshot. The viewer does not upload or retain the file and does
not follow endpoint paths. Review endpoint names before sharing the JSON.

## Modules

Package manifests (a Rust crate, an npm package, a Go module, a Maven module, ...) declare
module boundaries directly. Everything else is grouped by directory, following common
layout conventions:

- Single-child directory chains are collapsed, so `src/main/java/com/example/app` counts as
  one step and deep namespace directories do not hide the real components.
- Conventional source roots (`src`, `lib`, `app`, ...) are looked into, so `src/parser` and
  `src/codegen` become separate modules instead of one `src` module.
- Grouping directories (`packages`, `apps`, `crates`, `cmd`, `internal`, ...) contribute one
  module per child directory.
- A module that holds at least half of all code files (and at least ten files) is split
  into its subdirectories, at most twice, so one giant module cannot hide the structure.

Each module records its files, code lines, main language, fan-in and fan-out, instability,
centrality, layer, entry points, the external packages it uses, and why it matters.

## Import resolution

Imports extracted by the language analyzers are resolved to repository files or to
external packages. Resolution understands relative paths, module systems (Rust crates and
modules, Python packages, Go modules, JVM packages, C# namespaces, PHP namespaces),
workspace package names, and common aliases such as `@/`. TypeScript type-only imports are
ignored, because the compiler erases them. The share of imports that could not be resolved
is reported; when it is high, the dependency graph is incomplete, and the
`architecture.unresolved` finding says so.

## Graphs and what is derived from them

| Result | How it is computed |
|---|---|
| File and module dependency edges | Resolved imports; module edges are weighted by the number of imports. |
| Layers | Modules that depend on nothing are layer 0; every other module is one layer above its highest dependency. Modules in a cycle share a layer. |
| Cycles | Strongly connected components of the module graph and of the file graph. |
| Fan-in, fan-out, instability | Incoming and outgoing edges; instability is fan-out ÷ (fan-in + fan-out). |
| Centrality | Betweenness centrality: how many shortest dependency paths between other modules pass through a module. |
| Entry points | Files that start execution or define a package's public surface, such as `main` functions, `if __name__ == "__main__"` guards, `bin` targets, and package entry modules. |

## Architecture style

The inferred style is a label with a confidence and the signals behind it. Signals are
checked in this order, and the first that applies names the style; all of them are listed
as evidence:

| Style | Signal |
|---|---|
| Monorepo | Two or more packages, or a workspace declaration. |
| Layered | Three or more modules in three or more layers, without module cycles. |
| Modular | At least four modules with dependencies, an average fan-out of three or less, and no module holding half of the code. |
| Monolithic | One module holds 60% or more of the first-party code. |
| Flat | Few modules and few files. |
| Mixed | None of the signals above applies. |

## Architecture over time

With the `deep` profile, RepoDNA reconstructs modules and module dependencies at every Time
Machine snapshot by reading the files at that revision, so you can see how the structure
evolved. See [the Time Machine](time-machine.md).

## Findings

`architecture.cycle`, `architecture.file-cycle`, `architecture.concentration`,
`architecture.centrality`, `architecture.isolated-module`, and `architecture.unresolved`;
see [the rules reference](repository-dna.md#rules).
