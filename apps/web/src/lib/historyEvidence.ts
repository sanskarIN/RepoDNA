import type { RepositoryDna } from "@repodna/schema";

const RELEASES = ["observed", "missing-ancestry", "diverged-or-reordered", "limit-exceeded"] as const;
const MODULES = ["observed-sample", "snapshot-missing", "ambiguous-snapshot", "architecture-missing",
  "unusable-module-identity", "limit-exceeded"] as const;
const CHANGES = ["size-changed", "only-observed-before", "only-observed-after"] as const;
const MAX_RELEASES = 3;
const MAX_HOT_PATHS = 20;
const MAX_MODULE_ROWS = 30;
const MAX_MOVEMENTS = 32;
const MAX_WITNESSES = 6;
const MAX_CAPTURED_COMMITS = 20_000;
const MAX_RECENT_PATHS = 100_000;

type ReleaseBlob = Pick<RepositoryDna["evolution"], "status"> & { releaseWindows?: unknown };
type Recent = Pick<NonNullable<RepositoryDna["insights"]["recentChanges"]>, "windowDays"> & { directoryMovements?: unknown };

function object(value: unknown): Record<string, unknown> {
  if (value === null || typeof value !== "object" || Array.isArray(value)) throw new Error("record");
  return value as Record<string, unknown>;
}
function count(value: unknown, max = Number.MAX_SAFE_INTEGER, min = 0): number {
  if (typeof value !== "number" || !Number.isSafeInteger(value) || value < min || value > max)
    throw new Error("count");
  return value;
}
function text(value: unknown, max: number): string {
  if (typeof value !== "string" || value.length === 0 || value.length > max ||
    /[\p{Cc}\u202a-\u202e\u2066-\u2069]/u.test(value)) throw new Error("text");
  return value;
}
function filePath(value: unknown, root = false): string {
  if (value === "" && root) return "";
  const path = text(value, 4096);
  if (path.includes("\\") || /^[a-z]:/iu.test(path) ||
    path.split("/").some((part) => part === "" || part === "." || part === "..")) throw new Error("path");
  return path;
}
function revision(value: unknown): string {
  const oid = text(value, 64);
  if (!/^(?:[0-9a-f]{40}|[0-9a-f]{64})$/iu.test(oid)) throw new Error("revision");
  return oid;
}
function oneOf<const T extends string>(value: unknown, choices: readonly T[]): T {
  for (const choice of choices) if (choice === value) return choice;
  throw new Error("status");
}
function rows(value: unknown, max: number, optional = false): unknown[] {
  if (value === undefined && optional) return [];
  if (!Array.isArray(value) || value.length > max) throw new Error("row limit");
  return value;
}
function flag(value: unknown): boolean {
  if (typeof value !== "boolean") throw new Error("flag");
  return value;
}
function unique(keys: readonly string[]) {
  if (new Set(keys).size !== keys.length) throw new Error("duplicate identity");
}
function size(value: unknown) {
  if (value === undefined || value === null) return null;
  const sizes = object(value);
  return { files: count(sizes.files), bytes: count(sizes.bytes) };
}
function moduleComparison(value: unknown) {
  if (value === undefined || value === null) return null;
  const module = object(value);
  const status = oneOf(module.status, MODULES);
  const observations = rows(module.rows, MAX_MODULE_ROWS, true).map((raw) => {
    const row = object(raw);
    const kind = oneOf(row.kind, CHANGES);
    const before = size(row.before);
    const after = size(row.after);
    if (kind === "size-changed" && (!before || !after ||
      (before.files === after.files && before.bytes === after.bytes)) ||
      kind === "only-observed-before" && (!before || after !== null) ||
      kind === "only-observed-after" && (before !== null || !after)) throw new Error("module observation");
    return { path: filePath(row.path, true), kind, before, after };
  });
  unique(observations.map((row) => row.path));
  const changedPaths = status === "observed-sample" ? count(module.changedPaths, 4000) : null;
  if (changedPaths === null ? observations.length !== 0 || module.changedPaths != null :
    observations.length !== Math.min(changedPaths, MAX_MODULE_ROWS)) throw new Error("module totals");
  return { status, changedPaths, observations };
}
const COMPLEXITY_STATUS = ["observed-samples", "sample-unavailable", "ambiguous-snapshot"] as const;

function complexitySample(raw: unknown) {
  if (raw === undefined || raw === null) return null;
  const row = object(raw);
  const eligibleFiles = count(row.eligibleFiles);
  const selectedFiles = count(row.selectedFiles, eligibleFiles);
  const analyzedFiles = count(row.analyzedFiles, selectedFiles);
  const measuredFiles = count(row.measuredFiles, analyzedFiles);
  const measuredFunctions = count(row.measuredFunctions);
  if (measuredFunctions < measuredFiles || (measuredFiles === 0) !== (measuredFunctions === 0))
    throw new Error("inconsistent function cohort");
  const total = row.cyclomaticTotal == null ? null : count(row.cyclomaticTotal);
  const largest = row.cyclomaticMax == null ? null : count(row.cyclomaticMax, 4_294_967_295);
  if (measuredFunctions === 0 ? total !== null || largest !== null :
    total === null || largest === null || largest < 1 || total < largest || total < measuredFunctions)
    throw new Error("inconsistent sample metrics");
  return { eligibleFiles, selectedFiles, analyzedFiles, measuredFiles, measuredFunctions, total, largest };
}
export type SampledComplexity = NonNullable<ReturnType<typeof complexitySample>>;

function complexityComparison(raw: unknown) {
  if (raw === undefined || raw === null) return { state: "missing" as const };
  try {
    const row = object(raw);
    const status = oneOf(row.status, COMPLEXITY_STATUS);
    const before = complexitySample(row.before);
    const after = complexitySample(row.after);
    if ((status === "observed-samples") !== (before !== null && after !== null))
      throw new Error("inconsistent exact sample availability");
    const coverageDiffers = before && after ? before.eligibleFiles !== after.eligibleFiles ||
      before.selectedFiles !== after.selectedFiles || before.analyzedFiles !== after.analyzedFiles ||
      before.measuredFiles !== after.measuredFiles || before.measuredFunctions !== after.measuredFunctions : null;
    return { state: "recorded" as const, status, before, after, coverageDiffers };
  } catch {
    // Unusable optional complexity metadata must not erase the exact tag,
    // separately captured file activity, or module observations.
    return { state: "invalid" as const };
  }
}
export type ComplexityEvidence = ReturnType<typeof complexityComparison>;

const DEPENDENCY_STATUS = ["observed", "snapshot-missing", "evidence-unavailable", "limit-exceeded"] as const;
const DEPENDENCY_CHANGE = ["added", "removed", "changed"] as const;
const DEPENDENCY_ECOSYSTEM = ["cargo", "npm", "pypi", "go", "maven", "gradle",
  "nuget", "composer", "rubygems", "pub", "swiftpm"] as const;
const MAX_DEPENDENCY_ROWS = 200;
const MAX_CHANGED_DECLARATIONS = 40_000;

const DEPENDENCY_SCOPES = ["runtime", "development", "build", "optional", "peer"] as const;

function dependencyScopeEvidence(row: Record<string, unknown>, change: (typeof DEPENDENCY_CHANGE)[number]) {
  if (row.beforeScopes === undefined && row.afterScopes === undefined &&
    row.sharedScopeRequirementsChanged === undefined) return null;

  const parse = (value: unknown) => {
    if (value === undefined) return null;
    const observed = rows(value, DEPENDENCY_SCOPES.length).map((scope) => oneOf(scope, DEPENDENCY_SCOPES));
    if (observed.length === 0) throw new Error("empty declaration scope evidence");
    unique(observed);
    return observed;
  };
  const before = parse(row.beforeScopes);
  const after = parse(row.afterScopes);
  const sharedChanged = row.sharedScopeRequirementsChanged === undefined ? null :
    flag(row.sharedScopeRequirementsChanged);
  if (change === "added" ? before !== null || after === null || sharedChanged !== null :
    change === "removed" ? before === null || after !== null || sharedChanged !== null :
    before === null || after === null || sharedChanged === null ||
      sharedChanged && !before.some((scope) => after.includes(scope)) ||
      !sharedChanged && before.length === after.length && before.every((scope) => after.includes(scope)))
    throw new Error("scope transition inconsistent with declaration observation");
  return { before, after, sharedChanged };
}

function dependencyComparison(raw: unknown) {
  if (raw === undefined || raw === null) return { state: "missing" as const };
  try {
    const report = object(raw);
    const status = oneOf(report.status, DEPENDENCY_STATUS);
    const changes = rows(report.changes, MAX_DEPENDENCY_ROWS, true);
    if (status !== "observed") {
      if (report.changedDeclarations != null || changes.length !== 0)
        throw new Error("unavailable declaration comparison has rows");
      return { state: "unavailable" as const, status };
    }
    const total = count(report.changedDeclarations, MAX_CHANGED_DECLARATIONS);
    if (changes.length !== Math.min(total, MAX_DEPENDENCY_ROWS))
      throw new Error("inconsistent declaration totals");
    const observations = changes.map((rawRow) => {
      const row = object(rawRow);
      const manifest = filePath(row.manifest);
      if (manifest.includes(":")) throw new Error("unsafe manifest path");
      const change = oneOf(row.change, DEPENDENCY_CHANGE);
      return {
        ecosystem: oneOf(row.ecosystem, DEPENDENCY_ECOSYSTEM),
        manifest,
        name: text(row.name, 512),
        change,
        scope: dependencyScopeEvidence(row, change),
      };
    });
    unique(observations.map(({ ecosystem, manifest, name }) =>
      JSON.stringify([ecosystem, manifest, name.replace(/[A-Z]/g, (letter) => letter.toLowerCase())])));
    // Imported extra keys are intentionally not returned, including requirement/URL text.
    return { state: "observed" as const, total, observations };
  } catch {
    // An invalid optional dependency comparison must not erase its tagged window.
    return { state: "invalid" as const };
  }
}
export type DependencyEvidence = ReturnType<typeof dependencyComparison>;

function release(value: unknown) {
  const row = object(value);
  const status = oneOf(row.status, RELEASES);
  const fromRevision = revision(row.fromRevision);
  const toRevision = revision(row.toRevision);
  const paths = rows(row.paths, MAX_HOT_PATHS, true).map((raw) => {
    const r = object(raw);
    return {
      path: filePath(r.path), commits: count(r.commits, MAX_CAPTURED_COMMITS, 1),
      churn: count(r.churn), witness: revision(r.witnessRevision),
    };
  });
  unique(paths.map((row) => row.path));
  const module = moduleComparison(row.moduleComparison);
  const complexity = complexityComparison(row.complexityComparison);
  const dependencies = dependencyComparison(row.dependencyComparison);
  const tags = { fromTag: text(row.fromTag, 512), toTag: text(row.toTag, 512), fromRevision, toRevision };
  if (status !== "observed") {
    if (paths.length || row.commits != null || row.mergeCommits != null || row.rankedCandidates != null)
      throw new Error("no activity without captured ancestry");
    return { ...tags, status, activity: null, module, complexity, dependencies };
  }
  const commits = count(row.commits, MAX_CAPTURED_COMMITS);
  const mergeCommits = count(row.mergeCommits, commits);
  const candidates = count(row.rankedCandidates, MAX_RECENT_PATHS);
  if ((fromRevision === toRevision && commits !== 0) ||
    paths.length !== Math.min(candidates, MAX_HOT_PATHS) ||
    paths.some((entry) => entry.commits > commits - mergeCommits) ||
    (commits === mergeCommits && candidates !== 0)) throw new Error("release totals");
  return { ...tags, status, activity: { commits, mergeCommits, candidates, paths }, module, complexity, dependencies };
}
export type EvidenceRelease = ReturnType<typeof release>;

function parent(path: string) {
  return path.includes("/") ? path.slice(0, path.lastIndexOf("/")) : "";
}
function movement(value: unknown) {
  const row = object(value);
  const date = text(row.date, 40);
  if (!/^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?Z$/u.test(date) || !Number.isFinite(Date.parse(date)))
    throw new Error("movement date");
  const from = filePath(row.fromDirectory, true);
  const to = filePath(row.toDirectory, true);
  if (from === to) throw new Error("same-directory observation");
  const observed = count(row.observedRenames, MAX_RECENT_PATHS, 1);
  const witnesses = rows(row.witnesses, MAX_WITNESSES).map((raw) => {
    const witness = object(raw);
    const oldPath = filePath(witness.from);
    const newPath = filePath(witness.to);
    if (parent(oldPath) !== from || parent(newPath) !== to) throw new Error("witness directory mismatch");
    return { oldPath, newPath };
  });
  if (witnesses.length !== Math.min(observed, MAX_WITNESSES)) throw new Error("witness totals");
  unique(witnesses.map(({ oldPath, newPath }) => JSON.stringify([oldPath, newPath])));
  return { from, to, date, revision: revision(row.revision), observed, witnesses };
}
export type EvidenceMovement = ReturnType<typeof movement>;

export function recordedReleaseEvidence(evolution: ReleaseBlob) {
  if (evolution.releaseWindows == null) return { state: "missing" as const, releases: [] };
  try {
    const releases = rows(evolution.releaseWindows, MAX_RELEASES).map(release);
    unique(releases.map((r) => JSON.stringify([r.fromTag, r.fromRevision, r.toTag, r.toRevision])));
    return { state: "recorded" as const, releases };
  } catch {
    return { state: "invalid" as const, releases: [] };
  }
}

export function recentMovementEvidence(recent: Recent | null | undefined) {
  if (recent?.directoryMovements == null) return { state: "missing" as const };
  try {
    const captured = object(recent.directoryMovements);
    const groups = rows(captured.groups, MAX_MOVEMENTS).map(movement);
    unique(groups.map((r) => JSON.stringify([r.revision, r.from, r.to])));
    return { state: "recorded" as const, groups, days: count(recent.windowDays, 4_294_967_295, 1),
      historyTruncated: flag(captured.historyTruncated), projectionTruncated: flag(captured.projectionTruncated) };
  } catch {
    return { state: "invalid" as const };
  }
}
