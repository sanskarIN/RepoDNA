import { describe, expect, it } from "vitest";
import type { Evidence, Finding } from "@repodna/schema";
import { MAINTENANCE_RULE, maintenanceCoverage, selectMaintenanceLeads } from "./maintenanceLeads";

const metric = (name: string, value: number, threshold?: number): Evidence => ({
  kind: "metric", metric: name, value, threshold,
});

function finding(id = "signal-1", evidence: Evidence[] = [
  metric("git.file.recent-commits", 6, 3),
  metric("quality.function.cyclomatic", 11, 11),
  metric("architecture.observed-direct-source-importers", 3),
  metric("architecture.observed-direct-test-importers", 2),
  { kind: "file", path: "src/logic.rs", line: 4, endLine: 8, note: "Recorded function range." },
]): Finding {
  return {
    id, rule: MAINTENANCE_RULE, category: "maintainability", confidence: "medium", severity: "attention",
    title: "Review frequently changed source", summary: "", rationale: "", method: "",
    paths: ["src/logic.rs"], evidence,
  };
}
const coverageInput = {
  structure: { status: "analyzed" as const },
  codeQuality: { status: "analyzed" as const, duplication: { status: "analyzed" as const } },
  git: { status: "analyzed" as const, recentWindowDays: 90 },
  architecture: { status: "analyzed" as const, resolvedImports: 12, unresolvedImports: 0 },
};

describe("recorded maintenance review", () => {
  it("uses exact native evidence names and thresholds, without a score", () => {
    const out = selectMaintenanceLeads([finding()], true);
    expect(out.excluded).toBe(0);
    expect(out.leads[0]).toMatchObject({
      path: "src/logic.rs", recent: { value: 6, threshold: 3 }, cyclomatic: { value: 11, threshold: 11 },
      size: null, sourceImporters: 3, testImporters: 2, ranges: [{ line: 4, endLine: 8 }],
    });
    expect(out.leads[0]).not.toHaveProperty("score");
  });

  it("counts only uniquely identified active observations and preserves unknown importers", () => {
    const lead = finding();
    const out = selectMaintenanceLeads([
      lead, { ...lead }, { ...finding("other"), rule: "quality.large-file" },
      { ...finding("suppressed"), suppressed: { reason: "reviewed", source: "fixture" } },
      finding("clean"),
    ], false);
    expect(out.excluded).toBe(2);
    expect(out.suppressed).toBe(1);
    expect(out.leads[0]).toMatchObject({ sourceImporters: null, testImporters: null });
    expect(out.leads).toHaveLength(1);
  });

  it("describes an observed cycle only when the evidence is unique, bounded and usable", () => {
    const key = "architecture.observed-file-cycle-witness-length";
    const make = (...extra: Evidence[]) => finding("cycle", [
      metric("git.file.recent-commits", 6, 3), metric("quality.function.cyclomatic", 11, 11), ...extra,
    ]);
    expect(selectMaintenanceLeads([make(metric(key, 2))], true).leads[0].fileCycleWitnessLength).toBe(2);
    expect(selectMaintenanceLeads([make(metric(key, 2))], false).leads[0].fileCycleWitnessLength).toBeNull();
    for (const evidence of [[metric(key, 1)], [metric(key, 1025)], [metric(key, 2), metric(key, 3)]]) {
      expect(selectMaintenanceLeads([make(...evidence)], true).leads[0].fileCycleWitnessLength).toBeNull();
    }
  });

  it("does not fabricate a candidate from a file at a strict size cutoff", () => {
    const row = finding("at-cutoff", [
      metric("git.file.recent-commits", 6, 3),
      metric("quality.file.code-lines", 1000, 1000),
    ]);
    expect(selectMaintenanceLeads([row], true)).toMatchObject({ leads: [], excluded: 1 });
  });

  it("explains partial observations and refuses absent required history", () => {
    const partial = maintenanceCoverage({
      ...coverageInput,
      architecture: { ...coverageInput.architecture, status: "partial", unresolvedImports: 3 },
    });
    expect(partial.canInterpret).toBe(true);
    expect(partial.notes).toContain("Direct importer counts can omit unresolved, partial or capped edges.");
    const missing = maintenanceCoverage({
      ...coverageInput,
      git: { status: "skipped", recentWindowDays: 0 },
    });
    expect(missing).toMatchObject({ canInterpret: false, historyWindow: null });
  });
});
