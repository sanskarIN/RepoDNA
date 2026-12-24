import type { LockfileRecord } from "@repodna/schema";

export const LOCKFILE_VIEW_LIMIT = 512;
const MAX_NODES = 4096;
const MAX_EDGES = 8192;
export type EdgeEvidenceState =
  | "recorded" | "ambiguous" | "not-observed" | "linked-unknown"
  | "conflicting-scopes" | "peer-not-evaluated";
export const EDGE_LABELS: Record<EdgeEvidenceState, string> = {
  recorded: "Recorded",
  ambiguous: "Ambiguous package row",
  "not-observed": "Not observed in this lockfile",
  "linked-unknown": "Linked location; target unknown",
  "conflicting-scopes": "Conflicting declaration scopes",
  "peer-not-evaluated": "Peer placement not evaluated",
};
type Edge = {
  from: string;
  requested: string;
  observed: string | null;
  state: EdgeEvidenceState;
  scope: string | null;
  sourceQualified: boolean;
};
type GoChecksumKinds = { total: number; archiveOnly: number; manifestOnly: number; both: number };
export type LockfileEvidence =
  | { status: "unsupported" | "not-recorded" | "unavailable" | "invalid"; message: string }
  | { status: "observed"; ecosystem: "cargo" | "npm"; edges: Edge[] }
  | { status: "checksum-only"; kinds: GoChecksumKinds }
  | { status: "python-inventory"; packages: PythonLockRow[]; withAlternatives: number; unpinned: number; constrained: number };

type PythonLockRow = { name: string; version: string | null; constraint: boolean; alternatives: number };
type Extensions = { cargoProvenance?: unknown; npmProvenance?: unknown; goChecksums?: unknown; pythonLock?: unknown };
type JsonObject = Record<string, unknown>;

function object(value: unknown): JsonObject | null {
  return value !== null && typeof value === "object" && !Array.isArray(value) ? value as JsonObject : null;
}
function integer(value: unknown, max: number): value is number {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 1 && value <= max;
}
function cargoAtom(s: unknown): s is string {
  return typeof s === "string" && /^[A-Za-z0-9_.+-]{1,128}$/u.test(s);
}
function npmName(s: unknown): s is string {
  return typeof s === "string" && s.length <= 214 &&
    /^(?:@[A-Za-z0-9._-]+\/)?[A-Za-z0-9._-]+$/u.test(s) &&
    s.split("/").every((part) => part !== "." && part !== ".." && part !== "@." && part !== "@..");
}
function npmLocation(s: unknown, allowRoot = false): s is string {
  if (typeof s !== "string" || s.length > 1024) return false;
  if (s === "") return allowRoot;
  const parts = s.split("/");
  return parts.length <= 64 && parts.every((part) => part !== "." && part !== ".." &&
    /^[A-Za-z0-9@._-]+$/u.test(part));
}
function path(value: string): boolean {
  return value.length > 0 && value.length <= 4096 && !/[\p{Cc}\u202a-\u202e\u2066-\u2069\\:]|^[a-z]:/iu.test(value) &&
    value.split("/").every((part) => part.length > 0 && part !== "." && part !== "..");
}

function ecosystemForLockfile(lockfile: LockfileRecord): "cargo" | "npm" | null {
  if (!path(lockfile.path)) return null;
  const name = lockfile.path.split("/").at(-1);
  return lockfile.ecosystem === "cargo" && name === "Cargo.lock" ? "cargo" :
    lockfile.ecosystem === "npm" && (name === "package-lock.json" || name === "npm-shrinkwrap.json") ? "npm" : null;
}

function cargoEdges(rows: unknown, nodeRows: unknown): Edge[] | null {
  if (!Array.isArray(rows) || rows.length > MAX_EDGES || !Array.isArray(nodeRows) || nodeRows.length > MAX_NODES)
    return null;
  const nodes = new Map<number, { name: string; version: string }>();
  for (const raw of nodeRows) {
    const node = object(raw);
    if (!node || !integer(node.row, nodeRows.length) || nodes.has(node.row) ||
      !cargoAtom(node.name) || !cargoAtom(node.version)) return null;
    nodes.set(node.row, { name: node.name, version: node.version });
  }
  const edges: Edge[] = [];
  for (const raw of rows) {
    const row = object(raw);
    const target = object(row?.target);
    if (!row || !target || !integer(row.fromRow, nodeRows.length) || !cargoAtom(row.name) ||
      (row.version !== undefined && row.version !== null && !cargoAtom(row.version)) ||
      typeof row.sourceQualified !== "boolean") return null;
    const from = nodes.get(row.fromRow);
    if (!from) return null;
    const version = typeof row.version === "string" ? row.version : null;
    let observed: string | null = null;
    let state: EdgeEvidenceState;
    switch (target.kind) {
      case "resolved": {
        if (!integer(target.row, nodeRows.length)) return null;
        const to = nodes.get(target.row);
        if (!to || to.name !== row.name || (version !== null && to.version !== version)) return null;
        observed = "#" + target.row + " " + to.name + " " + to.version;
        state = "recorded";
        break;
      }
      case "ambiguous": state = "ambiguous"; break;
      case "unobserved": state = "not-observed"; break;
      default: return null;
    }
    edges.push({
      from: "#" + row.fromRow + " " + from.name + " " + from.version,
      requested: row.name + (version === null ? "" : " " + version),
      observed, state, scope: null, sourceQualified: row.sourceQualified,
    });
  }
  return edges;
}

function npmEdges(rows: unknown): Edge[] | null {
  if (!Array.isArray(rows) || rows.length > MAX_EDGES) return null;
  const seen = new Set<string>();
  const edges: Edge[] = [];
  for (const raw of rows) {
    const row = object(raw);
    const placement = object(row?.placement);
    if (!row || !placement || !npmLocation(row.from, true) || !npmName(row.name) ||
      typeof row.scope !== "string" || !["runtime", "development", "optional", "peer"].includes(row.scope))
      return null;
    const id = JSON.stringify([row.from, row.name, row.scope]);
    if (seen.has(id)) return null;
    seen.add(id);
    if ((row.scope === "peer") !== (placement.kind === "peer-not-evaluated")) return null;
    let observed: string | null = null;
    let state: EdgeEvidenceState;
    switch (placement.kind) {
      case "observed":
      case "linked-unknown":
        if (!npmLocation(placement.location, placement.kind === "linked-unknown")) return null;
        observed = placement.location || "(lockfile root)";
        state = placement.kind === "observed" ? "recorded" : "linked-unknown";
        break;
      case "unobserved": state = "not-observed"; break;
      case "conflicting-scopes": state = "conflicting-scopes"; break;
      case "peer-not-evaluated": state = "peer-not-evaluated"; break;
      default: return null;
    }
    edges.push({
      from: row.from || "(lockfile root)", requested: row.name, observed, state,
      scope: row.scope, sourceQualified: false,
    });
  }
  return edges;
}

function goChecksumKinds(rows: unknown): GoChecksumKinds | null {
  if (!Array.isArray(rows) || rows.length > 4096) return null;
  const seen = new Set<string>();
  const kinds = { total: rows.length, archiveOnly: 0, manifestOnly: 0, both: 0 };
  for (const raw of rows) {
    const row = object(raw);
    if (!row || typeof row.module !== "string" || row.module.length < 1 || row.module.length > 512 ||
      row.module.split("/").some((part) => part === "." || part === ".." || !/^[A-Za-z0-9_.~-]+$/u.test(part)) ||
      typeof row.version !== "string" || row.version.length > 128 || !/^v[0-9][A-Za-z0-9.+-]*$/u.test(row.version) ||
      typeof row.archive !== "boolean" || typeof row.manifest !== "boolean" || (!row.archive && !row.manifest))
      return null;
    const key = JSON.stringify([row.module, row.version]);
    if (seen.has(key)) return null;
    seen.add(key);
    if (row.archive && row.manifest) kinds.both++;
    else if (row.archive) kinds.archiveOnly++;
    else kinds.manifestOnly++;
  }
  return kinds;
}

type ObservedEdges = Extract<LockfileEvidence, { status: "observed" }>["edges"];
export type EvidenceSort = "recorded" | "request" | "status";

export function filterEvidenceEdges(edges: ObservedEdges, query: string, state: string, sort: EvidenceSort) {
  const term = query.slice(0, 128).trim().toLowerCase();
  const filtered = edges.filter((row) => (state === "all" || row.state === state) &&
    (!term || [row.from, row.requested, row.observed ?? ""].some((s) => s.toLowerCase().includes(term))));
  if (sort === "request") filtered.sort((a, b) =>
    a.requested.localeCompare(b.requested) || a.from.localeCompare(b.from));
  else if (sort === "status") filtered.sort((a, b) =>
    EDGE_LABELS[a.state].localeCompare(EDGE_LABELS[b.state]) || a.requested.localeCompare(b.requested));
  return filtered;
}

function pythonInventory(raw: unknown): LockfileEvidence {
  const details = object(raw);
  if (raw === null || raw === undefined)
    return { status: "not-recorded", message: "This artifact did not record the Python lockfile inventory." };
  if (details?.status === "unavailable") return details.reason === "Unsupported Python lock version"
    ? { status: "unsupported", message: "This Python lockfile version is unsupported." }
    : { status: "unavailable", message: "The analyzer withheld the Python lockfile inventory." };
  const malformed: LockfileEvidence = { status: "invalid", message: "Invalid Python package observation metadata; no packages are asserted." };
  if (details?.status !== "observed" || !Array.isArray(details.packages) || details.packages.length > 16_384)
    return malformed;
  const counts = new Map<string, number>();
  const rows: Omit<PythonLockRow, "alternatives">[] = [];
  let unpinned = 0;
  let constrained = 0;
  for (const rawPackage of details.packages) {
    const pkg = object(rawPackage);
    if (!pkg || typeof pkg.name !== "string" || !/^[a-z0-9](?:[a-z0-9-]{0,254}[a-z0-9])?$/u.test(pkg.name) ||
      typeof pkg.hasUnresolvedConstraints !== "boolean") return malformed;
    let version: string | null = null;
    if (pkg.version === undefined || pkg.version === null) unpinned++;
    else {
      if (typeof pkg.version !== "string" || !/^[A-Za-z0-9._!+-]{1,128}$/u.test(pkg.version) ||
        !/[0-9]/u.test(pkg.version)) return malformed;
      version = pkg.version;
    }
    if (pkg.hasUnresolvedConstraints) constrained++;
    counts.set(pkg.name, (counts.get(pkg.name) ?? 0) + 1);
    rows.push({ name: pkg.name, version, constraint: pkg.hasUnresolvedConstraints });
  }
  const packages = rows.map((row) => ({ ...row, alternatives: counts.get(row.name) ?? 0 }));
  const withAlternatives = [...counts.values()].filter((count) => count > 1).length;
  return { status: "python-inventory", packages, withAlternatives, unpinned, constrained };
}

export function lockfileEvidence(lockfile: LockfileRecord & Extensions): LockfileEvidence {
  if (!path(lockfile.path)) return { status: "invalid", message: "The artifact has an invalid lockfile path." };
  const fileName = lockfile.path.split("/").at(-1);
  if (lockfile.ecosystem === "pypi" && (fileName === "pylock.toml" || /^pylock\.[^.]+\.toml$/u.test(fileName ?? ""))) {
    const observed = pythonInventory(lockfile.pythonLock);
    if (lockfile.status !== "parsed" && observed.status !== "unsupported")
      return { status: "unavailable", message: "The Python lockfile was not observed completely." };
    return observed;
  }
  if (lockfile.ecosystem === "go" && lockfile.path.split("/").at(-1) === "go.sum") {
    const checksum = object(lockfile.goChecksums);
    if (checksum?.status === "observed" && lockfile.status === "parsed") {
      const kinds = goChecksumKinds(checksum.records);
      return kinds ? { status: "checksum-only", kinds } :
        { status: "invalid", message: "Go checksum record-kind metadata could not be reconciled." };
    }
    if (checksum?.status === "unavailable" || lockfile.status !== "parsed") return {
      status: "unavailable", message: "No Go checksum observations were available. This view does not assert a Go dependency graph.",
    };
    if (lockfile.goChecksums !== undefined && lockfile.goChecksums !== null) return {
      status: "invalid", message: "The artifact contains unsupported Go checksum metadata.",
    };
    return { status: "not-recorded", message: "No Go checksum observations were recorded. This view does not assert a Go dependency graph." };
  }
  const ecosystem = ecosystemForLockfile(lockfile);
  if (ecosystem === null) return {
    status: "unsupported", message: "Relationship evidence is available only for Cargo.lock and npm package-lock or shrinkwrap v2/v3.",
  };
  const raw = ecosystem === "cargo" ? lockfile.cargoProvenance : lockfile.npmProvenance;
  // Detailed source strings in imported records are never displayed, copied or exported.
  if (lockfile.status !== "parsed") return {
    status: "unavailable", message: "This lockfile was not read completely. No relationships are asserted.",
  };
  if (raw === undefined || raw === null) return {
    status: "not-recorded", message: "This artifact did not record relationship evidence for this lockfile.",
  };
  const details = object(raw);
  if (details?.status === "unavailable") {
    const unsupported = details.reason === "npm placement evidence requires package-lock v2 or v3" ||
      details.reason === "legacy Cargo root-edge coverage is unavailable";
    return unsupported
      ? { status: "unsupported", message: "This lockfile version does not support relationship evidence." }
      : { status: "unavailable", message: "The analyzer withheld this lockfile’s relationship evidence." };
  }
  if (details?.status !== "observed") return {
    status: "invalid", message: "The artifact contains unsupported or malformed relationship evidence.",
  };
  const edges = ecosystem === "cargo" ? cargoEdges(details.edges, details.nodes) : npmEdges(details.edges);
  return edges ? { status: "observed", ecosystem, edges } :
    { status: "invalid", message: "The lockfile graph could not be reconciled to its recorded endpoints." };
}

export function listEvidenceFiles(lockfiles: readonly LockfileRecord[]) {
  const candidates = lockfiles.slice(0, LOCKFILE_VIEW_LIMIT);
  const identities = new Map<string, number>();
  for (const file of candidates) {
    const id = JSON.stringify([file.ecosystem, file.path]);
    identities.set(id, (identities.get(id) ?? 0) + 1);
  }
  const files = candidates.flatMap((file) => {
    const id = JSON.stringify([file.ecosystem, file.path]);
    return identities.get(id) === 1 && path(file.path) ? [{ id, file }] : [];
  });
  return { files, excluded: candidates.length - files.length, outside: lockfiles.length - candidates.length };
}
