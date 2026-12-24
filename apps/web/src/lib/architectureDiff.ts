import { parseImpactJson } from "./impactReport";

export const ARCHITECTURE_DIFF_MAX_BYTES = 16 * 1024 * 1024;
const MAX_SNAPSHOT_RECORDS = 100_000;
const MAX_EDGE_ROWS = 5_000;
const MAX_ENDPOINT_BYTES = 4_096;
const MAX_ENDPOINT_TOTAL = 32 * 1024 * 1024;
const U32_MAX = 4_294_967_295;
const encoder = new TextEncoder();

export const GRAPH_DISPOSITIONS = [
  "recordedOnBoth",
  "recordedEvidenceChanged",
  "recordedOnlyBefore",
  "recordedOnlyAfter",
  "notObservedBefore",
  "notObservedAfter",
] as const;
export type GraphDisposition = (typeof GRAPH_DISPOSITIONS)[number];
const section = ["analyzed", "partial", "skipped", "unavailable"] as const;
const confidence = ["unavailable", "low", "medium", "high"] as const;
const fileKinds = ["import", "include", "module", "reference", "package"] as const;

function invalid(field: string): never {
  throw new Error("Invalid architecture comparison: " + field + ".");
}
function object(value: unknown, field: string): Record<string, unknown> {
  if (!value || typeof value !== "object" || Array.isArray(value)) return invalid(field);
  return value as Record<string, unknown>;
}
function integer(value: unknown, max: number, field: string, min = 0): number {
  if (typeof value !== "number" || !Number.isSafeInteger(value) || value < min || value > max)
    return invalid(field);
  return value;
}
function bool(value: unknown, field: string): boolean {
  if (typeof value !== "boolean") return invalid(field);
  return value;
}
function plainText(value: unknown, max: number, field: string): string {
  if (typeof value !== "string" || !value.length || value.length > max ||
    /[\p{Cc}\u202a-\u202e\u2066-\u2069]/u.test(value) || encoder.encode(value).length > max)
    return invalid(field);
  return value;
}
function pick<const T extends string>(value: unknown, choices: readonly T[], field: string): T {
  for (const choice of choices) if (choice === value) return choice;
  return invalid(field);
}

function coverage(input: unknown) {
  const c = object(input, "coverage");
  const architecture = pick(c.architecture, section, "architecture status");
  const structure = pick(c.structure, section, "inventory status");
  const fileEdgesTruncated = bool(c.fileEdgesTruncated, "file-edge coverage");
  const structureTruncated = bool(c.structureTruncated, "inventory coverage");
  const unresolvedImports = integer(c.unresolvedImports, Number.MAX_SAFE_INTEGER, "unresolved import count");
  const incomplete = architecture !== "analyzed" || structure !== "analyzed" ||
    fileEdgesTruncated || structureTruncated || unresolvedImports > 0;
  return { architecture, structure, fileEdgesTruncated, structureTruncated, unresolvedImports, incomplete };
}
export type GraphCoverage = ReturnType<typeof coverage>;

function evidence(input: unknown, isFile: boolean) {
  if (input === null) return null;
  const s = object(input, "evidence summary");
  const records = integer(s.records, MAX_SNAPSHOT_RECORDS, "evidence records", 1);
  if (!Array.isArray(s.confidenceCounts) || s.confidenceCounts.length !== confidence.length)
    return invalid("confidence distribution");
  const counts = s.confidenceCounts.map((value) => integer(value, records, "confidence bucket count"));
  const weakest = pick(s.weakest, confidence, "weakest confidence");
  const strongest = pick(s.strongest, confidence, "strongest confidence");
  const rawSourceLine = s.firstSourceLine === null ? null : integer(s.firstSourceLine, U32_MAX, "source line");
  // Older v1 comparisons emitted zero for unknown file lines; do not render it as a source line.
  const firstSourceLine = isFile && rawSourceLine === 0 ? null : rawSourceLine;
  const moduleSupport = integer(s.moduleSupport, records * U32_MAX, "module support");
  const first = counts.findIndex((n) => n > 0);
  const last = [...counts].reverse().findIndex((n) => n > 0);
  if (counts.reduce((sum, n) => sum + n, 0) !== records ||
    confidence[first] !== weakest || confidence[confidence.length - 1 - last] !== strongest ||
    (isFile ? moduleSupport !== 0 : firstSourceLine !== null))
    return invalid("inconsistent evidence summary");
  return { records, counts, weakest, strongest, firstSourceLine, moduleSupport };
}
export type GraphEvidence = NonNullable<ReturnType<typeof evidence>>;

export function decodeArchitectureDiff(input: unknown) {
  const doc = object(input, "report");
  if (doc.schemaVersion !== 1) return invalid("only architecture comparison schema version 1 is supported");
  const beforeCoverage = coverage(doc.beforeCoverage);
  const afterCoverage = coverage(doc.afterCoverage);
  const totalsInput = object(doc.totals, "disposition totals");
  const totals = Object.fromEntries(GRAPH_DISPOSITIONS.map((kind) => [
    kind, integer(totalsInput[kind], 2 * MAX_SNAPSHOT_RECORDS, "disposition count"),
  ])) as Record<GraphDisposition, number>;
  const expected = Object.values(totals).reduce((sum, value) => sum + value, 0);
  if (expected > 2 * MAX_SNAPSHOT_RECORDS) return invalid("total edge count");
  if (!Array.isArray(doc.edges) || doc.edges.length > MAX_EDGE_ROWS) return invalid("edge row limit");
  const outputTruncated = bool(doc.outputTruncated, "output truncation");
  if (outputTruncated ? doc.edges.length >= expected : doc.edges.length !== expected)
    return invalid("rows disagree with totals");
  const seen = new Set<string>();
  const observed: Partial<Record<GraphDisposition, number>> = {};
  let endpointBytes = 0;
  let beforeRecords = 0;
  let afterRecords = 0;
  const edges = doc.edges.map((value: unknown) => {
    const row = object(value, "edge row");
    const from = plainText(row.from, MAX_ENDPOINT_BYTES, "dependency source");
    const to = plainText(row.to, MAX_ENDPOINT_BYTES, "dependency target");
    const fileKind = row.fileKind === null ? null : pick(row.fileKind, fileKinds, "file-edge mechanism");
    const identity = JSON.stringify([from, to, fileKind]);
    if (seen.has(identity)) return invalid("duplicate directed edge identity");
    seen.add(identity);
    endpointBytes += encoder.encode(from).length + encoder.encode(to).length;
    if (endpointBytes > MAX_ENDPOINT_TOTAL) return invalid("edge endpoint byte budget");
    const before = evidence(row.before, fileKind !== null);
    const after = evidence(row.after, fileKind !== null);
    beforeRecords += before?.records ?? 0;
    afterRecords += after?.records ?? 0;
    if (beforeRecords > MAX_SNAPSHOT_RECORDS || afterRecords > MAX_SNAPSHOT_RECORDS)
      return invalid("aggregate snapshot evidence limit");
    const disposition = pick(row.disposition, GRAPH_DISPOSITIONS, "observation kind");
    if ((!before && !after) ||
      (before && ["skipped", "unavailable"].includes(beforeCoverage.architecture)) ||
      (after && ["skipped", "unavailable"].includes(afterCoverage.architecture)))
      return invalid("edge observations contradict coverage");
    let calculated: GraphDisposition;
    if (before && after) {
      calculated = before.moduleSupport === after.moduleSupport &&
        before.counts.every((n, i) => n === after.counts[i])
        ? "recordedOnBoth" : "recordedEvidenceChanged";
    } else if (before) {
      calculated = afterCoverage.incomplete ? "notObservedAfter" : "recordedOnlyBefore";
    } else {
      calculated = beforeCoverage.incomplete ? "notObservedBefore" : "recordedOnlyAfter";
    }
    if (calculated !== disposition) return invalid("edge observation disagrees with evidence");
    const count = (observed[disposition] ?? 0) + 1;
    if (count > totals[disposition]) return invalid("edge observation exceeds its total");
    observed[disposition] = count;
    return { from, to, fileKind, before, after, disposition };
  });
  return {
    beforeCoverage, afterCoverage, totals, edges, outputTruncated, expected,
    method: plainText(doc.method, 2_048, "method"),
  };
}
export type ArchitectureDiff = ReturnType<typeof decodeArchitectureDiff>;

export function readArchitectureDiff(file: File, signal: AbortSignal): Promise<ArchitectureDiff> {
  return new Promise((resolve, reject) => {
    signal.throwIfAborted();
    if (file.size < 1 || file.size > ARCHITECTURE_DIFF_MAX_BYTES) {
      reject(new Error("Choose one nonempty architecture comparison JSON file up to 16 MiB."));
      return;
    }
    const reader = new FileReader();
    const cancel = () => reader.abort();
    const detach = () => signal.removeEventListener("abort", cancel);
    reader.addEventListener("loadend", detach, { once: true });
    reader.addEventListener("abort", () => reject(new DOMException("Import cancelled", "AbortError")), { once: true });
    reader.addEventListener("error", () => reject(new Error("Could not read the selected JSON file.")), { once: true });
    reader.addEventListener("load", () => {
      try {
        signal.throwIfAborted();
        let parsed: unknown;
        try { parsed = parseImpactJson(String(reader.result)); }
        catch {
          throw new Error("Choose valid comparison JSON no more than 24 containers deep.");
        }
        resolve(decodeArchitectureDiff(parsed));
      } catch (error) { reject(error); }
    }, { once: true });
    signal.addEventListener("abort", cancel, { once: true });
    reader.readAsText(file);
  });
}
