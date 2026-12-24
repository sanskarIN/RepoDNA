import { useEffect, useRef, useState } from "react";
import { CommandBox, Empty, ErrorBox, Note, PageHeader, Panel } from "../components/common";
import {
  CARGO_STATES, EXCLUSIONS, ROOT_STATES, readArchitectureObservation, type ArchitectureObservation,
} from "../lib/architectureObservations";
import "./architectureObservations.css";

const PAGE = 20;
const SOURCE = { local_directory: "Local directory", saved_artifact: "Saved artifact",
  stored_snapshot: "Stored snapshot", non_directory_input: "Other input" } as const;
const GRAPH = { recorded: "Recorded graph evidence", partial: "Partial graph evidence",
  unavailable: "Graph evidence unavailable", limitExceeded: "Graph observation limit exceeded" } as const;
const WORKSPACE = { observedDeclarations: "Captured workspace declarations", noWorkspaceObserved: "No workspace observed",
  architectureUnavailable: "Architecture evidence unavailable", unsupportedWorkspaceTool: "Unsupported workspace tool",
  invalidWorkspaceManifest: "Workspace manifest invalid", limitExceeded: "Workspace observation limit exceeded" } as const;
const ROOT: Record<(typeof ROOT_STATES)[number], string> = {
  exactDeclarationWithPackageModule: "Exact declaration with captured package and module",
  exactDeclarationWithoutPackageModule: "Exact declaration with package but no observed module",
  exactDeclarationWithoutPackage: "Exact declaration without an observed package",
  exactDeclarationAmbiguous: "Exact declaration ambiguous",
  packageWithoutExactDeclaration: "Recorded package without an exact declaration",
  patternNotEvaluated: "Pattern not evaluated",
  patternMatchLimitExceeded: "Pattern matching limit exceeded",
  patternMatchesRecordedPackages: "Pattern has recorded package matches",
  patternNoRecordedMatch: "Pattern has no recorded match",
  patternCandidateWithPackageModule: "Pattern candidate with captured package and module",
  patternCandidateWithoutPackageModule: "Pattern candidate without an observed module",
  patternCandidateAmbiguous: "Pattern candidate ambiguous",
  invalidOrUnsupportedSelector: "Invalid or unsupported selector",
};
const EXCLUSION = { unknown: "Unknown", matchesRecordedExclusion: "Matches an observed exclusion",
  noMatchAmongRecordedExclusions: "No match among recorded exclusions", notRecorded: "No per-row exclusion observation recorded" } as const;
const CARGO = { recordedCandidate: "Recorded candidate", ambiguousTarget: "Ambiguous target",
  targetIdentityMismatch: "Target identity mismatch", targetNotCaptured: "Target not captured",
  directLocatorUnavailable: "Direct locator unavailable" } as const;
const CARGO_COVERAGE = { noCapturedCargoWorkspace: "No captured Cargo workspace",
  limitExceeded: "Cargo binding observation limit exceeded", recordedCandidates: "Recorded Cargo candidate data" } as const;

type State = { status: "idle" | "reading" } | { status: "error"; message: string } |
  { status: "ready"; report: ArchitectureObservation };

function Graph({ report }: { report: ArchitectureObservation }) {
  const [page, setPage] = useState(0);
  const graph = report.graph;
  const start = page * PAGE;
  return <Panel title="Captured graph counts">
    <p>{GRAPH[graph.status]}. Architecture: {graph.architecture}. Source inventory: {graph.structure}.</p>
    {graph.status === "unavailable" || graph.status === "limitExceeded" ?
      <Empty>File-pair metrics were not established. The report’s empty counters are not zero observed impact.</Empty> :
      <>
        <p>{graph.distinctPairs} distinct directed file pairs; {graph.unmappedPairs} with unknown source module; {graph.unresolvedImports} unresolved imports.</p>
        {(graph.fileEdgesTruncated || graph.structureTruncated) && <Note caution>
          {graph.fileEdgesTruncated && "Captured file edges were truncated. "}{graph.structureTruncated && "Captured inventory was truncated."}
        </Note>}
        <p>Within-module share is internal pairs divided by mapped outgoing pairs (internal plus cross-module). Targets with unknown ownership stay separate. These are static observations, not quality grades.</p>
        {graph.modules.length === 0 ? <Empty>No module observation rows were recorded.</Empty> :
          <ul className="architecture-observation-list">{graph.modules.slice(start, start + PAGE).map((module) => <li key={module.ordinal}>
            <strong>Module {module.ordinal}{module.name ? " · " + module.name : ""}</strong>
            <p>{module.inbound} inbound and {module.outbound} outbound recorded neighbors.</p>
            <p>{module.internal} internal · {module.cross} cross-module · {module.unknown} unknown-target outgoing pairs.</p>
            <p>Internal share of mapped pairs: {module.fraction ?
              module.fraction.numerator + " / " + module.fraction.denominator :
              "Not defined (no mapped pairs)"}.</p>
          </li>)}</ul>}
        {graph.modules.length > PAGE && <nav aria-label="Module observation pages" className="architecture-observation-controls">
          <button type="button" disabled={!page} onClick={() => setPage(page - 1)}>Previous</button>
          <span role="status">{start + 1}–{Math.min(start + PAGE, graph.modules.length)} of {graph.modules.length}</span>
          <button type="button" disabled={start + PAGE >= graph.modules.length} onClick={() => setPage(page + 1)}>Next</button>
        </nav>}
      </>}
  </Panel>;
}

function Workspace({ report }: { report: ArchitectureObservation }) {
  const workspace = report.workspace;
  return <Panel title="Workspace declarations and exclusions">
    <p>{WORKSPACE[workspace.status]}{workspace.tool && " · " + workspace.tool}.</p>
    {workspace.status === "observedDeclarations" && <>
      <dl className="architecture-observation-metrics">
        {ROOT_STATES.filter((kind) => workspace.declarations[kind]).map((kind) => <div key={kind}>
          <dt>{ROOT[kind]}</dt><dd>{workspace.declarations[kind]}</dd>
        </div>)}
      </dl>
      <p>Cargo exclusion observations: {workspace.exclusionsEvaluated ?
        "Evaluation recorded for supported selectors." : "No complete exclusion evaluation recorded."}</p>
      <dl className="architecture-observation-metrics">
        {EXCLUSIONS.filter((kind) => workspace.exclusions[kind]).map((kind) => <div key={kind}>
          <dt>{EXCLUSION[kind]}</dt><dd>{workspace.exclusions[kind]}</dd>
        </div>)}
      </dl>
    </>}
    <Note>Declaration patterns and exclusions refer only to captured rows. Unmatched, ambiguous and missing observations do not establish membership or exclusion. Selectors and raw locator paths are not displayed.</Note>
  </Panel>;
}

function Cargo({ report }: { report: ArchitectureObservation }) {
  const cargo = report.cargo;
  return <Panel title="Cargo declaration candidates">
    {cargo.bindings === null ? <Empty>{cargo.capture === "limit_exceeded" ?
      "Local declaration capture reached its input limit." :
      "No local Cargo declaration capture available for this source."}</Empty> :
      <>
        <p>{CARGO_COVERAGE[cargo.bindings.coverage]}.</p>
        {cargo.bindings.coverage === "recordedCandidates" && <>
          <dl className="architecture-observation-metrics">
            {CARGO_STATES.map((kind) => <div key={kind}>
              <dt>{CARGO[kind]}</dt><dd>{cargo.bindings?.results[kind]}</dd>
            </div>)}
          </dl>
          <p>{cargo.bindings.declarationsWithoutSource} declarations lacked an observed source module.</p>
          {cargo.bindings.truncated && <Note caution>Binding rows were truncated. These counts describe only the included observations.</Note>}
        </>}
      </>}
    <Note>These candidates are not resolutions or installs. This view does not open manifests, follow locators, or read other paths.</Note>
  </Panel>;
}

function Npm({ report }: { report: ArchitectureObservation }) {
  const [page, setPage] = useState(0);
  const npm = report.npm;
  const start = page * PAGE;
  return <Panel title="npm manifest and lock declaration comparison">
    <Note>Compares only retained sibling files. This is not workspace authority, package resolution, or installation evidence. Paths and request strings are not displayed.</Note>
    {npm.status !== "recorded" ? <Empty>{npm.status === "limitExceeded" ?
      "The local npm evidence limit was reached." : "No recorded npm sibling comparison is available."}</Empty> :
      <ul className="architecture-observation-list">{npm.pairs.slice(start, start + PAGE).map((pair) => <li key={pair.ordinal}>
        <strong>Observed pair {pair.ordinal}{pair.lockKind ? ": " + pair.lockKind : ""}</strong>
        <p>{pair.competing === "multipleLocksObserved" ?
          "Two competing lock files were observed; no declaration comparison was made." :
          "Coverage outside the retained scan is unknown; an ignored competing lock cannot be ruled out."}</p>
        {pair.detail === "recorded" ? <dl className="architecture-observation-metrics">
          <div><dt>Same recorded request</dt><dd>{pair.outcomes.sameRecordedRequest}</dd></div>
          <div><dt>Different recorded request</dt><dd>{pair.outcomes.differentRecordedRequest}</dd></div>
          <div><dt>Not recorded in the observed lock root</dt><dd>{pair.outcomes.notRecordedInLockRoot}</dd></div>
          <div><dt>Only recorded in lock root</dt><dd>{pair.outcomes.onlyRecordedInLockRoot}</dd></div>
        </dl> : pair.detail === "limitExceeded" ? <p>Comparison limit reached.</p> :
          pair.detail === "unavailable" ? <p>Declaration comparison unavailable.</p> : null}
      </li>)}</ul>}
    {npm.pairs.length > PAGE && <nav aria-label="npm observation pages" className="architecture-observation-controls">
      <button type="button" aria-disabled={page === 0} onClick={() => { if (page > 0) setPage(page - 1); }}>Previous</button>
      <span role="status">{start + 1}-{Math.min(start + PAGE, npm.pairs.length)} of {npm.pairs.length}</span>
      <button type="button" aria-disabled={start + PAGE >= npm.pairs.length}
        onClick={() => { if (start + PAGE < npm.pairs.length) setPage(page + 1); }}>Next</button>
    </nav>}
  </Panel>;
}

export function ArchitectureObservations() {
  const [state, setState] = useState<State>({ status: "idle" });
  const [idleMessage, setIdleMessage] = useState("");
  const input = useRef<HTMLInputElement>(null);
  const reportRegion = useRef<HTMLElement>(null);
  const current = useRef<AbortController | null>(null);
  useEffect(() => () => current.current?.abort(), []);
  const reset = () => {
    current.current?.abort();
    current.current = null;
    setIdleMessage(state.status === "reading" ? "Report read cancelled." : "Report cleared.");
    setState({ status: "idle" });
    input.current?.focus();
  };
  const load = async (file: File) => {
    current.current?.abort();
    const controller = new AbortController();
    current.current = controller;
    setIdleMessage("");
    setState({ status: "reading" });
    try {
      const report = await readArchitectureObservation(file, controller.signal);
      if (current.current === controller && !controller.signal.aborted) setState({ status: "ready", report });
    } catch (error) {
      if (current.current === controller && !controller.signal.aborted) setState({
        status: "error", message: error instanceof Error ? error.message : "Could not open the local report.",
      });
    } finally {
      if (current.current === controller) current.current = null;
    }
  };
  return <div className="architecture-observation-view">
    <PageHeader title="Architecture observations">
      Inspect workspace declarations and directed file-pair counts from one locally generated JSON report.
    </PageHeader>
    <Panel title="Open local architecture observation JSON">
      <label htmlFor="architecture-observation-json">Observation JSON (up to 16 MiB)</label>{" "}
      <input id="architecture-observation-json" type="file" accept=".json,application/json"
        ref={input}
        aria-invalid={state.status === "error" || undefined}
        aria-describedby={state.status === "error" ?
          "architecture-observation-help architecture-observation-error" : "architecture-observation-help"}
        onChange={(event) => {
        const files = event.currentTarget.files;
        const first = files?.[0];
        const count = files?.length ?? 0;
        event.currentTarget.value = "";
        if (count > 1) {
          current.current?.abort();
          current.current = null;
          setIdleMessage("");
          setState({ status: "error", message: "Select one report." });
        } else if (first) void load(first);
      }} />
      <p id="architecture-observation-help">Only the selected file is read. This report is neither uploaded nor persisted.</p>
      {state.status === "idle" && <details>
        <summary>Create this JSON report</summary>
        <CommandBox lines={["repodna architecture . --observations --format json --privacy local > observations.json"]} />
        <p>Run in a terminal against an intended local repository and then open only the output JSON here. An existing saved artifact is also supported by the CLI, but cannot add local Cargo declaration capture.</p>
      </details>}
      <p role="status" aria-label="Report import status" aria-atomic="true">
        {state.status === "reading" ? "Reading local report." :
          state.status === "ready" ? "Loaded architecture observation report. Captured source: " + SOURCE[state.report.source] + "." :
          state.status === "idle" ? idleMessage : ""}
      </p>
      {state.status === "error" && <div id="architecture-observation-error"><ErrorBox>{state.message}</ErrorBox></div>}
      {state.status === "ready" && <button type="button" onClick={() => reportRegion.current?.focus()}>Jump to report details</button>}
      {state.status !== "idle" && <button type="button" onClick={reset}>
        {state.status === "reading" ? "Cancel read" : state.status === "error" ? "Clear import error" : "Clear report"}
      </button>}
    </Panel>
    {state.status === "ready" && <section ref={reportRegion} aria-label="Loaded report details" tabIndex={-1}>
      <Graph report={state.report} />
      <Workspace report={state.report} />
      <Cargo report={state.report} />
      <Npm report={state.report} />
    </section>}
  </div>;
}
