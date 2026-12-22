# Change impact

Use the existing architecture snapshot to trace potentially affected source files,
tests, and modules. This is static impact evidence, not coverage or a guarantee
of runtime behavior.

~~~powershell
repodna impact . --changed crates/core/src/lib.rs --changed crates/api/src/routes.rs
repodna impact . --git-base HEAD~2 --max-depth 8 --format json
repodna impact report.repodna --changed src/config.ts --format markdown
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
the full base and head IDs. Rename detection is deliberately disabled and the
two paths appear as an addition and a deletion; an absent old path has no
guaranteed witness in the final graph. Use separate before/after artifacts if
you need to investigate prior dependency evidence. Git change detection performs no
checkout, fetch, write to the analyzed working tree, or source execution on
behalf of the impact query.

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

Defaults: 12 dependency hops and 500 displayed dependents/cyclic components
per view. Maximums: 64 hops, 4,096 changed paths/results, plus a separate
retained-output byte budget. JSON impact schema version 1 is independent of
the analyzed artifact version.
