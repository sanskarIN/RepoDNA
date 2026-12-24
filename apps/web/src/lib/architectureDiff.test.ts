import { describe, expect, it } from "vitest";
import { ARCHITECTURE_DIFF_MAX_BYTES, decodeArchitectureDiff, readArchitectureDiff } from "./architectureDiff";

const full = {
  architecture: "analyzed", structure: "analyzed", fileEdgesTruncated: false,
  structureTruncated: false, unresolvedImports: 0,
};
const partial = { ...full, architecture: "partial", unresolvedImports: 1 };
const totals = {
  recordedOnBoth: 0, recordedEvidenceChanged: 0, recordedOnlyBefore: 0,
  recordedOnlyAfter: 0, notObservedBefore: 0, notObservedAfter: 1,
};
const high = {
  records: 1, weakest: "high", strongest: "high", confidenceCounts: [0, 0, 0, 1],
  moduleSupport: 0, firstSourceLine: 3,
};
const edge = {
  from: "src/壱.ts", to: "src/二.ts", fileKind: "import", before: high, after: null,
  disposition: "notObservedAfter",
};
const report = () => ({
  schemaVersion: 1, beforeCoverage: full, afterCoverage: partial, totals,
  edges: [edge], outputTruncated: false,
  method: "Directed static evidence from recorded snapshots; absence never proves deletion or runtime behavior.",
});

describe("offline architecture comparison import", () => {
  it("keeps direction and distinguishes incomplete non-observation from observed-only", () => {
    const parsed = decodeArchitectureDiff(report());
    expect(parsed.afterCoverage.incomplete).toBe(true);
    expect(parsed.edges[0]).toMatchObject({ from: edge.from, to: edge.to,
      disposition: "notObservedAfter", before: { firstSourceLine: 3 }, after: null });
    const available = { ...report(), afterCoverage: full,
      totals: { ...totals, notObservedAfter: 0, recordedOnlyBefore: 1 },
      edges: [{ ...edge, disposition: "recordedOnlyBefore" }] };
    expect(decodeArchitectureDiff(available).afterCoverage.incomplete).toBe(false);
    expect(() => decodeArchitectureDiff({ ...available, afterCoverage: partial })).toThrow("observation disagrees");
  });

  it("treats a moved source line as the same evidence and distinguishes opposite directions", () => {
    const d = report();
    const opposite = { ...edge, from: edge.to, to: edge.from, before: null,
      after: high, disposition: "recordedOnlyAfter" };
    const edges = [{ ...edge, after: { ...high, firstSourceLine: 44 },
      disposition: "recordedOnBoth" }, opposite];
    const both = { ...d, totals: { ...totals, notObservedAfter: 0, recordedOnBoth: 1, recordedOnlyAfter: 1 },
      edges };
    expect(decodeArchitectureDiff(both).edges).toHaveLength(2);
    expect(() => decodeArchitectureDiff({ ...both, edges: [edges[0], edges[0]] })).toThrow("duplicate directed");
  });

  it("accepts null or the older zero marker on file evidence without asserting a line", () => {
    const d = report();
    for (const line of [null, 0]) {
      expect(decodeArchitectureDiff({ ...d, edges: [{ ...edge,
        before: { ...high, firstSourceLine: line },
      }] }).edges[0]?.before?.firstSourceLine).toBeNull();
    }
    expect(() => decodeArchitectureDiff({ ...d, edges: [{ ...edge, fileKind: null,
      before: { ...high, firstSourceLine: 0 },
    }] })).toThrow("inconsistent evidence");
    expect(() => decodeArchitectureDiff({ ...d, edges: [{ ...edge,
      before: { ...high, firstSourceLine: -1 },
    }] })).toThrow("source line");
  });

  it("checks evidence counts, presence, row totals and truncation", () => {
    const d = report();
    const shortened = { ...d, totals: { ...totals, notObservedAfter: 2 }, outputTruncated: true };
    expect(decodeArchitectureDiff(shortened)).toMatchObject({ expected: 2, outputTruncated: true });
    expect(() => decodeArchitectureDiff({ ...shortened, outputTruncated: false })).toThrow("disagree with totals");
    expect(() => decodeArchitectureDiff({ ...d, edges: [{ ...edge, before: { ...high,
      confidenceCounts: [1, 0, 0, 1] } }] })).toThrow("inconsistent evidence");
    expect(() => decodeArchitectureDiff({ ...d, beforeCoverage: { ...full, architecture: "skipped" } }))
      .toThrow("observations contradict coverage");
    expect(() => decodeArchitectureDiff({ ...d, schemaVersion: 9 })).toThrow("schema version 1");
  });

  it("reads a selected local JSON blob and rejects oversized files before reading", async () => {
    const signal = new AbortController().signal;
    const f = new File([JSON.stringify(report())], "comparison.json");
    await expect(readArchitectureDiff(f, signal)).resolves.toMatchObject({ expected: 1 });
    await expect(readArchitectureDiff({ size: ARCHITECTURE_DIFF_MAX_BYTES + 1 } as File, signal))
      .rejects.toThrow("16 MiB");
  });
});
