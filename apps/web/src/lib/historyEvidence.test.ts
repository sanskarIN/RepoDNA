import { describe, expect, it } from "vitest";
import { recentMovementEvidence, recordedReleaseEvidence } from "./historyEvidence";

const from = "1".repeat(40);
const to = "2".repeat(40);
const tags = { fromTag: "v0.8", fromRevision: from, toTag: "v0.9", toRevision: to };
const movement = {
  revision: to, date: "2026-12-22T12:00:00Z", fromDirectory: "", toDirectory: "src",
  observedRenames: 1, witnesses: [{ from: "example.ts", to: "src/example.ts" }],
};
const coverage = { historyTruncated: true, projectionTruncated: false };

describe("captured history evidence", () => {
  it("uses exact revisions, source churn, and independently captured module samples", () => {
    const row = { ...tags, status: "observed", commits: 4, mergeCommits: 1, rankedCandidates: 1,
      paths: [{ path: "src/example.ts", commits: 2, churn: 16, witnessRevision: to }],
      moduleComparison: { status: "observed-sample", changedPaths: 1, rows: [
        { path: "", kind: "only-observed-before", before: { files: 2, bytes: 200 } },
      ] },
    };
    expect(recordedReleaseEvidence({ status: "partial", releaseWindows: [row] })).toMatchObject({
      state: "recorded", releases: [{
        ...tags, activity: { commits: 4, mergeCommits: 1, paths: [{ churn: 16, witness: to }] },
        module: { observations: [{ path: "", kind: "only-observed-before", after: null }] },
      }],
    });
  });

  it("never converts missing ancestry to zero or only-observed rows to created or deleted", () => {
    const unavailable = { ...tags, status: "missing-ancestry", moduleComparison: { status: "snapshot-missing" } };
    expect(recordedReleaseEvidence({ status: "partial", releaseWindows: [unavailable] })).toMatchObject({
      state: "recorded", releases: [{ status: "missing-ancestry", activity: null }],
    });
    expect(recordedReleaseEvidence({ status: "partial", releaseWindows: [{ ...unavailable, commits: 0 }] }).state)
      .toBe("invalid");
    expect(recordedReleaseEvidence({ status: "skipped" }).state).toBe("missing");
  });

  it("keeps exact complexity denominators separate without turning missing bodies into zero", () => {
    const before = { eligibleFiles: 8, selectedFiles: 4, analyzedFiles: 3, measuredFiles: 2,
      measuredFunctions: 3, cyclomaticTotal: 9, cyclomaticMax: 5 };
    const after = { eligibleFiles: 6, selectedFiles: 4, analyzedFiles: 4, measuredFiles: 0, measuredFunctions: 0 };
    const payload = { ...tags, status: "missing-ancestry",
      complexityComparison: { status: "observed-samples", before, after } };
    expect(recordedReleaseEvidence({ status: "partial", releaseWindows: [payload] })).toMatchObject({
      state: "recorded", releases: [{ activity: null, complexity: {
        state: "recorded", coverageDiffers: true,
        before: { analyzedFiles: 3, measuredFiles: 2, total: 9, largest: 5 },
        after: { analyzedFiles: 4, measuredFunctions: 0, total: null, largest: null },
      } }],
    });
    const ambiguous = { ...payload, complexityComparison: { status: "ambiguous-snapshot", before } };
    expect(recordedReleaseEvidence({ status: "partial", releaseWindows: [ambiguous] })).toMatchObject({
      releases: [{ complexity: { state: "recorded", status: "ambiguous-snapshot", after: null } }],
    });
    const inconsistent = { ...payload, complexityComparison: { status: "observed-samples", before,
      after: { ...after, cyclomaticTotal: 0, cyclomaticMax: 0 } } };
    expect(recordedReleaseEvidence({ status: "partial", releaseWindows: [inconsistent] })).toMatchObject({
      state: "recorded", releases: [{ complexity: { state: "invalid" } }],
    });
  });

  it("keeps exact-tag declaration counts and strips unknown raw requirement values", () => {
    const row = { ...tags, status: "missing-ancestry", dependencyComparison: {
      status: "observed", changedDeclarations: 1, changes: [
        { ecosystem: "cargo", manifest: "server/Cargo.toml", name: "serde", change: "changed",
          from: "private-before-value", to: "private-after-value" },
      ],
    } };
    const observed = recordedReleaseEvidence({ status: "partial", releaseWindows: [row] });
    expect(observed).toMatchObject({ state: "recorded", releases: [{ activity: null, dependencies: {
      state: "observed", total: 1, observations: [
        { ecosystem: "cargo", manifest: "server/Cargo.toml", name: "serde", change: "changed" },
      ],
    } }] });
    expect(JSON.stringify(observed)).not.toContain("private-before-value");

    const parse = (dependencyComparison?: unknown) => recordedReleaseEvidence({
      status: "partial", releaseWindows: [{ ...tags, status: "missing-ancestry", dependencyComparison }],
    });
    expect(parse()).toMatchObject({ releases: [{ dependencies: { state: "missing" } }] });
    expect(parse({ status: "observed", changedDeclarations: 0 })).toMatchObject({
      releases: [{ dependencies: { state: "observed", total: 0, observations: [] } }],
    });
    expect(parse({ status: "evidence-unavailable" })).toMatchObject({
      releases: [{ dependencies: { state: "unavailable", status: "evidence-unavailable" } }],
    });
  });

  it("retains declared scope changes without converting them to dependency resolution", () => {
    const row = { ...tags, status: "missing-ancestry", dependencyComparison: {
      status: "observed", changedDeclarations: 1, changes: [{
        ecosystem: "npm", manifest: "web/package.json", name: "test-tool", change: "changed",
        beforeScopes: ["runtime"], afterScopes: ["development"], sharedScopeRequirementsChanged: false,
      }],
    } };
    expect(recordedReleaseEvidence({ status: "partial", releaseWindows: [row] })).toMatchObject({
      releases: [{ dependencies: { state: "observed", observations: [{
        name: "test-tool", scope: { before: ["runtime"], after: ["development"], sharedChanged: false },
      }] } }],
    });
    const bad = { ...row, dependencyComparison: { ...row.dependencyComparison, changes: [{
      ...row.dependencyComparison.changes[0], sharedScopeRequirementsChanged: true,
    }] } };
    expect(recordedReleaseEvidence({ status: "partial", releaseWindows: [bad] })).toMatchObject({
      state: "recorded", releases: [{ dependencies: { state: "invalid" } }],
    });
  });

  it("isolates malformed declaration evidence while retaining the release record", () => {
    const valid = { ecosystem: "npm", manifest: "web/package.json", name: "@scope/pkg", change: "added" };
    for (const evidence of [
      { status: "observed", changedDeclarations: 1, changes: [{ ...valid, manifest: "../package.json" }] },
      { status: "observed", changedDeclarations: 1, changes: [{ ...valid, name: "x".repeat(513) }] },
      { status: "observed", changedDeclarations: 1, changes: [{ ...valid, ecosystem: "other" }] },
      { status: "observed", changedDeclarations: 1, changes: [{ ...valid, change: "injected" }] },
      { status: "observed", changedDeclarations: 2, changes: [valid, { ...valid, name: "@SCOPE/PKG" }] },
      { status: "observed", changedDeclarations: 201, changes: Array(201).fill(valid) },
      { status: "observed", changes: [] },
      { status: "limit-exceeded", changedDeclarations: 0 },
    ]) {
      expect(recordedReleaseEvidence({ status: "partial", releaseWindows: [
        { ...tags, status: "missing-ancestry", dependencyComparison: evidence },
      ] })).toMatchObject({ state: "recorded", releases: [{
        fromRevision: from, toRevision: to, dependencies: { state: "invalid" },
      }] });
    }
  });

  it("retains literal movement witnesses and distinguishes missing and invalid evidence", () => {
    expect(recentMovementEvidence({ windowDays: 30, directoryMovements: { ...coverage, groups: [movement] } })).toMatchObject({
      state: "recorded", historyTruncated: true, groups: [{ from: "", to: "src", revision: to,
        witnesses: [{ oldPath: "example.ts", newPath: "src/example.ts" }] }],
    });
    expect(recentMovementEvidence({ windowDays: 30 })).toEqual({ state: "missing" });
    expect(recentMovementEvidence({ windowDays: 30, directoryMovements: {
      ...coverage, groups: [{ ...movement, witnesses: [{ from: "outside/a.ts", to: "src/a.ts" }] }],
    } })).toEqual({ state: "invalid" });
  });
});
