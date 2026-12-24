import { describe, expect, it } from "vitest";
import { filterImpactRows, type ImpactFilters } from "./impactFilters";

const rows = [
  { id: "src/a.ts", seed: "src/Shared.ts", distance: 1, potentialTest: false },
  { id: "tests/a.test.ts", seed: "src/Shared.ts", distance: 2, potentialTest: true },
  { id: "tests/b.test.ts", seed: "other.ts", distance: 1, potentialTest: true },
  { id: "legacy.ts", seed: "other.ts", distance: 0, potentialTest: false },
];
const defaults: ImpactFilters = { query: "", reach: "any", testsOnly: false };

describe("Impact displayed-row filters", () => {
  it("combines dependent and seed terms, direction and test classification without reordering", () => {
    expect(filterImpactRows(rows, { ...defaults, query: "a.test SHARED", reach: "transitive", testsOnly: true }, true)).toEqual([rows[1]]);
    expect(filterImpactRows(rows, { ...defaults, reach: "direct" }, true)).toEqual([rows[0], rows[2]]);
    expect(filterImpactRows(rows, { ...defaults, reach: "transitive" }, true)).toEqual([rows[1]]);
  });
  it("does not apply test classification when the projection does not have a test filter", () => {
    expect(filterImpactRows(rows, { ...defaults, testsOnly: true }, false)).toEqual(rows);
  });
});
