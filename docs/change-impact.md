# Change impact

Use the existing architecture snapshot to trace potentially affected source files,
tests, and modules. This is static impact evidence, not coverage or a guarantee
of runtime behavior.

~~~powershell
repodna impact . --changed crates/core/src/lib.rs --changed crates/api/src/routes.rs
repodna impact . --git-base HEAD~2 --max-depth 8 --format json
repodna impact report.repodna --changed src/config.ts --format markdown
repodna impact report.repodna --changed src/config.ts --format csv
repodna impact report.repodna --changed src/config.ts --format html > impact.html
~~~

Use repository-relative paths. The explicit option accepts forward or backward
slashes and normalizes lexical dot segments; it never opens a changed path.
Match the path case recorded by the analyzer. Repeat the option to combine
changes. Explicit paths also work for an artifact, archive, or saved scan.

Git mode compares the two **committed trees** (not their merge base). It
requires the local repository root, resolves `HEAD` to an exact commit, and
checks worktree cleanliness and HEAD at the entry and exit checkpoints. A
staged or unstaged change or untracked non-ignored file detected at either
checkpoint fails. The scan reads the working tree, not an immutable Git tree;
short-lived changes between checks can go undetected. Keep the worktree
unchanged while scanning. The output records
the full base and head IDs and additive, deterministically ordered Git
`changeSource.records` in JSON (impact schema version 1 is unchanged).
Identified renames include `oldPath`, `newPath` and Git's `similarity`
percentage, a content heuristic rather than runtime confidence. Git uses a
50% similarity threshold and a 256-candidate limit for exhaustive inexact
matching; exact matches may still be reported above the limit. JSON
`changeSource.renameDetection` and human output disclose that inexact phase
completion is unknown and the absence of a rename record proves nothing.
Unmatched additions and deletions remain separate, copies are not inferred and normally
appear as additions. No directory rename is inferred.

Both rename endpoints retain current-graph observations for compatibility.
The old path is usually unobserved; an old name still referenced in HEAD is
only HEAD evidence, not proof it represents the same file as in the baseline.
The analysis does not read a baseline graph or invent old reverse
dependencies. Use separate before/after artifacts to inspect prior
dependency evidence. Git change detection performs no checkout, remote fetch,
write to the analyzed working tree, or source execution. Partial clones must
already have the objects needed for the selected comparison; the query does
not fetch missing promisor objects. Use a fully materialized local checkout
when required objects are unavailable.

Output notes:

- File and module views reuse the exact recorded graphs; module seeds require
  an explicit artifact mapping and no directory guess. A file can be present,
  named only by an edge, or unobserved. An unobserved path is not automatically
  identified as deleted.
- Each dependent gets one deterministic shortest witness, choosing first by
  lexical seed/edge order when tied. Multiple paths and causes can exist. The
  witness preserves original import directions and source lines where known.
  Reported confidence is the weakest recorded link, not runtime confidence.
- Cyclic components intersect seeds or visited dependents. Components are
  computed over the complete captured graph, so some members can lie beyond
  the traversal distance. Members are lexically ordered, not a cycle trace.
- Tests are artifacts explicitly classified as first-party tests, not runtime
  test coverage. Do not assume a test is unnecessary if it is absent.
- Check architecture and structure status, unobserved changes, graph
  truncation, rejected records, and depth/result/byte limits before comparing
  findings. Empty findings in a partial or skipped graph are not an
  all-clear. Dynamic dispatch, generated code, and unresolved imports may
  be missing.
- Native CLI integrates with the portable artifact without changing its
  schema. This version does not add desktop or browser UI or automatic
  historical graph comparison.

### Standalone HTML

Use `--format html` to view the same impact evidence as the terminal and
Markdown report in a browser. The file is self-contained and uses no remote
scripts, fonts, styles or images. It retains the coverage and scope
limitations; save it outside the analyzed checkout when reporting a clean Git
range. The report remains local unless you share it. It can include
repository-relative paths, so inspect it before you do.

### CSV witness export

`--format csv` exports UTF-8 comma-separated rows with a fixed header and CRLF line endings.
Filter on `record=witness` for one row per recorded edge of each dependent's selected shortest
witness. `view` distinguishes files from modules; `edge_index` starts at one, and `from` depends on
`to`. `confidence` is the dependent witness's weakest-link confidence; `edge_confidence` is the
current edge's recorded confidence. Missing line numbers, edge mechanisms or module weights
are blank, not zero. The `message` rows contain report scope, incomplete evidence and limit
information and are not graph records. An empty witness set does not establish no impact.

CSV retains the engine's existing depth and result limits and fails without printing any
report if the encoded export would exceed 32 MiB; retry with smaller limits. CSV text cells
that could be treated as spreadsheet formulas receive a leading apostrophe. Use
`--format json` for unchanged identifiers, the typed change provenance, and cycle summaries.

Defaults: 12 dependency hops and 500 displayed dependents/cyclic components
per view. Maximums: 64 hops, 4,096 changed paths/results, plus a separate
retained-output byte budget. JSON impact schema version 1 is independent of
the analyzed artifact version.
