import { useMemo, useState } from "react";
import { confidenceLabel } from "@repodna/schema";
import { Empty, Note, PageHeader, Panel, SectionStatus } from "../components/common";
import { maintenanceCoverage, selectMaintenanceLeads, type MaintenanceLead } from "../lib/maintenanceLeads";
import { href } from "../lib/router";
import { useDataset } from "../state";
import "./maintenance.css";

function Threshold({ metric, result, unit, strict = false }: {
  metric: string; result: { value: number; threshold: number }; unit: string; strict?: boolean;
}) {
  return <div>
    <dt>{metric}</dt>
    <dd>{result.value} {unit}; captured cutoff {strict ? ">" : "≥"} {result.threshold} {unit}</dd>
  </div>;
}

function Lead({ lead }: { lead: MaintenanceLead }) {
  const f = lead.finding;
  return <article className="maintenance-lead">
    <h3><code><bdi>{lead.path}</bdi></code></h3>
    <p>Captured analysis confidence: {confidenceLabel(f.confidence)}. Review lead, not a defect or a score.</p>
    <dl className="maintenance-metrics">
      <Threshold metric="Observed touching commits" result={lead.recent} unit="commits" />
      {lead.cyclomatic && <Threshold metric="Approximate function complexity" result={lead.cyclomatic} unit="paths" />}
      {lead.size && <Threshold metric="Recorded file size" result={lead.size} unit="lines" strict />}
      <div><dt>Direct source importers observed</dt><dd>{lead.sourceImporters ?? "Not recorded"}</dd></div>
      <div><dt>Direct test importers observed</dt><dd>{lead.testImporters ?? "Not recorded"}</dd></div>
      <div><dt>Recorded cycle through this file</dt><dd>{lead.fileCycleWitnessLength === null ? "Not recorded" : `${lead.fileCycleWitnessLength} file-to-file steps`}</dd></div>
    </dl>
    <details>
      <summary>Captured evidence and review steps</summary>
      {f.summary && <p>{f.summary}</p>}
      {lead.ranges.length > 0 && <ul>
        {lead.ranges.map((e, index) => <li key={index}>
          {e.endLine && e.endLine !== e.line ? <>Lines {e.line}–{e.endLine}</> : <>Line {e.line}</>}
          {e.note && <>: {e.note}</>}
        </li>)}
      </ul>}
      {f.method && <p><strong>Method:</strong> {f.method}</p>}
      {(f.limitations ?? []).length > 0 && <ul>
        {f.limitations?.slice(0, 8).map((item, index) => <li key={index}>{item}</li>)}
      </ul>}
      {(f.nextSteps ?? []).length > 0 && <ol>
        {f.nextSteps?.slice(0, 8).map((item, index) => <li key={index}>{item}</li>)}
      </ol>}
    </details>
  </article>;
}

export function Maintenance() {
  const { dna } = useDataset();
  const [signal, setSignal] = useState("all");
  const [sort, setSort] = useState("recorded");
  const coverage = useMemo(() => maintenanceCoverage(dna), [dna]);
  const selection = useMemo(() => selectMaintenanceLeads(dna.findings, coverage.importersAvailable),
    [dna.findings, coverage.importersAvailable]);
  const leads = coverage.canInterpret ? selection.leads.filter((lead) =>
    signal === "all" || (signal === "complexity" ? lead.cyclomatic !== null : lead.size !== null)) : [];
  if (sort === "recent") leads.sort((a, b) => b.recent.value - a.recent.value);
  else if (sort === "path") leads.sort((a, b) => a.path.localeCompare(b.path));

  return <div className="maintenance-view">
    <PageHeader title="Maintenance review">
      Review recorded source files that combine recent changes with a captured size or complexity signal. RepoDNA does not score technical debt.
    </PageHeader>
    <Panel title="What evidence is available">
      <p>{coverage.historyWindow === null ? "The artifact has no recorded recent commit window." :
        "The recorded recent window is " + coverage.historyWindow + " days ending at the latest analyzed commit."}</p>
      <dl className="maintenance-metrics">
        <div><dt>Source inventory</dt><dd>{dna.structure.status}</dd></div>
        <div><dt>Code quality</dt><dd>{dna.codeQuality.status}</dd></div>
        <div><dt>Git activity</dt><dd>{dna.git.status}</dd></div>
        <div><dt>Recorded architecture</dt><dd>{dna.architecture.status}</dd></div>
      </dl>
      {coverage.notes.length > 0 && <Note caution>{coverage.notes.join(" ")}</Note>}
      <SectionStatus status={dna.architecture.status} notes={dna.architecture.notes} />
      <Note>Importer counts refer to distinct recorded direct dependents, not every caller. A test-file importer does not show that the code ran or was covered by a test. “Not recorded” is not zero.</Note>
      <p>For repository-wide observations, <a href={href("/quality")}>open Code quality</a>.</p>
    </Panel>
    <Panel title="Recorded maintenance leads">
      {!coverage.canInterpret ? <Empty>Without usable source inventory, code quality and a recent Git window, this snapshot cannot support maintenance prioritization.</Empty> :
        selection.leads.length === 0 ? <Empty>No supported active maintenance leads were recorded in this artifact. Older snapshots may not include this finding; absence does not mean the code is free of debt.</Empty> :
          <>
            <div className="maintenance-controls">
              <label>Captured signal{" "}<select value={signal} onChange={(event) => setSignal(event.currentTarget.value)}>
                <option value="all">All supported leads</option>
                <option value="complexity">Function complexity</option>
                <option value="size">File size</option>
              </select></label>
              <label>Sort{" "}<select value={sort} onChange={(event) => setSort(event.currentTarget.value)}>
                <option value="recorded">Recorded order</option>
                <option value="recent">Touching commits</option>
                <option value="path">File path</option>
              </select></label>
            </div>
            <p role="status">Showing {leads.length} of {selection.leads.length} supported leads.</p>
            {leads.length === 0 ? <Empty>No captured leads match this filter.</Empty> :
              leads.map((lead) => <Lead key={lead.finding.id} lead={lead} />)}
          </>}
      {selection.excluded > 0 && <Note caution>{selection.excluded} ambiguous or incomplete records were not used.</Note>}
      {selection.suppressed > 0 && <p>{selection.suppressed} suppressed records are excluded.</p>}
      {selection.omitted > 0 && <p>{selection.omitted} more eligible imported records are not displayed.</p>}
    </Panel>
  </div>;
}
