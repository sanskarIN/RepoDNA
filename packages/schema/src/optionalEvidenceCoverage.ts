type CoverageRecord = Record<string, unknown>;
const MAX_COVERAGE_ARRAY_ROWS = 2048;
const COVERAGE_PATHS = {
  releases: "evolution.releaseWindows",
  releaseModules: "evolution.releaseWindows[].moduleComparison",
  releaseComplexity: "evolution.releaseWindows[].complexityComparison",
  releaseDependencies: "evolution.releaseWindows[].dependencyComparison",
  snapshotComplexity: "evolution.snapshots[].architecture.lexicalComplexity",
  movement: "insights.recentChanges.directoryMovements",
  workspace: "architecture.workspace.cargoExcludes",
  cargo: "dependencies.lockfiles[].cargoProvenance",
  npm: "dependencies.lockfiles[].npmProvenance",
  go: "dependencies.lockfiles[].goChecksums",
  python: "dependencies.lockfiles[].pythonLock",
} as const;

export interface OptionalEvidenceCoverage {
  /** Known field names only; never package, path, tag or requirement values. */
  uncovered: Array<typeof COVERAGE_PATHS[keyof typeof COVERAGE_PATHS]>;
  /** At least one stale-schema optional collection could not be scanned in full. */
  scanLimitReached: boolean;
}

function record(value: unknown): CoverageRecord | null {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    ? value as CoverageRecord
    : null;
}

function own(record: CoverageRecord | null, key: string): unknown {
  return record !== null && Object.hasOwn(record, key) ? record[key] : undefined;
}

export function optionalEvidenceCoverage(
  artifact: unknown,
  schema: unknown,
): OptionalEvidenceCoverage {
  const root = record(artifact);
  const definitions = record(own(record(schema), "$defs"));
  const uncovered: OptionalEvidenceCoverage["uncovered"] = [];
  let scanLimitReached = false;

  const schemaHas = (definition: string, field: string) =>
    own(record(own(record(own(definitions, definition)), "properties")), field) !== undefined;
  const check = (
    object: unknown,
    definition: string,
    field: string,
    label: OptionalEvidenceCoverage["uncovered"][number],
  ) => {
    if (!schemaHas(definition, field) && own(record(object), field) !== undefined)
      uncovered.push(label);
  };
  const checkRows = (
    collection: unknown,
    fields: readonly (readonly [string, string, OptionalEvidenceCoverage["uncovered"][number]])[],
    nested?: string,
  ) => {
    if (!Array.isArray(collection)) return;
    const missing = fields.filter(([definition, field]) => !schemaHas(definition, field));
    if (missing.length === 0) return;
    const found = new Set<OptionalEvidenceCoverage["uncovered"][number]>();
    const length = Math.min(collection.length, MAX_COVERAGE_ARRAY_ROWS);
    for (let index = 0; index < length && found.size < missing.length; index++) {
      const row = record(collection[index]);
      const target = nested ? record(own(row, nested)) : row;
      for (const [, field, label] of missing) {
        if (own(target, field) !== undefined) found.add(label);
      }
    }
    for (const [, , label] of missing) {
      if (found.has(label)) uncovered.push(label);
    }
    if (collection.length > length && found.size < missing.length) scanLimitReached = true;
  };

  const evolution = record(own(root, "evolution"));
  check(evolution, "EvolutionReport", "releaseWindows", COVERAGE_PATHS.releases);
  checkRows(own(evolution, "releaseWindows"), [
    ["ReleaseWindow", "moduleComparison", COVERAGE_PATHS.releaseModules],
    ["ReleaseWindow", "complexityComparison", COVERAGE_PATHS.releaseComplexity],
    ["ReleaseWindow", "dependencyComparison", COVERAGE_PATHS.releaseDependencies],
  ]);
  checkRows(own(evolution, "snapshots"), [
    ["SnapshotArchitecture", "lexicalComplexity", COVERAGE_PATHS.snapshotComplexity],
  ], "architecture");
  const insight = record(own(root, "insights"));
  check(own(insight, "recentChanges"), "RecentChanges", "directoryMovements", COVERAGE_PATHS.movement);
  const architecture = record(own(root, "architecture"));
  check(own(architecture, "workspace"), "WorkspaceInfo", "cargoExcludes", COVERAGE_PATHS.workspace);
  const dependencies = record(own(root, "dependencies"));
  checkRows(own(dependencies, "lockfiles"), [
    ["LockfileRecord", "cargoProvenance", COVERAGE_PATHS.cargo],
    ["LockfileRecord", "npmProvenance", COVERAGE_PATHS.npm],
    ["LockfileRecord", "goChecksums", COVERAGE_PATHS.go],
    ["LockfileRecord", "pythonLock", COVERAGE_PATHS.python],
  ]);
  return { uncovered, scanLimitReached };
}
