# Historical dependency evidence

The Time Machine counts distinct external packages declared by supported
manifests in each sampled Git revision. It does not count lockfile entries,
evaluate package-manager scripts, inspect the live registry, or turn a
declared version requirement into a resolved version or vulnerability claim.

Git tree paths and blob identities are read without switching the working tree.
An unchanged manifest inventory reuses the previous complete analysis even if
unrelated files or lockfiles changed. The inventory has explicit limits:
128 manifest paths, 512 KiB per file, and 4 MiB total. Unsupported manifest
formats are outside this analysis. Any supported path that cannot be read or
parsed, symlink/ambiguous path, byte or count limit, or unresolved explicit
workspace inheritance makes the count unavailable rather than zero. A verified
empty supported inventory is zero, not proof that an ecosystem has no
dependencies. The artifact's existing optional snapshot field and notes carry
the distinction. Cargo workspace inheritance uses the existing lexical lookup;
it does not evaluate membership globs, excludes, or Cargo metadata.

The recent history view compares the latest analyzed commit with its selected
older committed endpoint. Changes are attributed to the declaring manifest,
including manifests removed since that revision, and do not incorporate local
uncommitted file contents. A uniquely removed and uniquely introduced manifest
with matching Git object identifier and file mode is compared at the new path.
This does not infer moved-and-edited files, copy/rename intent, or propagation
of ambiguous duplicate objects. Unparseable comparison endpoints do not produce
a fabricated package removal. Multiple requirements for one package in the
same manifest are compared as an order-independent set; independently changing
scope while preserving the same requirements is outside this report.

The Time Machine samples using the range of observed Git timestamps but orders
the resulting snapshots by history position. Backdated commits do not invalidate
date lookup, and the first/current commit selection still follows history order.

## Native replay on Windows

Use a newly built candidate binary and optionally a pinned baseline built
using the same Cargo profile. Run the correctness smoke before larger trials.

```powershell
cargo test --locked -p repodna-dependencies -p repodna-evolution -p repodna-engine
cargo build --locked --release -p repodna-cli
python -B benchmarks/history_dependency_evidence.py target/release/repodna.exe E:/Projects/RepoDNA-history-smoke
python -B benchmarks/history_dependency_evidence.py target/release/repodna.exe E:/Projects/RepoDNA-history-comparison --before E:/path/to/baseline/repodna.exe --files 1000 10000 50000 100000
```

Use only a fresh output directory on E:. The harness creates deterministic Git
fixtures and never modifies existing checkouts. It pins the HEAD and confirms
the deliberately dirty worktree is unchanged by each analysis. It records the
exact artifact/executable SHA256, correctness projections, CLI elapsed time and
sampled CLI working set. First launch and repeats do not flush the OS cache; do
not label them storage cold/warm timings. The memory guard requires at least
2,560 MiB to launch and aborts its own CLI below 2,048 MiB. Large trials are not
evidence of scalability unless they actually complete.

## Historical directory movement evidence

Recent history groups recorded file rename pairs by Git commit and by their
immediate source and destination directories. It uses the HEAD author's date
as the end of the window, and examines captured commits by timestamp without
stopping at a backdated commit. Copies and unrelated adds or deletes are not
movement evidence. Neither a single move nor multiple files between two
directories establish that Git tracked a directory rename.

Local JSON includes the full captured commit ID and up to six ordered endpoint
pairs per group. The projection retains at most 4,096 distinct admitted file
rename pairs and 32 groups; capture and projection limitations are separate.
The Share and Public privacy presets omit this additional historical path
evidence. A missing row is not proof that no move happened.

## Recorded activity between release tags

The last three adjacent version-tag windows are compared in recorded tag-date
order. The graph uses only captured parent links: for each pair it compares
commits reachable from the later tag but not from the earlier one, after
establishing that the earlier tag is an ancestor. Missing required ancestors
or tag endpoints, reordered/diverged tags, and work limits have distinct
unavailable results, never a fabricated zero. An observed window is scoped
to the captured graph (not proof of complete repository history).

Paths are ranked by captured commits touching them, then recorded line
insertions plus deletions, then path. This is recorded activity, not a defect
or risk score. Recorded rename destinations are paths, not stable file
identities. Merge ancestry counts, but the history capture contains no
merge-specific file changes. Each window retains at most 20 paths and one
deterministic commit witness per path. Limits are 20,000 captured commits,
100,000 scanned parent links per traversal, and 100,000 change records per
comparison. Share and Public exports omit these additional historical paths.

Historical module comparison is a separate endpoint observation. It requires
exact sampled commit IDs and reconstructed module inventories at both tags;
it does not compare arbitrary nearby snapshots. Module file and byte counts
cover the eligible source reconstruction only. Named paths seen at only one
endpoint are not proved created or deleted; split, merge and rename identity,
runtime complexity, and architecture outside the captured subset are unknown.
An input endpoint allows up to 2,000 module rows, with the largest 30 recorded
size differences retained. Release window evidence already stays local under
the sharing privacy presets.

Deep historical snapshot reconstruction can also record lexical function
complexity using the already-read Git blob for each selected source path.
Counts distinguish files eligible after existing format/size/category filters,
selected under the historical source cap, actually analyzed, and containing a
measured function. A missing reading is not zero. Release comparisons show
both exact endpoint samples with their own denominators, not an inferred
same-file change, per-module blame, or repository-wide complexity signal.

#### Release-tag dependency changes

A release window can include the declaration changes between its two exact
sampled tag commits. It reuses the bounded manifest observations already
produced while sampling and does not fetch or parse unsampled tags. A
partial inventory cannot establish absence or removal. The observation
compares declarations only: it does not attest to versions selected by
package managers, transitive dependency graphs, or the contents of
registries. Package names and manifest paths stay in local release evidence,
raw requirement strings are not part of the release output, and only the
first 200 rows are retained alongside the full observed difference count.
Across at most four tag endpoints, retention charges up to 4 MiB for normalized
declaration and identity evidence (including string/vector capacity and
structural allowance). No raw manifest blobs are retained, and any endpoint
omitted by the shared budget stays unknown rather than supplying an empty set.

Release evidence also preserves declared scope at each endpoint (for example,
runtime versus development). Scope-only movement is a change even if the
literal requirement is identical. A separate boolean records whether a
literal requirement set changed within a scope present at both endpoints;
it exposes no literal. Scope describes manifest declarations, not actual
runtime activation or package installation. The older recent-window
requirement-union comparison remains unchanged.
