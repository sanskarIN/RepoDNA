/** The CLI change-impact report is not a RepositoryDna artifact. */
export const MAX_IMPACT_REPORT_BYTES = 32 * 1024 * 1024;
const MAX_CHANGES = 4096;
const MAX_DEPTH = 64;
const MAX_RESULTS = 4096;
const MAX_NODES = 300_000;
const MAX_PATH = 4096;
const confidenceLevels = ["unavailable", "low", "medium", "high"] as const;
const edgeKinds = ["import", "include", "module", "reference", "package"] as const;
const statuses = ["analyzed", "partial", "skipped", "unavailable"] as const;
type JsonObject = Record<string, unknown>;

function invalid(label: string): never {
  // Only local constant labels; never display a JSON parser's input excerpt.
  throw new Error("Invalid impact report: " + label + ".");
}
function object(value: unknown, label: string): JsonObject {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return invalid(label);
  return value as JsonObject;
}
function number(value: unknown, upper: number, label: string, lower = 0): number {
  if (typeof value !== "number" || !Number.isSafeInteger(value) || value < lower || value > upper)
    return invalid(label);
  return value;
}
function bool(value: unknown, label: string): boolean {
  if (typeof value !== "boolean") return invalid(label);
  return value;
}
function text(value: unknown, max: number, label: string): string {
  if (typeof value !== "string" || value.length < 1 || value.length > max || /[\p{Cc}]/u.test(value))
    return invalid(label);
  return value;
}
function path(value: unknown, label: string): string {
  const result = text(value, MAX_PATH, label);
  if (result.includes("\\") || /^[a-z]:/iu.test(result) ||
    result.split("/").some((part) => part === "" || part === "." || part === "..")) return invalid(label);
  return result;
}
function choice<const T extends string>(value: unknown, choices: readonly T[], label: string): T {
  for (const item of choices) if (item === value) return item;
  return invalid(label);
}
function array(value: unknown, max: number, label: string): unknown[] {
  if (!Array.isArray(value) || value.length > max) return invalid(label);
  return value;
}
function unique<T>(rows: readonly T[], key: (row: T) => string, label: string) {
  if (new Set(rows.map(key)).size !== rows.length) return invalid(label);
}
function oid(value: unknown): string {
  const result = text(value, 64, "Git object id");
  if (!/^(?:[0-9a-f]{40}|[0-9a-f]{64})$/u.test(result)) return invalid("Git object id");
  return result;
}

function changedFile(input: unknown) {
  const row = object(input, "changed file");
  return {
    path: path(row.path, "changed file path"),
    observation: choice(row.observation, ["in-inventory", "edge-only", "unobserved"], "file observation"),
    module: row.module === null ? null : text(row.module, MAX_PATH, "mapped module"),
  };
}
function gitRecord(input: unknown) {
  const row = object(input, "Git change");
  const kind = choice(row.kind, ["added", "deleted", "modified", "type-changed", "renamed", "copied"], "Git change kind");
  if (kind === "renamed" || kind === "copied") {
    const oldPath = path(row.oldPath, "old Git path");
    const newPath = path(row.newPath, "new Git path");
    if (oldPath === newPath) return invalid("identical Git endpoints");
    return { kind, oldPath, newPath, similarity: number(row.similarity, 100, "rename similarity") };
  }
  return { kind, path: path(row.path, "Git change path") };
}
function source(value: unknown) {
  const row = object(value, "change source");
  const kind = choice(row.kind, ["explicit", "git"], "change source");
  if (kind === "explicit") return { kind } as const;
  const records = row.records === undefined ? null : array(row.records, MAX_CHANGES, "Git records").map(gitRecord);
  if (records) unique(records, (record) => record.path !== undefined ? record.kind + ":" + record.path :
    JSON.stringify([record.kind, record.oldPath, record.newPath]), "duplicate Git records");
  const policy = row.renameDetection === undefined ? null : object(row.renameDetection, "rename detection");
  if (policy && policy.absenceProvesNoRename !== false) return invalid("rename absence semantics");
  const renameDetection = policy && {
    similarityThresholdPercent: number(policy.similarityThresholdPercent, 100, "rename threshold"),
    inexactCandidateLimit: number(policy.inexactCandidateLimit, 65_535, "rename limit", 1),
    inexactPhaseCompletion: choice(policy.inexactPhaseCompletion, ["unknown"], "rename phase coverage"),
    absenceProvesNoRename: false as const,
  };
  return { kind, baseCommit: oid(row.baseCommit), headCommit: oid(row.headCommit), records, renameDetection } as const;
}

function projection(value: unknown, maxDepth: number, maxResults: number, file: boolean) {
  const row = object(value, "impact projection");
  const node = file ? path : (v: unknown, label: string) => text(v, MAX_PATH, label);
  const dependents = array(row.dependents, maxResults, "dependents").map((v) => {
    const d = object(v, "dependent");
    const id = node(d.id, "dependent id");
    const seed = node(d.seed, "seed id");
    const distance = number(d.distance, maxDepth, "witness distance", 1);
    const steps = array(d.witness, distance, "witness").map((part) => {
      const step = object(part, "witness step");
      return {
        from: node(step.from, "witness from"),
        to: node(step.to, "witness to"),
        kind: step.kind === null ? null : choice(step.kind, edgeKinds, "witness edge"),
        confidence: choice(step.confidence, confidenceLevels, "edge confidence"),
        line: step.line === null ? null : number(step.line, 4_294_967_295, "source line", 1),
        supportingFileEdges: step.supportingFileEdges === null ? null :
          number(step.supportingFileEdges, 4_294_967_295, "module weight"),
      };
    });
    const kind = choice(d.kind, ["direct", "transitive"], "dependent kind");
    const confidence = choice(d.confidence, confidenceLevels, "witness confidence");
    const potentialTest = bool(d.potentialTest, "potential test");
    if ((!file && potentialTest) || new Set([id, ...steps.map((step) => step.to)]).size !== distance + 1 ||
      steps.length !== distance || steps[0]?.from !== id || steps.at(-1)?.to !== seed ||
      steps.some((step, i) => (i > 0 && steps[i - 1]?.to !== step.from) ||
        (file ? step.kind === null || step.supportingFileEdges !== null :
          step.kind !== null || step.line !== null || step.supportingFileEdges === null)) ||
      (distance === 1) !== (kind === "direct") ||
      Math.min(...steps.map((step) => confidenceLevels.indexOf(step.confidence))) !== confidenceLevels.indexOf(confidence))
      return invalid("inconsistent witness chain");
    return { id, seed, distance, kind, confidence, potentialTest, steps };
  });
  unique(dependents, (d) => d.id, "duplicate dependents");
  const cycles = array(row.cycles, maxResults, "cycles").map((v) => {
    const c = object(v, "cycle");
    const members = array(c.members, 80, "cycle sample").map((m) => node(m, "cycle member"));
    unique(members, (m) => m, "duplicate cycle member");
    const memberCount = number(c.memberCount, MAX_NODES, "cycle size", 1);
    if (members.length === 0 || members.length > memberCount) return invalid("cycle sample size");
    return { members, memberCount };
  });
  const matched = number(row.matched, MAX_NODES, "matched dependents");
  const omitted = number(row.omitted, MAX_NODES, "omitted dependents");
  if (matched !== omitted + dependents.length) return invalid("inconsistent dependent totals");
  const potentialTests = number(row.potentialTests, matched, "matching tests");
  const listedTests = dependents.reduce((total, dependent) => total + Number(dependent.potentialTest), 0);
  if ((!file && potentialTests !== 0) || potentialTests < listedTests || potentialTests > listedTests + omitted)
    return invalid("inconsistent test totals");
  return {
    seeds: number(row.seeds, MAX_CHANGES, "seed count"), matched, omitted, dependents, cycles, potentialTests,
    cyclesOmitted: number(row.cyclesOmitted, MAX_NODES, "omitted cycles"),
    byteLimited: bool(row.byteLimited, "output byte limit"),
    depthLimited: bool(row.depthLimited, "depth boundary"),
  };
}

export function decodeImpactReport(input: unknown) {
  const doc = object(input, "report object");
  if (doc.schemaVersion !== 1) return invalid("only impact schema version 1 is supported");
  const options = object(doc.options, "impact options");
  const maxDepth = number(options.maxDepth, MAX_DEPTH, "depth limit");
  const maxResults = number(options.maxResults, MAX_RESULTS, "result limit", 1);
  const changes = array(doc.changes, MAX_CHANGES, "changed files").map(changedFile);
  unique(changes, (row) => row.path, "duplicate changed files");
  const changeSource = source(doc.changeSource);
  const revision = doc.revision === null ? null : text(doc.revision, 256, "revision");
  if (changeSource.kind === "git" && revision !== changeSource.headCommit) return invalid("Git HEAD does not match report revision");
  if (changeSource.kind === "git" && changeSource.records) {
    const endpoints = new Set(changeSource.records.flatMap((r) => r.path !== undefined ? [r.path] :
      r.kind === "renamed" ? [r.oldPath, r.newPath] : [r.newPath]));
    if (changes.length !== endpoints.size || changes.some((row) => !endpoints.has(row.path)))
      return invalid("Git records disagree with query paths");
  }
  return {
    schemaVersion: 1 as const, revision, changeSource, changes, maxDepth, maxResults,
    architectureStatus: choice(doc.architectureStatus, statuses, "architecture coverage"),
    structureStatus: choice(doc.structureStatus, statuses, "inventory coverage"),
    fileEdgesTruncated: bool(doc.fileEdgesTruncated, "file-edge truncation"),
    structureTruncated: bool(doc.structureTruncated, "inventory truncation"),
    rejectedRecords: number(doc.rejectedRecords, Number.MAX_SAFE_INTEGER, "rejected records"),
    methodology: text(doc.methodology, 2048, "methodology"),
    files: projection(doc.files, maxDepth, maxResults, true),
    modules: projection(doc.modules, maxDepth, maxResults, false),
  };
}

export type ImportedImpactReport = ReturnType<typeof decodeImpactReport>;
export type ImportedImpactProjection = ImportedImpactReport["files"];

function readText(file: File, signal: AbortSignal): Promise<string> {
  return new Promise((resolve, reject) => {
    signal.throwIfAborted();
    const reader = new FileReader();
    const cancel = () => reader.abort();
    const detach = () => signal.removeEventListener("abort", cancel);
    reader.addEventListener("load", () => { detach(); resolve(String(reader.result)); }, { once: true });
    reader.addEventListener("error", () => { detach(); reject(reader.error); }, { once: true });
    reader.addEventListener("abort", () => { detach(); reject(new DOMException("Import cancelled", "AbortError")); }, { once: true });
    signal.addEventListener("abort", cancel, { once: true });
    reader.readAsText(file);
  });
}

/**
 * Cap container depth before JSON.parse, including otherwise ignored fields.
 * Braces inside strings do not count. JSON.parse still owns JSON grammar.
 */
export function parseImpactJson(textValue: string): unknown {
  const MAX_CONTAINER_DEPTH = 24;
  let depth = 0;
  let quoted = false;
  let escaped = false;
  for (const c of textValue) {
    if (quoted) {
      if (escaped) escaped = false;
      else if (c === "\\") escaped = true;
      else if (c === '"') quoted = false;
    } else if (c === '"') {
      quoted = true;
    } else if (c === "{" || c === "[") {
      if (++depth > MAX_CONTAINER_DEPTH) return invalid("JSON nesting exceeds 24 containers");
    } else if (c === "}" || c === "]") {
      if (--depth < 0) return invalid("unbalanced JSON containers");
    }
  }
  try { return JSON.parse(textValue) as unknown; }
  catch { throw new Error("This file could not be parsed as impact JSON."); }
}

export async function readImpactReport(file: File, signal: AbortSignal): Promise<ImportedImpactReport> {
  if (file.size < 1 || file.size > MAX_IMPACT_REPORT_BYTES)
    throw new Error("Choose a nonempty impact JSON file no larger than 32 MiB.");
  const fileText = await readText(file, signal).catch(() => { throw new Error("This file could not be read."); });
  signal.throwIfAborted();
  return decodeImpactReport(parseImpactJson(fileText));
}
