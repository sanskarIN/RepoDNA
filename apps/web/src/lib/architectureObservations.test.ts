import { describe, expect, it } from "vitest";
import { decodeArchitectureObservation, readArchitectureObservation } from "./architectureObservations";

const moduleRow = {
  module: "private/source-module", inboundNeighbors: 1, outboundNeighbors: 2,
  internalOutgoing: 1, crossModuleOutgoing: 3, unknownTargetOutgoing: 1,
  internalShareOfMappedOutgoing: { numerator: 1, denominator: 4 },
};
const fixture = () => ({
  schemaVersion: 1,
  sourceKind: "local_directory",
  graph: {
    schemaVersion: 1, status: "partial", architectureStatus: "analyzed", structureStatus: "partial",
    fileEdgesTruncated: true, structureTruncated: false, unresolvedImports: 2,
    distinctFilePairs: 6, unmappedSourcePairs: 1, modules: [moduleRow],
  },
  workspace: {
    schemaVersion: 1, architectureStatus: "analyzed", status: "observedDeclarations", tool: "cargo-workspace",
    manifest: "private/Cargo.toml", exclusionsEvaluated: false,
    roots: [{ status: "patternCandidateAmbiguous", selector: "private/*", root: "private/root", cargoExclusion: "unknown" },
      { status: "exactDeclarationWithPackageModule", cargoExclusion: "matchesRecordedExclusion" }],
  },
  cargoStatus: "captured",
  cargoBindings: { coverage: "recordedCandidates", truncated: false, declarationsWithoutObservedSource: 1,
    rows: [
      { name: "hidden-package", sourceManifest: "private/source", observation: { recordedCandidate: {
        manifest: "private/target/Cargo.toml", module: "private/target",
      } } },
      { observation: "directLocatorUnavailable" },
    ],
  },
});

describe("local architecture observation viewer", () => {
  it("reports raw evidence, ratio denominators and absence without retaining locator paths", () => {
    const parsed = decodeArchitectureObservation(fixture());
    expect(parsed.graph).toMatchObject({ distinctPairs: 6, unmappedPairs: 1,
      modules: [{ ordinal: 1, name: null, internal: 1, cross: 3, unknown: 1,
        fraction: { numerator: 1, denominator: 4 } }],
    });
    expect(parsed.workspace.declarations.patternCandidateAmbiguous).toBe(1);
    expect(parsed.workspace.exclusions.matchesRecordedExclusion).toBe(1);
    expect(parsed.cargo.bindings?.results.recordedCandidate).toBe(1);
    expect(parsed.cargo.bindings?.results.directLocatorUnavailable).toBe(1);
    expect(JSON.stringify(parsed)).not.toMatch(/private\/|hidden-package/u);
  });

  it("rejects ratios that include unknown targets and mismatched totals", () => {
    const input = fixture();
    expect(() => decodeArchitectureObservation({
      ...input, graph: { ...input.graph, modules: [{ ...moduleRow,
        internalShareOfMappedOutgoing: { numerator: 1, denominator: 5 } }] },
    })).toThrow("mapped outgoing denominator");
    expect(() => decodeArchitectureObservation({
      ...input, graph: { ...input.graph, distinctFilePairs: 8 },
    })).toThrow("graph coverage and totals disagree");
  });

  it("preserves captured-vs-unavailable distinctions for saved artifacts", () => {
    const input = fixture();
    expect(() => decodeArchitectureObservation({ ...input, sourceKind: "saved_artifact" }))
      .toThrow("non-local Cargo capture");
    expect(decodeArchitectureObservation({ ...input, sourceKind: "saved_artifact",
      cargoStatus: "unavailable", cargoBindings: null,
    }).cargo).toEqual({ capture: "unavailable", bindings: null });
  });

  it("shows only bounded local npm summaries and rejects non-sibling captures", () => {
    const report = fixture();
    const npm = {
      status: "recorded",
      method: "never display this source sentence",
      pairs: [
        { manifest: "private folder/package.json", observedLock: "private folder/package-lock.json",
          competingCoverage: "unknownOutsideObservedInputs", coverage: { status: "recorded",
            rows: [{ dependency: "@private/dependency", scope: "runtime", outcome: "sameRecordedRequest",
              request: "never display this raw request" }] } },
        { manifest: "other/package.json", observedLock: null, competingCoverage: "multipleLocksObserved",
          coverage: { status: "ambiguousLockInputs" } },
      ],
    };
    const parsed = decodeArchitectureObservation({ ...report, npmDeclarationPairs: npm });
    expect(parsed.npm.pairs.map((pair) => [pair.competing, pair.outcomes.sameRecordedRequest])).toEqual([
      ["unknownOutsideObservedInputs", 1], ["multipleLocksObserved", 0],
    ]);
    expect(JSON.stringify(parsed.npm)).not.toMatch(/private|never display/u);
    expect(() => decodeArchitectureObservation({ ...report, sourceKind: "saved_artifact",
      cargoStatus: "unavailable", cargoBindings: null, npmDeclarationPairs: npm })).toThrow(/non-local npm capture/u);
    const unsafe = { ...npm, pairs: [{ ...npm.pairs[0], observedLock: "other/package-lock.json" }] };
    expect(() => decodeArchitectureObservation({ ...report, npmDeclarationPairs: unsafe })).toThrow(/exact sibling/u);
  });

  it("rejects oversize local files before reading", async () => {
    const file = { size: 16 * 1024 * 1024 + 1 } as File;
    await expect(readArchitectureObservation(file, new AbortController().signal)).rejects.toThrow("16 MiB");
  });
});
