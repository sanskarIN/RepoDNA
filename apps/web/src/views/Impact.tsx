import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { CommandBox, Empty, ErrorBox, Note, PageHeader, Panel } from "../components/common";
import { readImpactReport, type ImportedImpactProjection, type ImportedImpactReport } from "../lib/impactReport";
import { filterImpactRows, type ImpactFilters } from "../lib/impactFilters";
import "./impact.css";

const PAGE = 20;
type ImportState =
  | { status: "empty" }
  | { status: "reading" }
  | { status: "error"; message: string }
  | { status: "ready"; fileName: string; report: ImportedImpactReport };

function Path({ children }: { children: string }) {
  return <code className="impact-path"><bdi>{children}</bdi></code>;
}

function Paged<T>({ rows, label, render, empty }: {
  rows: readonly T[]; label: string; render: (row: T) => ReactNode; empty?: string;
}) {
  const [page, setPage] = useState(0);
  if (!rows.length) return <Empty>{empty ?? ("No " + label + " included in this report.")}</Empty>;
  const offset = page * PAGE;
  return <>
    <ul className="impact-rows">
      {rows.slice(offset, offset + PAGE).map((row, index) => <li key={offset + index}>{render(row)}</li>)}
    </ul>
    {rows.length > PAGE && <nav aria-label={label + " pages"} className="impact-pager">
      <button type="button" disabled={page === 0} onClick={() => setPage(page - 1)}>Previous</button>
      <span role="status">{offset + 1}–{Math.min(rows.length, offset + PAGE)} of {rows.length} {label}</span>
      <button type="button" disabled={offset + PAGE >= rows.length} onClick={() => setPage(page + 1)}>Next</button>
    </nav>}
  </>;
}

function ProjectionPanel({ title, projection, depth, fileView = false }: {
  title: string; projection: ImportedImpactProjection; depth: number; fileView?: boolean;
}) {
  const [filters, setFilters] = useState<ImpactFilters>({ query: "", reach: "any", testsOnly: false });
  const rows = useMemo(() => filterImpactRows(projection.dependents, filters, fileView),
    [projection.dependents, filters, fileView]);
  const pageKey = JSON.stringify([filters.query, filters.reach, filters.testsOnly]);
  const caution = [
    projection.depthLimited ? "Other captured edges reached beyond the " + depth + "-hop search." : "",
    projection.byteLimited ? "The report reached its output size limit." : "",
    projection.omitted ? projection.omitted + " matching dependents were omitted." : "",
    projection.cyclesOmitted ? projection.cyclesOmitted + " cycle samples were omitted." : "",
  ].filter(Boolean);
  return (
    <Panel title={title}>
      <p>{projection.seeds} seeds with evidence · {projection.matched} matching dependents · {fileView ? projection.potentialTests + " classified test files" : "module projection"}</p>
      {caution.length > 0 && <Note caution>{caution.join(" ")}</Note>}
      {!projection.matched && <Note>No observed matches is not proof that a change has no effect.</Note>}
      {projection.dependents.length > 0 && <>
        <fieldset>
          <legend>Filter included {fileView ? "file" : "module"} dependents</legend>
          <label>Dependent or changed seed{" "}<input type="search" maxLength={128} value={filters.query}
            onChange={(event) => setFilters({ ...filters, query: event.currentTarget.value })} /></label>{" "}
          <label>Witness distance{" "}<select value={filters.reach} onChange={(event) => {
            const value = event.currentTarget.value;
            setFilters({ ...filters, reach: value === "direct" || value === "transitive" ? value : "any" });
          }}>
            <option value="any">All distances</option>
            <option value="direct">Direct (one hop)</option>
            <option value="transitive">Transitive (more than one hop)</option>
          </select></label>{" "}
          {fileView && <label><input type="checkbox" checked={filters.testsOnly}
            onChange={(event) => setFilters({ ...filters, testsOnly: event.currentTarget.checked })} /> Potential test files only</label>}
        </fieldset>
        <p role="status" aria-atomic="true">{rows.length} of {projection.dependents.length} included rows match. Omitted or unavailable rows are not searched.</p>
      </>}
      <Paged key={pageKey} empty={projection.dependents.length ? "No included dependents match these filters." : "No included dependents in this report."} rows={rows} label={title.toLowerCase() + " dependents"} render={(row) =>
        <details>
          <summary>
            <Path>{row.id}</Path>{" · "}{row.kind}, {row.distance} {row.distance === 1 ? "hop" : "hops"}
            {" · "}{row.confidence} evidence{fileView && row.potentialTest && " · potential test file"}
          </summary>
          <p>Changed seed: <Path>{row.seed}</Path>. This is one recorded witness in dependency direction, not a list of every possible route.</p>
          <ol className="impact-witness">
            {row.steps.map((step, i) => <li key={i}>
              <Path>{step.from}</Path>{" depends on "}<Path>{step.to}</Path>
              {" · "}{step.confidence} evidence{step.kind && ", " + step.kind}
              {step.line !== null && ", line " + step.line}
              {step.supportingFileEdges !== null && ", " + step.supportingFileEdges + " recorded file edges"}
            </li>)}
          </ol>
        </details>
      } />
      {(projection.cycles.length > 0 || projection.cyclesOmitted > 0) && <>
        <h3>Captured dependency cycles</h3>
        <p>Members are shown as a group, not as traversal order.</p>
        <Paged rows={projection.cycles} label={title.toLowerCase() + " cycle samples"} render={(row) =>
          <details>
            <summary>{row.memberCount} members, {row.members.length} shown</summary>
            <ul>{row.members.map((member) => <li key={member}><Path>{member}</Path></li>)}</ul>
          </details>
        } />
      </>}
    </Panel>
  );
}

function Scope({ report }: { report: ImportedImpactReport }) {
  const source = report.changeSource;
  return <Panel title="Scope and uncertainty">
    <p>Architecture: {report.architectureStatus}. File inventory: {report.structureStatus}. Revision: {
      report.revision ? <Path>{report.revision}</Path> : "not recorded"
    }.</p>
    {source.kind === "git" ? <>
      <p>Git range: <Path>{source.baseCommit}</Path> to <Path>{source.headCommit}</Path>.</p>
      <Note caution>Dependency evidence comes from HEAD only. Old paths do not include baseline dependents.</Note>
      {source.renameDetection
        ? <p>Git rename threshold: {source.renameDetection.similarityThresholdPercent}%. Inexact matching limit: {source.renameDetection.inexactCandidateLimit}. Completion is unknown; no reported rename does not prove none occurred.</p>
        : <p>This report does not include rename matching metadata.</p>}
    </> : <p>Explicit changed paths on the selected snapshot. No Git range or baseline comparison is asserted.</p>}
    {(report.fileEdgesTruncated || report.structureTruncated || report.rejectedRecords > 0 ||
      report.architectureStatus !== "analyzed" || report.structureStatus !== "analyzed") && <Note caution>
      Some records may be unavailable, incomplete or untrusted. Review the selected snapshot and rerun with fuller coverage before relying on a negative result.
      {report.rejectedRecords > 0 && " Rejected records: " + report.rejectedRecords + "."}
      {report.fileEdgesTruncated && " File edges truncated."}{report.structureTruncated && " File inventory truncated."}
    </Note>}
    <p>{report.methodology}</p>
    <Note>Static evidence for review and test selection. This report does not certify provenance or predict runtime behavior.</Note>
  </Panel>;
}

function Changes({ report }: { report: ImportedImpactReport }) {
  const records = report.changeSource.kind === "git" ? report.changeSource.records : null;
  return <>
    <Panel title="Changed paths">
      <Paged rows={report.changes} label="changed paths" render={(row) =>
        <><Path>{row.path}</Path>{" · "}{
          row.observation === "in-inventory" ? "In snapshot inventory" :
            row.observation === "edge-only" ? "Referenced by recorded evidence only" : "Not observed in this snapshot"
        }{row.module && <>{" · module "}<Path>{row.module}</Path></>}</>
      } />
    </Panel>
    {records !== null && <Panel title="Git change records">
      <Paged rows={records} label="Git records" render={(record) => record.path !== undefined
        ? <>{record.kind}{" · "}<Path>{record.path}</Path></>
        : <>{record.kind}{" · "}<Path>{record.oldPath}</Path>{" → "}<Path>{record.newPath}</Path>
          {" · Git similarity "}{record.similarity}%</>} />
    </Panel>}
  </>;
}

export function Impact() {
  const [state, setState] = useState<ImportState>({ status: "empty" });
  const ticket = useRef(0);
  const active = useRef<AbortController | null>(null);
  useEffect(() => () => { ticket.current++; active.current?.abort(); }, []);

  async function load(file: File) {
    const request = ++ticket.current;
    active.current?.abort();
    const reading = new AbortController();
    active.current = reading;
    setState({ status: "reading" });
    try {
      const report = await readImpactReport(file, reading.signal);
      if (ticket.current === request) setState({ status: "ready", fileName: file.name, report });
    } catch (error) {
      if (ticket.current === request) setState({
        status: "error", message: error instanceof Error ? error.message : "Could not open the impact report.",
      });
    } finally {
      if (active.current === reading) active.current = null;
    }
  }

  return <div className="impact-view">
    <PageHeader title="Change impact">Open a local RepoDNA impact JSON report to inspect static dependency evidence.</PageHeader>
    <Panel title="Open an impact report">
      <label htmlFor="impact-json">Impact JSON file (up to 32 MiB)</label>{" "}
      <input id="impact-json" type="file" accept=".json,application/json" onChange={(event) => {
        const selection = event.currentTarget.files;
        const count = selection?.length ?? 0;
        const file = selection?.[0];
        event.currentTarget.value = "";
        if (count > 1) {
          ticket.current++;
          active.current?.abort();
          setState({ status: "error", message: "Choose one impact JSON report at a time." });
        } else if (file) void load(file);
      }} />
      <p>Only this selected file is read. This view does not execute Git, analyze a repository, or upload or save the report.</p>
      {state.status === "empty" && <details><summary>How to create an impact report</summary>
        <p>Run this in a terminal with a clean Git checkout, then select the output file.</p>
        <CommandBox lines={['repodna impact . --git-base "HEAD^" --format json --no-store > ../impact.json']} />
        <p>The example writes to the parent directory to keep the Git checkout clean. Choose a new filename if that file already exists.</p>
      </details>}
      {state.status === "reading" && <p role="status">Reading impact report…</p>}
      {state.status === "error" && <ErrorBox>{state.message}</ErrorBox>}
      {state.status === "ready" && <p role="status">Loaded <Path>{state.fileName}</Path>.</p>}
      {state.status !== "empty" && <button type="button" onClick={() => {
        ticket.current++;
        active.current?.abort();
        setState({ status: "empty" });
      }}>Clear report</button>}
    </Panel>
    {state.status === "ready" && <>
      <Scope report={state.report} />
      <Changes report={state.report} />
      <ProjectionPanel title="File impact" projection={state.report.files} depth={state.report.maxDepth} fileView />
      <ProjectionPanel title="Module impact" projection={state.report.modules} depth={state.report.maxDepth} />
    </>}
  </div>;
}
