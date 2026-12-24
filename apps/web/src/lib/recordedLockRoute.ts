import type { LockfileEvidence } from "./lockfileEvidence";

type Edges = Extract<LockfileEvidence, { status: "observed" }>["edges"];
const MAX_HOPS = 8;

export type RecordedRoute =
  | { status: "unknown-endpoint" | "same-endpoint" | "not-observed" }
  | { status: "found"; chain: string[] };

/** Breadth-first witness over recorded targets only; preserves artifact order as tie-break. */
export function recordedLockRoute(edges: Edges, from: string, to: string): RecordedRoute {
  const known = new Set<string>();
  const adjacency = new Map<string, string[]>();
  for (const edge of edges) {
    known.add(edge.from);
    if (edge.state !== "recorded" || edge.observed === null) continue;
    known.add(edge.observed);
    const targets = adjacency.get(edge.from);
    if (targets) targets.push(edge.observed);
    else adjacency.set(edge.from, [edge.observed]);
  }
  if (!known.has(from) || !known.has(to)) return { status: "unknown-endpoint" };
  if (from === to) return { status: "same-endpoint" };
  const queue = [{ node: from, depth: 0 }];
  const parent = new Map<string, string | null>([[from, null]]);
  for (let i = 0; i < queue.length; i++) {
    const current = queue[i]!;
    if (current.depth >= MAX_HOPS) continue;
    for (const next of adjacency.get(current.node) ?? []) {
      if (parent.has(next)) continue;
      parent.set(next, current.node);
      if (next === to) {
        const chain = [next];
        let previous = current.node;
        chain.push(previous);
        while (previous !== from) {
          const step = parent.get(previous);
          if (step == null) return { status: "not-observed" };
          chain.push(step);
          previous = step;
        }
        return { status: "found", chain: chain.reverse() };
      }
      queue.push({ node: next, depth: current.depth + 1 });
    }
  }
  return { status: "not-observed" };
}
