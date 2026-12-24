import { describe, expect, it } from "vitest";
import { decodeImpactReport, MAX_IMPACT_REPORT_BYTES, parseImpactJson, readImpactReport } from "./impactReport";

const base = "1".repeat(40);
const head = "2".repeat(40);
const row = { path: "src/fee.ts", observation: "in-inventory", module: null };
const projected = {
  seeds: 1, matched: 1, potentialTests: 1, depthLimited: false, omitted: 0, byteLimited: false,
  cycles: [], cyclesOmitted: 0,
  dependents: [{
    id: "test/fee.test.ts", seed: row.path, distance: 1, kind: "direct", confidence: "high",
    potentialTest: true, witness: [{
      from: "test/fee.test.ts", to: row.path, confidence: "high", kind: "import",
      line: 7, supportingFileEdges: null,
    }],
  }],
};
const sample = () => ({
  schemaVersion: 1, revision: null,
  architectureStatus: "analyzed", structureStatus: "analyzed", fileEdgesTruncated: false,
  structureTruncated: false, rejectedRecords: 0, methodology: "Recorded edges only.",
  options: { maxDepth: 12, maxResults: 500 }, changes: [row],
  changeSource: { kind: "explicit" }, files: structuredClone(projected),
  modules: { ...projected, seeds: 0, matched: 0, potentialTests: 0, dependents: [] },
});

describe("change impact v1 import", () => {
  it("supports explicit v1 with exact dependency direction and line", () => {
    const report = decodeImpactReport(sample());
    expect(report.changeSource.kind).toBe("explicit");
    expect(report.files.dependents[0]?.steps[0]).toEqual(projected.dependents[0]?.witness[0]);
  });

  it("supports legacy Git v1 and the additive Git rename metadata", () => {
    const d = sample();
    expect(decodeImpactReport({ ...d, revision: head,
      changeSource: { kind: "git", baseCommit: base, headCommit: head } }).changeSource)
      .toMatchObject({ kind: "git", records: null, renameDetection: null });
    const added = { kind: "git", baseCommit: base, headCommit: head,
      records: [{ kind: "renamed", oldPath: "src/old.ts", newPath: row.path, similarity: 97 }],
      renameDetection: { similarityThresholdPercent: 50, inexactCandidateLimit: 256,
        inexactPhaseCompletion: "unknown", absenceProvesNoRename: false },
    };
    const changes = [row, { path: "src/old.ts", observation: "unobserved", module: null }];
    expect(decodeImpactReport({ ...d, revision: head, changes, changeSource: added }).changeSource)
      .toEqual(added);
    expect(() => decodeImpactReport({ ...d, revision: head, changeSource: added }))
      .toThrow("Git records disagree with query paths");
    expect(() => decodeImpactReport({ ...d, revision: base, changes, changeSource: added }))
      .toThrow("HEAD does not match");
  });

  it("rejects impossible witness endpoints, depth, totals and untrusted paths", () => {
    const d = sample();
    const witness = d.files.dependents[0]?.witness[0];
    if (!witness) throw new Error("Fixture must have a witness");
    witness.to = "src/elsewhere.ts";
    expect(() => decodeImpactReport(d)).toThrow("witness chain");
    expect(() => decodeImpactReport({ ...sample(), options: { maxDepth: 65, maxResults: 1 } }))
      .toThrow("depth limit");
    expect(() => decodeImpactReport({ ...sample(), files: { ...projected, omitted: 1 } }))
      .toThrow("dependent totals");
    expect(() => decodeImpactReport({ ...sample(), changes: [{ ...row, path: "../private" }] }))
      .toThrow("changed file path");
    expect(() => decodeImpactReport({ ...sample(), schemaVersion: 2 })).toThrow("version 1");
  });

  it("checks potential test totals without treating omitted rows as visible", () => {
    const d = sample();
    expect(decodeImpactReport({
      ...d, files: { ...d.files, matched: 3, omitted: 2, potentialTests: 2 },
    }).files.potentialTests).toBe(2);
    expect(() => decodeImpactReport({ ...d, files: { ...d.files, potentialTests: 0 } }))
      .toThrow("test totals");
    expect(() => decodeImpactReport({
      ...d, files: { ...d.files, matched: 2, omitted: 1, potentialTests: 2,
        dependents: d.files.dependents.map((row) => ({ ...row, potentialTest: false })) },
    })).toThrow("test totals");
    expect(() => decodeImpactReport({ ...d, modules: { ...d.modules, matched: 1, omitted: 1, potentialTests: 1 } }))
      .toThrow("test totals");
  });

  it("rejects a repeated-node witness while preserving separately recorded cycles", () => {
    const d = sample();
    const item = d.files.dependents[0]!;
    const edge = item.witness[0]!;
    d.files.dependents[0] = { ...item, kind: "transitive", distance: 3, witness: [
      { ...edge, to: "src/other.ts" },
      { ...edge, from: "src/other.ts", to: item.id },
      edge,
    ] };
    expect(() => decodeImpactReport(d)).toThrow("witness chain");
  });

  it("bounds ignored nested data without mistaking quoted syntax for containers", () => {
    const escaped = 'Quoted \" braces ' + "[".repeat(50);
    expect(parseImpactJson(JSON.stringify({ escaped }))).toEqual({ escaped });
    expect(() => parseImpactJson('{"ignored":' + "[".repeat(24) + "0" + "]".repeat(24) + "}"))
      .toThrow("JSON nesting exceeds");
  });

  it("rejects oversized files before a local read", async () => {
    const file = { size: MAX_IMPACT_REPORT_BYTES + 1 } as File;
    await expect(readImpactReport(file, new AbortController().signal)).rejects.toThrow("32 MiB");
  });
});
