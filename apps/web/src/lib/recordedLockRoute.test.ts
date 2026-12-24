import { describe, expect, it } from "vitest";
import type { LockfileEvidence } from "./lockfileEvidence";
import { recordedLockRoute } from "./recordedLockRoute";

type Edge = Extract<LockfileEvidence, { status: "observed" }>["edges"][number];
const edge = (from: string, observed: string, state: Edge["state"] = "recorded"): Edge =>
  ({ from, observed, state, requested: "pkg", scope: null, sourceQualified: false });

describe("recorded lockfile path", () => {
  it("returns a deterministic shortest witness despite a cycle and parallel edges", () => {
    expect(recordedLockRoute([
      edge("app", "a"), edge("app", "b"), edge("a", "app"), edge("a", "finish"),
      edge("a", "finish"), edge("b", "finish"),
    ], "app", "finish")).toEqual({ status: "found", chain: ["app", "a", "finish"] });
  });
  it("does not follow linked-unknown or peer edges or reverse observed directions", () => {
    const graph = [edge("root", "link", "linked-unknown"), edge("root", "peer", "peer-not-evaluated"),
      edge("link", "finish"), edge("peer", "finish")];
    expect(recordedLockRoute(graph, "root", "finish")).toEqual({ status: "not-observed" });
    expect(recordedLockRoute(graph, "finish", "link")).toEqual({ status: "not-observed" });
    expect(recordedLockRoute(graph, "root", "absent")).toEqual({ status: "unknown-endpoint" });
  });
  it("keeps equal name/version Cargo rows separate and limits the witness to eight hops", () => {
    expect(recordedLockRoute([edge("#1 pkg 1", "#3 dest 1"), edge("#2 pkg 1", "#4 different 1")],
      "#1 pkg 1", "#4 different 1")).toEqual({ status: "not-observed" });
    const graph = Array.from({ length: 9 }, (_, i) => edge(String(i), String(i + 1)));
    expect(recordedLockRoute(graph, "0", "8").status).toBe("found");
    expect(recordedLockRoute(graph, "0", "9")).toEqual({ status: "not-observed" });
    expect(recordedLockRoute(graph, "0", "0")).toEqual({ status: "same-endpoint" });
  });
});
