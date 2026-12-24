import { isSuppressed, type Evidence, type Finding, type RepositoryDna } from "@repodna/schema";

export const MAINTENANCE_RULE = "quality.maintenance-priority";
const MAX_LEADS = 20;
const METRICS = {
  recent: "git.file.recent-commits",
  cyclomatic: "quality.function.cyclomatic",
  size: "quality.file.code-lines",
  sourceImporters: "architecture.observed-direct-source-importers",
  testImporters: "architecture.observed-direct-test-importers",
  fileCycle: "architecture.observed-file-cycle-witness-length",
} as const;

type Metric = Extract<Evidence, { kind: "metric" }>;
type CoverageInput = {
  structure: Pick<RepositoryDna["structure"], "status" | "truncated">;
  codeQuality: Pick<RepositoryDna["codeQuality"], "status"> & {
    duplication: Pick<RepositoryDna["codeQuality"]["duplication"], "status">;
  };
  git: Pick<RepositoryDna["git"], "status" | "recentWindowDays" | "historyTruncated" | "shallow">;
  architecture: Pick<RepositoryDna["architecture"], "status" | "resolvedImports" | "unresolvedImports" | "fileEdgesTruncated">;
};

export function observed(status: string): boolean {
  return status === "analyzed" || status === "partial";
}

export function maintenanceCoverage(dna: CoverageInput) {
  const recentDays = dna.git.recentWindowDays;
  const required = observed(dna.structure.status) &&
    observed(dna.codeQuality.status) &&
    observed(dna.git.status) && Number.isSafeInteger(recentDays) && recentDays > 0;
  const importersAvailable = observed(dna.architecture.status);
  const notes: string[] = [];
  if (!observed(dna.structure.status)) notes.push("No usable source inventory was captured.");
  if (!observed(dna.codeQuality.status)) notes.push("No usable code-quality observations were captured.");
  if (!observed(dna.git.status) || !Number.isSafeInteger(recentDays) || recentDays < 1)
    notes.push("No usable recent history window was captured.");
  if (dna.structure.status === "partial" || dna.structure.truncated) notes.push("Source inventory is incomplete.");
  if (dna.codeQuality.status === "partial") notes.push("Code-quality analysis was partial.");
  if (dna.git.status === "partial" || dna.git.historyTruncated || dna.git.shallow)
    notes.push("Captured Git history is incomplete.");
  if (!importersAvailable) notes.push("Direct importer context was not analyzed or is unavailable.");
  else if (dna.architecture.status === "partial" || dna.architecture.fileEdgesTruncated ||
    dna.architecture.unresolvedImports > 0)
    notes.push("Direct importer counts can omit unresolved, partial or capped edges.");
  if (dna.codeQuality.duplication.status !== "analyzed") notes.push("Duplication context has limited coverage.");
  return {
    canInterpret: required, importersAvailable, notes,
    historyWindow: Number.isSafeInteger(recentDays) && recentDays > 0 ? recentDays : null,
  };
}

function safePath(path: string) {
  return path.length > 0 && path.length <= 4096 && !/[\p{Cc}\u202a-\u202e\u2066-\u2069\\]|^[a-z]:/iu.test(path) &&
    path.split("/").every((part) => part !== "" && part !== "." && part !== "..");
}

function metric(evidence: readonly Evidence[], key: string): Metric | null {
  const matches = evidence.filter((item): item is Metric => item.kind === "metric" && item.metric === key);
  const value = matches[0];
  return matches.length === 1 && value && Number.isSafeInteger(value.value) && value.value > 0
    ? value : null;
}
function threshold(metricEvidence: Metric | null, strictlyAbove: boolean) {
  const min = metricEvidence?.threshold;
  if (!metricEvidence || typeof min !== "number" || !Number.isSafeInteger(min) || min < 0 ||
    (strictlyAbove ? metricEvidence.value <= min : metricEvidence.value < min)) return null;
  return { value: metricEvidence.value, threshold: min };
}

function candidate(finding: Finding, importersAvailable: boolean) {
  const paths = finding.paths ?? [];
  const path = paths[0];
  if (finding.category !== "maintainability" || !finding.id || paths.length !== 1 || !path || !safePath(path))
    return null;
  const evidence = finding.evidence ?? [];
  const recent = threshold(metric(evidence, METRICS.recent), false);
  const cyclomatic = threshold(metric(evidence, METRICS.cyclomatic), false);
  const size = threshold(metric(evidence, METRICS.size), true);
  if (!recent || recent.threshold < 1 || (!cyclomatic && !size)) return null;
  const ranges = evidence.filter((item): item is Extract<Evidence, { kind: "file" }> =>
    item.kind === "file" && item.path === path && typeof item.line === "number" &&
    Number.isSafeInteger(item.line) && item.line > 0 && (item.endLine === null || item.endLine === undefined ||
      (Number.isSafeInteger(item.endLine) && item.endLine >= item.line))).slice(0, 8);
  const witnessLength = importersAvailable ? metric(evidence, METRICS.fileCycle)?.value ?? null : null;
  return {
    finding, path, recent, cyclomatic, size, ranges,
    fileCycleWitnessLength: witnessLength !== null && witnessLength >= 2 && witnessLength <= 1024 ? witnessLength : null,
    sourceImporters: importersAvailable ? metric(evidence, METRICS.sourceImporters)?.value ?? null : null,
    testImporters: importersAvailable ? metric(evidence, METRICS.testImporters)?.value ?? null : null,
  };
}
export type MaintenanceLead = NonNullable<ReturnType<typeof candidate>>;

export function selectMaintenanceLeads(findings: readonly Finding[], importersAvailable: boolean) {
  const matching = findings.filter((finding) => finding.rule === MAINTENANCE_RULE);
  const active = matching.filter((finding) => !isSuppressed(finding));
  const idCounts = new Map<string, number>();
  for (const finding of active) idCounts.set(finding.id, (idCounts.get(finding.id) ?? 0) + 1);
  const leads: MaintenanceLead[] = [];
  let omitted = 0;
  let excluded = 0;
  for (const finding of active) {
    const lead = idCounts.get(finding.id) === 1 ? candidate(finding, importersAvailable) : null;
    if (lead === null) excluded++;
    else if (leads.length === MAX_LEADS) omitted++;
    else leads.push(lead);
  }
  return {
    leads, excluded, omitted,
    suppressed: matching.length - active.length,
  };
}
