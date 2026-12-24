import { parseImpactJson } from "./impactReport";

const FILE_LIMIT = 16 * 1024 * 1024;
const GRAPH_LIMIT = 100_000;
const WORKSPACE_LIMIT = 8192;
const CARGO_LIMIT = 2048;
const COVERAGE = ["analyzed", "partial", "skipped", "unavailable"] as const;
const GRAPH = ["recorded", "partial", "unavailable", "limitExceeded"] as const;
const WORKSPACE = ["observedDeclarations", "noWorkspaceObserved", "architectureUnavailable",
  "unsupportedWorkspaceTool", "invalidWorkspaceManifest", "limitExceeded"] as const;
export const ROOT_STATES = [
  "exactDeclarationWithPackageModule", "exactDeclarationWithoutPackageModule",
  "exactDeclarationWithoutPackage", "exactDeclarationAmbiguous", "packageWithoutExactDeclaration",
  "patternNotEvaluated", "patternMatchLimitExceeded", "patternMatchesRecordedPackages",
  "patternNoRecordedMatch", "patternCandidateWithPackageModule", "patternCandidateWithoutPackageModule",
  "patternCandidateAmbiguous", "invalidOrUnsupportedSelector",
] as const;
export const EXCLUSIONS = ["unknown", "matchesRecordedExclusion", "noMatchAmongRecordedExclusions", "notRecorded"] as const;
export const CARGO_STATES = ["recordedCandidate", "ambiguousTarget", "targetIdentityMismatch",
  "targetNotCaptured", "directLocatorUnavailable"] as const;

function invalid(label: string): never {
  throw new Error("Invalid architecture observation JSON: " + label + ".");
}
function obj(input: unknown, label: string): Record<string, unknown> {
  if (!input || typeof input !== "object" || Array.isArray(input)) return invalid(label);
  return input as Record<string, unknown>;
}
function count(input: unknown, bound: number, label: string) {
  if (typeof input !== "number" || !Number.isSafeInteger(input) || input < 0 || input > bound)
    return invalid(label);
  return input;
}
function flag(input: unknown, label: string) {
  if (typeof input !== "boolean") return invalid(label);
  return input;
}
function choice<const T extends string>(input: unknown, options: readonly T[], label: string): T {
  for (const option of options) if (option === input) return option;
  return invalid(label);
}
function list(input: unknown, bound: number, label: string): unknown[] {
  if (!Array.isArray(input) || input.length > bound) return invalid(label);
  return input;
}
function counts<const T extends string>(keys: readonly T[]): Record<T, number> {
  return Object.fromEntries(keys.map((key) => [key, 0])) as Record<T, number>;
}

function graph(value: unknown) {
  const raw = obj(value, "graph observation");
  if (raw.schemaVersion !== 1) return invalid("unsupported graph observation version");
  const status = choice(raw.status, GRAPH, "graph status");
  const architecture = choice(raw.architectureStatus, COVERAGE, "architecture coverage");
  const structure = choice(raw.structureStatus, COVERAGE, "inventory coverage");
  const fileEdgesTruncated = flag(raw.fileEdgesTruncated, "file-edge truncation");
  const structureTruncated = flag(raw.structureTruncated, "inventory truncation");
  const unresolvedImports = count(raw.unresolvedImports, Number.MAX_SAFE_INTEGER, "unresolved imports");
  const distinctPairs = count(raw.distinctFilePairs, GRAPH_LIMIT, "distinct directed file pairs");
  const unmappedPairs = count(raw.unmappedSourcePairs, distinctPairs, "unknown source mappings");
  const seen = new Set<string>();
  let total = unmappedPairs;
  let allUnknownTargets = 0;
  const modules = list(raw.modules, GRAPH_LIMIT, "module row limit").map((input, index) => {
    const row = obj(input, "module observation");
    const id = row.module;
    if (typeof id !== "string" || id.length > 4096 || seen.has(id)) return invalid("module identity");
    seen.add(id);
    // Only simple logical identifiers can be displayed. Locator-shaped or control-bearing IDs
    // are replaced with the ordinal; no raw locator/action is stored in the view model.
    const name = /^[A-Za-z0-9_][A-Za-z0-9._-]{0,79}$/u.test(id) && !id.includes(".") ? id : null;
    const inbound = count(row.inboundNeighbors, 4_294_967_295, "inbound neighbor count");
    const outbound = count(row.outboundNeighbors, 4_294_967_295, "outbound neighbor count");
    const internal = count(row.internalOutgoing, distinctPairs, "internal outgoing pairs");
    const cross = count(row.crossModuleOutgoing, distinctPairs, "cross-module outgoing pairs");
    const unknown = count(row.unknownTargetOutgoing, distinctPairs, "unknown target pairs");
    const mapped = internal + cross;
    let fraction: { numerator: number; denominator: number } | null = null;
    if (mapped > 0) {
      const part = obj(row.internalShareOfMappedOutgoing, "mapped outgoing ratio");
      if (part.numerator !== internal || part.denominator !== mapped)
        return invalid("mapped outgoing denominator");
      fraction = { numerator: internal, denominator: mapped };
    } else if (row.internalShareOfMappedOutgoing !== null) return invalid("ratio without mapped pairs");
    total += mapped + unknown;
    allUnknownTargets += unknown;
    if (total > distinctPairs) return invalid("outgoing pair counts");
    return { ordinal: index + 1, name, inbound, outbound, internal, cross, unknown, fraction };
  });
  if (total !== distinctPairs ||
    ((status === "limitExceeded" || status === "unavailable") && (modules.length > 0 || distinctPairs !== 0)) ||
    (status === "recorded" && (architecture !== "analyzed" || structure !== "analyzed" ||
      unresolvedImports > 0 || fileEdgesTruncated || structureTruncated || unmappedPairs > 0 || allUnknownTargets > 0)))
    return invalid("graph coverage and totals disagree");
  return {
    status, architecture, structure, fileEdgesTruncated, structureTruncated, unresolvedImports,
    distinctPairs, unmappedPairs, modules,
  };
}

function workspace(value: unknown, architecture: string) {
  const raw = obj(value, "workspace observation");
  if (raw.schemaVersion !== 1 || raw.architectureStatus !== architecture)
    return invalid("workspace coverage/version");
  const status = choice(raw.status, WORKSPACE, "workspace status");
  // Never display source-supplied tool strings or any manifest/selector/root locations.
  const tool = raw.tool === "cargo-workspace" ? "Cargo" : raw.tool === "npm-workspaces" ? "npm" :
    raw.tool === null ? null : "Other";
  const exclusionsEvaluated = flag(raw.exclusionsEvaluated, "exclusion evaluation");
  if (exclusionsEvaluated && tool !== "Cargo") return invalid("non-Cargo exclusion evaluation");
  const declarations = counts(ROOT_STATES);
  const exclusions = counts(EXCLUSIONS);
  for (const item of list(raw.roots, WORKSPACE_LIMIT, "workspace root limit")) {
    const row = obj(item, "workspace declaration row");
    declarations[choice(row.status, ROOT_STATES, "workspace row status")]++;
    const status = row.cargoExclusion === undefined ?
      "notRecorded" : choice(row.cargoExclusion, ["unknown", "matchesRecordedExclusion", "noMatchAmongRecordedExclusions"], "Cargo exclusion status");
    if (tool !== "Cargo" && status !== "notRecorded") return invalid("unexpected Cargo exclusion observation");
    exclusions[status]++;
  }
  return { status, tool, exclusionsEvaluated, declarations, exclusions };
}

function cargo(status: unknown, raw: unknown) {
  const capture = choice(status, ["captured", "unavailable", "limit_exceeded"], "Cargo capture status");
  if (capture !== "captured") {
    if (raw !== null) return invalid("Cargo detail without local capture");
    return { capture, bindings: null };
  }
  const report = obj(raw, "Cargo binding observations");
  const coverage = choice(report.coverage, ["noCapturedCargoWorkspace", "limitExceeded", "recordedCandidates"], "Cargo workspace coverage");
  const declarationsWithoutSource = count(report.declarationsWithoutObservedSource, WORKSPACE_LIMIT, "declarations without source");
  const results = counts(CARGO_STATES);
  const rows = list(report.rows, CARGO_LIMIT, "Cargo binding row limit");
  const truncated = flag(report.truncated, "Cargo binding truncation");
  if ((coverage !== "recordedCandidates" && (rows.length || truncated || declarationsWithoutSource !== 0)) ||
    (truncated && rows.length !== CARGO_LIMIT)) return invalid("Cargo binding coverage inconsistent");
  for (const item of rows) {
    const row = obj(item, "Cargo binding row");
    const observation = row.observation;
    if (typeof observation === "string") results[choice(observation,
      ["ambiguousTarget", "targetIdentityMismatch", "targetNotCaptured", "directLocatorUnavailable"], "Cargo observation")]++;
    else {
      const variant = obj(observation, "Cargo observation");
      if (Object.keys(variant).length !== 1) return invalid("Cargo observation variant");
      // Matched candidates have two path-bearing fields; validate shape without retaining them.
      const candidate = obj(variant.recordedCandidate, "recorded Cargo candidate");
      if (typeof candidate.manifest !== "string" || typeof candidate.module !== "string")
        return invalid("recorded Cargo candidate shape");
      results.recordedCandidate++;
    }
  }
  return { capture, bindings: { coverage, truncated, declarationsWithoutSource, results } };
}

export const NPM_OUTCOMES = ["sameRecordedRequest", "differentRecordedRequest", "notRecordedInLockRoot", "onlyRecordedInLockRoot"] as const;

function npmEvidence(value: unknown, source: string) {
  if (value === undefined) return { status: "unavailable" as const, pairs: [] };
  const root = obj(value, "npm sibling evidence");
  const status = choice(root.status, ["unavailable", "limitExceeded", "recorded"], "npm status");
  if (status !== "recorded") {
    if (root.pairs !== undefined) return invalid("npm rows without recorded evidence");
    return { status, pairs: [] };
  }
  if (source !== "local_directory") return invalid("non-local npm capture");
  let total = 0;
  const seen = new Set<string>();
  const pairs = list(root.pairs, 128, "npm pair limit").map((value, index) => {
    const pair = obj(value, "npm sibling pair");
    const manifest = pair.manifest;
    if (typeof manifest !== "string" || manifest.length > 1024 ||
      !(manifest === "package.json" || manifest.endsWith("/package.json")) ||
      [...manifest].some((ch) => ch === "\\" || ch === ":" || ch.charCodeAt(0) < 32 || ch.charCodeAt(0) === 127) ||
      manifest.split("/").some((segment) => segment === "" || segment === "." || segment === "..") ||
      seen.has(manifest)) return invalid("npm manifest path");
    seen.add(manifest);
    const competing = choice(pair.competingCoverage,
      ["unknownOutsideObservedInputs", "multipleLocksObserved"], "npm competing coverage");
    const coverage = obj(pair.coverage, "npm declaration coverage");
    const detail = choice(coverage.status,
      ["unavailable", "ambiguousLockInputs", "limitExceeded", "recorded"], "npm detail status");
    const sibling = manifest.slice(0, -("package.json".length));
    const lock = pair.observedLock;
    let lockKind: "package-lock.json" | "npm-shrinkwrap.json" | null = null;
    if (competing === "multipleLocksObserved") {
      if (lock !== null || detail !== "ambiguousLockInputs") return invalid("inconsistent competing npm locks");
    } else {
      if (detail === "ambiguousLockInputs") return invalid("npm ambiguity without competing lock evidence");
      if (lock === sibling + "package-lock.json") lockKind = "package-lock.json";
      else if (lock === sibling + "npm-shrinkwrap.json") lockKind = "npm-shrinkwrap.json";
      else return invalid("npm lock is not an exact sibling");
    }
    const outcomes = counts(NPM_OUTCOMES);
    if (detail === "recorded") {
      const declarations = new Set<string>();
      const rows = list(coverage.rows, 2048, "npm declaration row limit");
      total += rows.length;
      if (total > 4096) return invalid("npm total declaration row limit");
      for (const item of rows) {
        const row = obj(item, "npm recorded declaration");
        const scope = choice(row.scope, ["runtime", "development", "optional", "peer"], "npm declaration scope");
        const dependency = row.dependency;
        if (typeof dependency !== "string" || dependency.length > 214 ||
          !/^(?:@[A-Za-z0-9._-]+\/)?[A-Za-z0-9._-]+$/u.test(dependency) ||
          dependency.split("/").some((part) => part === "." || part === ".."))
          return invalid("npm dependency identity");
        const key = scope + ":" + dependency;
        if (declarations.has(key)) return invalid("duplicate npm declaration identity");
        declarations.add(key);
        outcomes[choice(row.outcome, NPM_OUTCOMES, "npm declaration outcome")]++;
      }
    } else if (coverage.rows !== undefined) return invalid("npm declaration rows without recorded coverage");
    return { ordinal: index + 1, competing, detail, lockKind, outcomes };
  });
  if (!pairs.length) return invalid("npm recorded evidence without pairs");
  return { status, pairs };
}

export function decodeArchitectureObservation(value: unknown) {
  const root = obj(value, "report object");
  if (root.schemaVersion !== 1) return invalid("only architecture observation schema version 1 is supported");
  const source = choice(root.sourceKind, ["local_directory", "saved_artifact", "stored_snapshot", "non_directory_input"], "source kind");
  const observed = graph(root.graph);
  const cargoReport = cargo(root.cargoStatus, root.cargoBindings);
  if (source !== "local_directory" && cargoReport.capture === "captured") return invalid("non-local Cargo capture");
  return { source, graph: observed, workspace: workspace(root.workspace, observed.architecture), cargo: cargoReport,
    npm: npmEvidence(root.npmDeclarationPairs, source) };
}
export type ArchitectureObservation = ReturnType<typeof decodeArchitectureObservation>;

export async function readArchitectureObservation(file: File, signal: AbortSignal) {
  signal.throwIfAborted();
  if (file.size < 1 || file.size > FILE_LIMIT)
    throw new Error("Choose one nonempty architecture observation JSON file up to 16 MiB.");
  const body = await new Promise<string>((resolve, reject) => {
    const reader = new FileReader();
    const abort = () => reader.abort();
    reader.addEventListener("loadend", () => signal.removeEventListener("abort", abort), { once: true });
    reader.addEventListener("load", () => resolve(String(reader.result)), { once: true });
    reader.addEventListener("error", () => reject(new Error("Could not read the selected JSON file.")), { once: true });
    reader.addEventListener("abort", () => reject(new DOMException("Import cancelled", "AbortError")), { once: true });
    signal.addEventListener("abort", abort, { once: true });
    reader.readAsText(file);
  });
  signal.throwIfAborted();
  let value: unknown;
  try { value = parseImpactJson(body); } catch { throw new Error("Choose valid architecture observation JSON no more than 24 containers deep."); }
  return decodeArchitectureObservation(value);
}
