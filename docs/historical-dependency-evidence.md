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
