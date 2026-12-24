import { describe, expect, it } from "vitest";
import type { LockfileRecord } from "@repodna/schema";
import { filterEvidenceEdges, listEvidenceFiles, lockfileEvidence } from "./lockfileEvidence";

function lockfile(ecosystem: "cargo" | "npm" = "cargo", path = ecosystem === "cargo" ? "Cargo.lock" : "package-lock.json"): LockfileRecord {
  return { ecosystem, path, packages: 2, status: "parsed" };
}

describe("captured dependency relationship reviewer", () => {
  it("uses Cargo row identity instead of inferring a node from a name", () => {
    const data = { status: "observed", nodes: [
      { row: 1, name: "client", version: "0.0.1" },
      { row: 2, name: "leaf", version: "1.0.0" },
      { row: 3, name: "leaf", version: "2.0.0" },
    ], edges: [
      { fromRow: 1, name: "leaf", sourceQualified: false, target: { kind: "ambiguous" } },
      { fromRow: 1, name: "leaf", version: "1.0.0", sourceQualified: true, target: { kind: "resolved", row: 2 } },
      { fromRow: 1, name: "missing", sourceQualified: false, target: { kind: "unobserved" } },
    ], note: "not shown https://private.invalid" };
    const result = lockfileEvidence({ ...lockfile(), cargoProvenance: data });
    expect(result).toMatchObject({ status: "observed", edges: [
      { state: "ambiguous", observed: null },
      { state: "recorded", observed: "#2 leaf 1.0.0", sourceQualified: true },
      { state: "not-observed", observed: null },
    ] });
    expect(JSON.stringify(result)).not.toContain("private.invalid");
    const bad = { ...data, nodes: [data.nodes[0], data.nodes[0], data.nodes[2]] };
    expect(lockfileEvidence({ ...lockfile(), cargoProvenance: bad }).status).toBe("invalid");
  });

  it("shows only recorded npm locations and preserves placement uncertainty", () => {
    const from = "node_modules/client";
    const data = { status: "observed", edges: [
      { from, name: "leaf", scope: "runtime", placement: { kind: "observed", location: "node_modules/leaf" } },
      { from, name: "linked", scope: "optional", placement: { kind: "linked-unknown", location: "node_modules/linked" } },
      { from, name: "peer", scope: "peer", placement: { kind: "peer-not-evaluated" } },
      { from, name: "flag", scope: "development", placement: { kind: "conflicting-scopes" } },
    ] };
    expect(lockfileEvidence({ ...lockfile("npm"), npmProvenance: data })).toMatchObject({ status: "observed", edges: [
      { observed: "node_modules/leaf", state: "recorded" },
      { observed: "node_modules/linked", state: "linked-unknown" },
      { observed: null, state: "peer-not-evaluated" },
      { observed: null, state: "conflicting-scopes" },
    ] });
    const unsafe = { status: "observed", edges: [
      { from, name: "bad", scope: "runtime", placement: { kind: "observed", location: "../../guessed" } },
    ] };
    expect(lockfileEvidence({ ...lockfile("npm"), npmProvenance: unsafe }).status).toBe("invalid");
  });

  it("distinguishes unsupported, unavailable, not-recorded and empty observed reports", () => {
    expect(lockfileEvidence(lockfile("npm", "yarn.lock")).status).toBe("unsupported");
    expect(lockfileEvidence(lockfile()).status).toBe("not-recorded");
    const redacted = lockfileEvidence({
      ...lockfile("npm"), npmProvenance: { status: "unavailable", reason: "https://private.invalid/x" },
    });
    expect(redacted.status).toBe("unavailable");
    expect(JSON.stringify(redacted)).not.toContain("private.invalid");
    expect(lockfileEvidence({ ...lockfile(), cargoProvenance: { status: "observed", nodes: [], edges: [] } }))
      .toMatchObject({ status: "observed", edges: [] });
  });

  it("counts only kinds of captured Go checksum rows, with no module paths or digests in the view model", () => {
    const go: LockfileRecord = { ecosystem: "go", path: "go.sum", packages: 0, status: "parsed" };
    const records = [
      { module: "example.org/a", version: "v1.0.0", archive: true, manifest: true, digest: "secret" },
      { module: "example.org/a", version: "v1.3.0", archive: true, manifest: false },
      { module: "example.org/b", version: "v2.0.0", archive: false, manifest: true },
    ];
    const file = (rows: unknown[]) => ({ ...go, goChecksums: { status: "observed", records: rows } });
    expect(lockfileEvidence(file(records))).toEqual({ status: "checksum-only", kinds: {
      total: 3, archiveOnly: 1, manifestOnly: 1, both: 1,
    } });
    expect(lockfileEvidence(file([records[0], records[0]])).status).toBe("invalid");
    expect(lockfileEvidence(file([{ ...records[0], archive: false, manifest: false }])).status).toBe("invalid");
    expect(lockfileEvidence(go).status).toBe("not-recorded");
  });

  it("filters literal observations before sorting and preserves the original order", () => {
    const result = lockfileEvidence({ ...lockfile("npm"), npmProvenance: { status: "observed", edges: [
      { from: "", name: "zeta", scope: "runtime", placement: { kind: "observed", location: "node_modules/zeta" } },
      { from: "", name: "alpha", scope: "runtime", placement: { kind: "unobserved" } },
      { from: "", name: "beta", scope: "runtime", placement: { kind: "observed", location: "node_modules/beta" } },
    ] } });
    if (result.status !== "observed") throw new Error("Expected captured relationships");
    const rows = (request: string, state: string, order: "recorded" | "request" | "status") =>
      filterEvidenceEdges(result.edges, request, state, order).map((row) => row.requested);
    expect(rows("", "recorded", "request")).toEqual(["beta", "zeta"]);
    expect(rows("node_modules/beta", "all", "status")).toEqual(["beta"]);
    expect(rows("", "all", "recorded")).toEqual(["zeta", "alpha", "beta"]);
  });

  it("retains Python package alternatives and unpinned state without exporting source or marker strings", () => {
    const python: LockfileRecord = { ecosystem: "pypi", path: "sub/pylock.release candidates.toml",
      packages: 3, status: "parsed" };
    const raw = { status: "observed", packages: [
      { name: "lib-a", version: "1.2.0", hasUnresolvedConstraints: true, marker: "private marker" },
      { name: "lib-a", version: "2.2.0", hasUnresolvedConstraints: true, url: "https://private.invalid" },
      { name: "local-lib", hasUnresolvedConstraints: false, source: "private source" },
    ] };
    expect(lockfileEvidence({ ...python, pythonLock: raw })).toEqual({
      status: "python-inventory", withAlternatives: 1, unpinned: 1, constrained: 2,
      packages: [
        { name: "lib-a", version: "1.2.0", constraint: true, alternatives: 2 },
        { name: "lib-a", version: "2.2.0", constraint: true, alternatives: 2 },
        { name: "local-lib", version: null, constraint: false, alternatives: 1 },
      ],
    });
    expect(lockfileEvidence({ ...python, status: "failed", pythonLock: {
      status: "unavailable", reason: "Unsupported Python lock version",
    } }).status).toBe("unsupported");
    expect(lockfileEvidence({ ...python, pythonLock: { status: "observed", packages: [
      { name: "lib", version: "https://private.invalid/v1", hasUnresolvedConstraints: false },
    ] } }).status).toBe("invalid");
    expect(lockfileEvidence({ ...python, path: "poetry.lock" }).status).toBe("unsupported");
  });

  it("bounds file choices and suppresses ambiguous local keys", () => {
    expect(listEvidenceFiles([lockfile(), lockfile()])).toMatchObject({ files: [], excluded: 2 });
    const rows = Array.from({ length: 513 }, (_, i) => lockfile("cargo", i + "/Cargo.lock"));
    expect(listEvidenceFiles(rows).outside).toBe(1);
  });
});
