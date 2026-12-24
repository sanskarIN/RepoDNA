import { useState } from "react";
import { Note } from "../components/common";
import type { LockfileEvidence } from "../lib/lockfileEvidence";
import { recordedLockRoute, type RecordedRoute } from "../lib/recordedLockRoute";

type Edges = Extract<LockfileEvidence, { status: "observed" }>["edges"];

export function RecordedLockRoute({ edges }: { edges: Edges }) {
  const [from, setFrom] = useState("");
  const [to, setTo] = useState("");
  const [result, setResult] = useState<RecordedRoute | null>(null);
  return <details>
    <summary>Find a directed path in this lockfile</summary>
    <p>Copy the exact endpoint labels from the recorded rows below. Cargo labels include the numbered row; npm uses the captured location or (lockfile root).</p>
    <form onSubmit={(event) => {
      event.preventDefault();
      setResult(recordedLockRoute(edges, from.trim(), to.trim()));
    }}>
      <label>From endpoint{" "}<input value={from} required maxLength={1024} onChange={(event) => {
        setFrom(event.currentTarget.value);
        setResult(null);
      }} /></label>{" "}
      <label>To endpoint{" "}<input value={to} required maxLength={1024} onChange={(event) => {
        setTo(event.currentTarget.value);
        setResult(null);
      }} /></label>{" "}
      <button type="submit">Find recorded path</button>
    </form>
    <p role="status" aria-atomic="true">{result?.status === "found" ? `Found one path with ${result.chain.length - 1} recorded steps.` :
      result?.status === "unknown-endpoint" ? "An endpoint does not match a captured row label." :
      result?.status === "same-endpoint" ? "Choose two different endpoints." :
      result?.status === "not-observed" ? "No recorded path of up to 8 steps was found." : ""}</p>
    {result?.status === "found" && <ol className="lock-evidence-list" aria-label="Recorded path">
      {result.chain.map((endpoint) => <li key={endpoint}><code><bdi>{endpoint}</bdi></code></li>)}
    </ol>}
    <Note>Only the selected lockfile and recorded edges are used. Unknown targets, peer relationships and links are not followed. No recorded path does not rule out a connection; a path is not runtime reachability or proof of installation.</Note>
  </details>;
}
