export type ImpactFilters = { query: string; reach: "any" | "direct" | "transitive"; testsOnly: boolean };
export type ImpactFilterRow = { id: string; seed: string; distance: number; potentialTest: boolean };

export function filterImpactRows<T extends ImpactFilterRow>(
  rows: readonly T[], { query, reach, testsOnly }: ImpactFilters, allowTestFilter: boolean,
): T[] {
  const terms = query.slice(0, 128).trim().toLowerCase().split(/\s+/u).filter(Boolean);
  return rows.filter((row) => {
    if ((reach === "direct" && row.distance !== 1) ||
        (reach === "transitive" && row.distance <= 1) ||
        (allowTestFilter && testsOnly && !row.potentialTest)) return false;
    const dependent = row.id.toLowerCase();
    const seed = row.seed.toLowerCase();
    return terms.every((term) => dependent.includes(term) || seed.includes(term));
  });
}
