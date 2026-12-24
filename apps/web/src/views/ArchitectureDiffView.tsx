import { useEffect, useRef, useState } from "react";
import { CommandBox, Empty, ErrorBox, Note, PageHeader, Panel } from "../components/common";
import {
  GRAPH_DISPOSITIONS, readArchitectureDiff, type ArchitectureDiff, type GraphCoverage,
  type GraphDisposition, type GraphEvidence,
} from "../lib/architectureDiff";
import "./architectureDiff.css";

const PAGE_SIZE = 20;
const LABEL: Record<GraphDisposition, string> = {
  recordedOnBoth: "Recorded in both",
  recordedEvidenceChanged: "Recorded evidence changed",
  recordedOnlyBefore: "Recorded only before",
  recordedOnlyAfter: "Recorded only after",
  notObservedBefore: "Not observed before (incomplete coverage)",
  notObservedAfter: "Not observed after (incomplete coverage)",
};
type State =
  | { status: "idle" | "reading" }
  | { status: "error"; message: string }
  | { status: "ready"; name: string; report: ArchitectureDiff };
const text = (value: string) => <code className="graph-diff-endpoint"><bdi>{value}</bdi></code>;

function Coverage({ label, side }: { label: string; side: GraphCoverage }) {
  return <div>
    <h3>{label}</h3>
    <p>Architecture: {side.architecture}. Inventory: {side.structure}. Unresolved imports: {side.unresolvedImports}.</p>
    {side.incomplete && <Note caution>
      Coverage is incomplete on this side. A missing edge may not have been recorded.
      {side.fileEdgesTruncated && " File-edge collection was truncated."}
      {side.structureTruncated && " File inventory was truncated."}
    </Note>}
  </div>;
}

function Evidence({ label, side, isFile }: { label: string; side: GraphEvidence | null; isFile: boolean }) {
  if (!side) return <p><strong>{label}:</strong> No record was included for this side.</p>;
  return <div>
    <h4>{label}</h4>
    <p>{side.records} records, {side.weakest} to {side.strongest} confidence.</p>
    {isFile ? <p>Earliest source line: {side.firstSourceLine || "not recorded"}.</p>
      : <p>Recorded module support weight: {side.moduleSupport}.</p>}
    <p>Records by confidence: {side.counts[3]} high, {side.counts[2]} medium, {side.counts[1]} low, {side.counts[0]} unavailable.</p>
  </div>;
}

function EdgeList({ report }: { report: ArchitectureDiff }) {
  const [filter, setFilter] = useState("all");
  const [scope, setScope] = useState("all");
  const [page, setPage] = useState(0);
  const rows = report.edges.filter((row) => (filter === "all" || filter === row.disposition) &&
    (scope === "all" || (scope === "files") === (row.fileKind !== null)));
  const start = page * PAGE_SIZE;
  return <Panel title="Recorded directed edges">
    <p>In each row, the source depends on the target. Direction and file-edge mechanism are part of the identity.</p>
    <div className="graph-diff-controls">
      <label>Observation{" "}<select value={filter} onChange={(event) => {
        setFilter(event.currentTarget.value);
        setPage(0);
      }}>
        <option value="all">All observations</option>
        {GRAPH_DISPOSITIONS.map((kind) => <option value={kind} key={kind}>{LABEL[kind]}</option>)}
      </select></label>
      <label>Graph{" "}<select value={scope} onChange={(event) => {
        setScope(event.currentTarget.value);
        setPage(0);
      }}>
        <option value="all">Files and modules</option>
        <option value="files">File edges</option>
        <option value="modules">Module edges</option>
      </select></label>
    </div>
    {rows.length === 0 ? <Empty>No included rows match these filters. This does not establish that the underlying dependency is absent.</Empty> :
      <ul className="graph-diff-rows">
        {rows.slice(start, start + PAGE_SIZE).map((row) => <li key={JSON.stringify([row.from, row.to, row.fileKind])}>
          <details>
            <summary>{text(row.from)}{" depends on "}{text(row.to)}
              {" · "}{row.fileKind === null ? "module graph" : "file " + row.fileKind}
              {" · "}{LABEL[row.disposition]}</summary>
            <div className="graph-diff-sides">
              <Evidence label="Before" side={row.before} isFile={row.fileKind !== null} />
              <Evidence label="After" side={row.after} isFile={row.fileKind !== null} />
            </div>
          </details>
        </li>)}
      </ul>}
    {rows.length > PAGE_SIZE && <nav className="graph-diff-controls" aria-label="Included edge pages">
      <button type="button" disabled={page === 0} onClick={() => setPage(page - 1)}>Previous</button>
      <span role="status">{start + 1}–{Math.min(rows.length, start + PAGE_SIZE)} of {rows.length} included edges</span>
      <button type="button" disabled={start + PAGE_SIZE >= rows.length} onClick={() => setPage(page + 1)}>Next</button>
    </nav>}
  </Panel>;
}

export function ArchitectureDiffView() {
  const [state, setState] = useState<State>({ status: "idle" });
  const pending = useRef<AbortController | null>(null);
  useEffect(() => () => pending.current?.abort(), []);

  const reset = () => {
    pending.current?.abort();
    pending.current = null;
    setState({ status: "idle" });
  };
  const load = async (file: File) => {
    pending.current?.abort();
    const controller = new AbortController();
    pending.current = controller;
    setState({ status: "reading" });
    try {
      const report = await readArchitectureDiff(file, controller.signal);
      if (pending.current === controller && !controller.signal.aborted)
        setState({ status: "ready", name: file.name, report });
    } catch (error) {
      if (pending.current === controller && !controller.signal.aborted)
        setState({ status: "error", message: error instanceof Error ? error.message : "Could not open the report." });
    } finally {
      if (pending.current === controller) pending.current = null;
    }
  };

  return <div className="graph-diff">
    <PageHeader title="Architecture evidence diff">
      Read a local comparison of directed file and module edges already recorded in two offline snapshots.
    </PageHeader>
    <Panel title="Open comparison JSON">
      <label htmlFor="graph-comparison-json">Architecture comparison JSON (up to 16 MiB)</label>{" "}
      <input id="graph-comparison-json" type="file" accept=".json,application/json" onChange={(event) => {
        const selection = event.currentTarget.files;
        const count = selection?.length ?? 0;
        const file = selection?.[0];
        event.currentTarget.value = "";
        if (count > 1) {
          pending.current?.abort();
          pending.current = null;
          setState({ status: "error", message: "Choose one architecture comparison JSON file." });
        } else if (file) void load(file);
      }} />
      <p>Nothing is uploaded or stored, and this view does not open Git, paths, or repository files.</p>
      {state.status === "idle" && <details>
        <summary>Create this comparison in a terminal</summary>
        <CommandBox lines={["repodna compare before.repodna after.repodna --architecture-edges --format json --output edges.json"]} />
        <p>Use two existing local analysis artifacts. The CLI does not scan a repository in this mode. The viewer does not accept general comparison JSON, a repository analysis artifact, or a Time Machine export.</p>
      </details>}
      {state.status === "reading" && <p role="status">Reading comparison…</p>}
      {state.status === "error" && <ErrorBox>{state.message} Use the JSON output from <code>compare --architecture-edges --format json</code>.</ErrorBox>}
      {state.status === "ready" && <p role="status">Loaded {text(state.name)}.</p>}
      {state.status !== "idle" && <button type="button" onClick={reset}>Clear comparison</button>}
    </Panel>
    {state.status === "ready" && <>
      <Panel title="Snapshot coverage and limitations">
        <div className="graph-diff-sides">
          <Coverage label="Before snapshot" side={state.report.beforeCoverage} />
          <Coverage label="After snapshot" side={state.report.afterCoverage} />
        </div>
        <p>{state.report.method}</p>
        <Note caution>Recorded-only edges do not prove real additions or deletions or identify renamed dependencies. The report does not verify repository identity, chronology, or runtime behavior.</Note>
      </Panel>
      <Panel title="All report totals">
        <p>{state.report.edges.length} edge rows included out of {state.report.expected} summarized.</p>
        {state.report.outputTruncated && <Note caution>
          The report was truncated. Filters and edge details only use the rows present in the selected file.
        </Note>}
        <dl className="graph-diff-totals">
          {GRAPH_DISPOSITIONS.map((kind) => <div key={kind}>
            <dt>{LABEL[kind]}</dt><dd>{state.report.totals[kind]}</dd>
          </div>)}
        </dl>
      </Panel>
      <EdgeList report={state.report} />
    </>}
  </div>;
}
