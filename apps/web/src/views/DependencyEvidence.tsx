import { useMemo, useState, type ReactNode } from "react";
import { Empty, Note, PageHeader, Panel, SectionStatus } from "../components/common";
import {
  EDGE_LABELS, filterEvidenceEdges, listEvidenceFiles, lockfileEvidence, type EdgeEvidenceState,
  type EvidenceSort, type LockfileEvidence,
} from "../lib/lockfileEvidence";
import { href } from "../lib/router";
import { useDataset } from "../state";
import { RecordedLockRoute } from "./RecordedLockRoute";
import "./lockfileEvidence.css";

const PAGE = 20;
type Observed = Extract<LockfileEvidence, { status: "observed" }>;
const STATUS = {
  unsupported: "Unsupported lockfile",
  "not-recorded": "Relationship evidence not recorded",
  unavailable: "Relationship evidence unavailable",
  invalid: "Relationship evidence could not be verified",
} as const;
const plain = (s: string): ReactNode => <code className="lock-evidence-code"><bdi>{s}</bdi></code>;

function Pager({ name, page, total, update, pageSize = PAGE }: {
  name: string; page: number; total: number; update: (page: number) => void; pageSize?: number;
}) {
  if (total <= pageSize) return null;
  return <nav className="lock-evidence-controls" aria-label={name + " pages"}>
    <button type="button" disabled={!page} onClick={() => update(page - 1)}>Previous</button>
    <span role="status">{page * pageSize + 1}–{Math.min(total, (page + 1) * pageSize)} of {total}</span>
    <button type="button" disabled={(page + 1) * pageSize >= total} onClick={() => update(page + 1)}>Next</button>
  </nav>;
}

function Observations({ evidence }: { evidence: Observed }) {
  const [state, setState] = useState("all");
  const [query, setQuery] = useState("");
  const [page, setPage] = useState(0);
  const [sort, setSort] = useState<EvidenceSort>("recorded");
  const [pageSize, setPageSize] = useState(PAGE);
  const rows = useMemo(() => filterEvidenceEdges(evidence.edges, query, state, sort),
    [evidence.edges, state, query, sort]);
  const choices = [...new Set(evidence.edges.map((edge) => edge.state))];
  return <>
    <p>{evidence.ecosystem === "cargo" ?
      "Each endpoint is an exact numbered package row in the selected Cargo.lock. Source qualification may be recorded, but source values are not shown." :
      "Each npm endpoint is a literal location captured in this lockfile, not a path opened on this device. Linked, conflicting and peer cases remain unknown."}</p>
    {evidence.edges.length === 0 ? <Empty>No relationships were recorded for this lockfile.</Empty> :
      <>
        <RecordedLockRoute edges={evidence.edges} />
        <div className="lock-evidence-controls">
          <label>Filter relationships{" "}<input type="search" value={query} maxLength={128} onChange={(event) => {
            setQuery(event.currentTarget.value);
            setPage(0);
          }} /></label>
          <label>Evidence status{" "}<select value={state} onChange={(event) => {
            setState(event.currentTarget.value);
            setPage(0);
          }}>
            <option value="all">All evidence statuses</option>
            {choices.map((kind: EdgeEvidenceState) => <option key={kind} value={kind}>{EDGE_LABELS[kind]}</option>)}
          </select></label>
          <label>Sort relationships{" "}<select value={sort} onChange={(event) => {
            const value = event.currentTarget.value;
            setSort(value === "request" || value === "status" ? value : "recorded");
            setPage(0);
          }}>
            <option value="recorded">Recorded order</option>
            <option value="request">Requested package</option>
            <option value="status">Evidence status</option>
          </select></label>
          <label>Rows per relationship page{" "}<select value={pageSize} onChange={(event) => {
            const value = Number(event.currentTarget.value);
            setPageSize(value === 10 || value === 50 ? value : PAGE);
            setPage(0);
          }}>
            <option value={10}>10</option><option value={20}>20</option><option value={50}>50</option>
          </select></label>
        </div>
        <p role="status">{rows.length} of {evidence.edges.length} recorded relationship rows match.</p>
        {rows.length === 0 ? <Empty>No included relationships match this filter.</Empty> :
          <ul className="lock-evidence-list">
            {rows.slice(page * pageSize, (page + 1) * pageSize).map((row, offset) => <li key={page * pageSize + offset}>
              <strong>{EDGE_LABELS[row.state]}</strong>
              <div>{plain(row.from)} references {plain(row.requested)}{row.scope && " · " + row.scope}
                {row.sourceQualified && " · source-qualified (value withheld)"}</div>
              {row.observed !== null && <div>{row.state === "linked-unknown" ? "Recorded linked location: " :
                "Observed target: "}{plain(row.observed)}</div>}
            </li>)}
          </ul>}
        <Pager name="Relationship" page={page} total={rows.length} pageSize={pageSize} update={setPage} />
      </>}
  </>;
}

function PythonInventory({ inventory }: { inventory: Extract<LockfileEvidence, { status: "python-inventory" }> }) {
  const [filter, setFilter] = useState("all");
  const [page, setPage] = useState(0);
  const rows = inventory.packages.filter((row) => filter === "all" ||
    (filter === "alternatives" && row.alternatives > 1) ||
    (filter === "unpinned" && row.version === null) ||
    (filter === "constraints" && row.constraint));
  return <>
    <h4>Recorded Python lockfile package inventory</h4>
    <p>{inventory.packages.length} literal rows; {inventory.withAlternatives} package names with multiple recorded rows; {inventory.unpinned} unpinned rows; {inventory.constrained} rows with unevaluated constraints.</p>
    <Note caution>These are PEP 751 lockfile observations, not selected or installed versions, dependency edges, or an evaluated environment. Marker text and source locations are not shown.</Note>
    <label>Show Python rows{" "}<select value={filter} onChange={(event) => {
      setFilter(event.currentTarget.value);
      setPage(0);
    }}>
      <option value="all">All captured rows</option>
      <option value="alternatives">Multiple rows for the same package</option>
      <option value="unpinned">Unpinned rows</option>
      <option value="constraints">Unevaluated constraints</option>
    </select></label>
    {rows.length === 0 ? <Empty>No recorded package rows match this filter.</Empty> :
      <ul className="lock-evidence-list">
        {rows.slice(page * PAGE, (page + 1) * PAGE).map((row, index) => <li key={page * PAGE + index}>
          {plain(row.name)}{" · "}{row.version === null ? "Unpinned" : <>Recorded version {plain(row.version)}</>}
          {row.alternatives > 1 && " · " + row.alternatives + " observed rows for this name"}
          {row.constraint && " · constraints not evaluated"}
        </li>)}
      </ul>}
    <Pager name="Python package" page={page} total={rows.length} update={setPage} />
  </>;
}

export function DependencyEvidence() {
  const { dna } = useDataset();
  const report = dna.dependencies;
  const [query, setQuery] = useState("");
  const [ecosystem, setEcosystem] = useState("all");
  const [page, setPage] = useState(0);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const inventory = useMemo(() => listEvidenceFiles(report.lockfiles), [report.lockfiles]);
  const files = useMemo(() => {
    const term = query.trim().toLowerCase();
    return inventory.files.filter(({ file }) =>
      (ecosystem === "all" || ecosystem === file.ecosystem) && file.path.toLowerCase().includes(term));
  }, [inventory, ecosystem, query]);
  const selected = inventory.files.find(({ id }) => id === selectedId);
  const detail = useMemo(() => selected ? lockfileEvidence(selected.file) : null, [selected]);
  const shownPage = Math.min(page, Math.max(0, Math.ceil(files.length / PAGE) - 1));
  return <div className="lock-evidence-view">
    <PageHeader title="Dependency relationship evidence">
      Inspect captured Cargo and npm relationships, Go checksum kinds or Python package rows from the selected analysis without running a package manager.
    </PageHeader>
    <SectionStatus status={report.status} />
    <Note caution>
      A recorded relationship is not proof of direct manifest use, a requirement match, peer resolution, what is installed, or runtime reachability. No registry request is made.
    </Note>
    <p><a href={href("/dependencies")}>Return to dependency declarations and versions</a></p>
    <Panel title="Choose a captured lockfile">
      <div className="lock-evidence-controls">
        <label>Filter lockfile paths{" "}<input type="search" value={query} maxLength={128} onChange={(event) => {
          setQuery(event.currentTarget.value);
          setPage(0);
        }} /></label>
        <label>Ecosystem{" "}<select value={ecosystem} onChange={(event) => {
          setEcosystem(event.currentTarget.value);
          setPage(0);
        }}>
          <option value="all">All lockfile types</option>
          <option value="cargo">Cargo</option>
          <option value="npm">npm</option>
          <option value="go">Go checksum metadata</option>
          <option value="pypi">Python package inventory</option>
        </select></label>
      </div>
      {inventory.excluded > 0 && <Note caution>{inventory.excluded} duplicate or invalid lockfile identities were omitted.</Note>}
      {inventory.outside > 0 && <Note caution>{inventory.outside} additional lockfiles are outside this view’s browser limit.</Note>}
      {files.length === 0 ? <Empty>No captured lockfiles match this filter.</Empty> :
        <ul className="lock-evidence-list">
          {files.slice(shownPage * PAGE, (shownPage + 1) * PAGE).map(({ id, file }) => <li key={id}>
            <button type="button" aria-pressed={selectedId === id} onClick={() => setSelectedId(id)}>
              Review {plain(file.path)}
            </button>{" "}<span>{file.ecosystem === "cargo" ? "Cargo" : file.ecosystem === "npm" ? "npm" : file.ecosystem === "go" ? "Go" : file.ecosystem === "pypi" ? "Python" : "Other ecosystem"}</span>
          </li>)}
        </ul>}
      <Pager name="Lockfile" page={shownPage} total={files.length} update={setPage} />
    </Panel>
    <Panel title="Selected file evidence">
      {selected && detail ? <>
        <h3>{plain(selected.file.path)}</h3>
        {detail.status === "observed" ?
          <Observations key={selected.id + ":" + dna.analysisMetadata.id + ":" + dna.analysisMetadata.generatedAt} evidence={detail} /> :
          detail.status === "checksum-only" ? <>
            <h4>Recorded Go checksum kinds</h4>
            <p>{detail.kinds.total} distinct recorded module/version pairs.</p>
            <ul>
              <li>Archive checksum row only: {detail.kinds.archiveOnly}</li>
              <li>Manifest checksum row only: {detail.kinds.manifestOnly}</li>
              <li>Both kinds: {detail.kinds.both}</li>
            </ul>
            <Note>These are checksum-row observations, not checksum verification, selected module versions or dependency edges. No digest values are displayed.</Note>
          </> : detail.status === "python-inventory" ?
            <PythonInventory key={selected.id + ":" + dna.analysisMetadata.id + ":" + dna.analysisMetadata.generatedAt} inventory={detail} /> :
            <Note caution><strong>{STATUS[detail.status]}.</strong> {detail.message}</Note>}
      </> : <Empty>Select a captured lockfile to inspect its relationship evidence.</Empty>}
    </Panel>
  </div>;
}
