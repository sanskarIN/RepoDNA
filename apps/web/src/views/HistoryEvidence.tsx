import { useMemo } from "react";
import { Empty, Note, PageHeader, Panel, SectionStatus } from "../components/common";
import { href } from "../lib/router";
import {
  recentMovementEvidence, recordedReleaseEvidence, type ComplexityEvidence, type DependencyEvidence, type EvidenceMovement,
  type EvidenceRelease, type SampledComplexity,
} from "../lib/historyEvidence";
import { useDataset } from "../state";
import "./historyEvidence.css";

const RELEASE_STATUS = {
  observed: "Ancestry established in the captured graph",
  "missing-ancestry": "Tagged endpoint or required parent was not captured",
  "diverged-or-reordered": "Earlier-listed tag is not an ancestor of the later-listed tag",
  "limit-exceeded": "Capture limits prevented an interval comparison",
} as const;
const MODULE_STATUS = {
  "observed-sample": "Observed module samples at both exact revisions",
  "snapshot-missing": "At least one exact revision was not sampled",
  "ambiguous-snapshot": "More than one sample claimed a revision",
  "architecture-missing": "Architecture was not recorded for an exact sample",
  "unusable-module-identity": "Recorded module paths could not be matched unambiguously",
  "limit-exceeded": "The module comparison exceeded an input limit",
} as const;
const MODULE_CHANGE = {
  "size-changed": "Recorded size differs",
  "only-observed-before": "Observed only before",
  "only-observed-after": "Observed only after",
} as const;

const literal = (value: string) => <code className="history-evidence-literal"><bdi>{value}</bdi></code>;
const directory = (path: string) => literal(path || "(repository root)");
const size = (value: { bytes: number; files: number } | null) => value
  ? value.files + " source files, " + value.bytes + " bytes" : "Not observed";

function ComplexitySample({ label, sample }: { label: string; sample: SampledComplexity | null }) {
  return <div>
    <h4>{label}</h4>
    {!sample ? <Empty>No lexical sample is available for this exact revision.</Empty> :
      <dl className="history-evidence-metrics">
        <div><dt>Eligible source files</dt><dd>{sample.eligibleFiles}</dd></div>
        <div><dt>Selected under the sample cap</dt><dd>{sample.selectedFiles}</dd></div>
        <div><dt>Lexically analyzed files</dt><dd>{sample.analyzedFiles}</dd></div>
        <div><dt>Files with measured functions</dt><dd>{sample.measuredFiles}</dd></div>
        <div><dt>Measured functions</dt><dd>{sample.measuredFunctions}</dd></div>
        <div><dt>Captured cyclomatic total</dt><dd>{sample.total ?? "No body measured"}</dd></div>
        <div><dt>Largest captured cyclomatic measurement</dt><dd>{sample.largest ?? "No body measured"}</dd></div>
      </dl>}
  </div>;
}

function ComplexitySamples({ evidence }: { evidence: ComplexityEvidence }) {
  return <>
    <h3>Sampled lexical complexity</h3>
    {evidence.state === "missing" ? <Empty>No lexical comparison was stored for these exact tags.</Empty> :
      evidence.state === "invalid" ? <Note caution>Imported lexical sample counts could not be reconciled. No complexity values are shown.</Note> :
        <>
          {evidence.status === "ambiguous-snapshot" &&
            <Note caution>An endpoint has multiple recorded snapshots. Values for that endpoint are not assumed.</Note>}
          {evidence.status === "sample-unavailable" &&
            <Note caution>At least one exact tagged revision has no recorded lexical sample.</Note>}
          <ComplexitySample label="Earlier listed tag" sample={evidence.before} />
          <ComplexitySample label="Later listed tag" sample={evidence.after} />
          {evidence.coverageDiffers &&
            <Note caution>Coverage differs between endpoints. Comparing the totals as a trend would mix different sample sizes.</Note>}
          <Note>File and function cohorts are not matched, even if their counts are equal. These measurements are lexical samples, not whole-repository complexity, runtime performance, or proof of better or worse code.</Note>
        </>}
  </>;
}

const DEPENDENCY_UNAVAILABLE = {
  "snapshot-missing": "An exact tagged snapshot was not sampled.",
  "evidence-unavailable": "At least one sampled manifest inventory was incomplete.",
  "limit-exceeded": "The retained inventory or declaration comparison exceeded its limit.",
} as const;
const DEPENDENCY_CHANGE = {
  added: "Declaration added",
  removed: "Declaration removed",
  changed: "Recorded requirement changed",
} as const;

function ReleaseDeclarations({ evidence }: { evidence: DependencyEvidence }) {
  return <>
    <h3>Dependency declarations at these tags</h3>
    {evidence.state === "missing" ? <Empty>No manifest comparison was stored for these tags.</Empty> :
      evidence.state === "invalid" ? <Note caution>Imported declaration counts or rows did not match the evidence format. Details are not shown.</Note> :
      evidence.state === "unavailable" ? <Note caution>{DEPENDENCY_UNAVAILABLE[evidence.status]} Changes are unknown, not zero.</Note> :
        <>
          <Note>Compared supported manifests at both exact sampled tags. These are changes to declarations, not package resolution, installations or transitive changes. Requirement text is not shown.</Note>
          {evidence.total === 0 ? <Empty>No declaration changes were observed in these captured inventories.</Empty> :
            <details className="history-evidence-item">
              <summary>{evidence.observations.length} shown of {evidence.total} recorded declaration changes</summary>
              <ol>{evidence.observations.map(({ ecosystem, manifest, name, change, scope }) =>
                <li key={JSON.stringify([ecosystem, manifest, name])}>
                  {literal(name)} ({ecosystem}): {change === "changed" && scope
                    ? scope.sharedChanged ? "Requirement changed within a shared scope" : "Recorded scope changed"
                    : DEPENDENCY_CHANGE[change]}. Manifest: {literal(manifest)}.
                  {scope && <> Earlier scopes: {scope.before?.join(", ") ?? "Not observed"};
                    later scopes: {scope.after?.join(", ") ?? "Not observed"}.</>}
                </li>
              )}</ol>
            </details>}
        </>}
  </>;
}

function Release({ row }: { row: EvidenceRelease }) {
  const activity = row.activity;
  const module = row.module;
  return <details className="history-evidence-item">
    <summary>{literal(row.fromTag)} to {literal(row.toTag)}: {RELEASE_STATUS[row.status]}</summary>
    <dl className="history-evidence-metrics">
      <div><dt>Earlier-listed tag revision</dt><dd>{literal(row.fromRevision)}</dd></div>
      <div><dt>Later-listed tag revision</dt><dd>{literal(row.toRevision)}</dd></div>
    </dl>
    {activity ? <>
      <p>{activity.commits} captured interval commits, including {activity.mergeCommits} merge commits. Merge changes are not counted in the file activity.</p>
      <h3>Most frequently touched recorded paths</h3>
      <p>{activity.paths.length} shown of {activity.candidates} eligible recorded paths. Churn is inserted plus deleted lines in this capture, not a quality rating.</p>
      {activity.paths.length === 0 ? <Empty>No eligible file activity was recorded in this interval.</Empty> :
        <ol>{activity.paths.map((entry) => <li key={entry.path}>
          {literal(entry.path)}: {entry.commits} touching commits, {entry.churn} lines of churn.
          {" "}Captured witness: {literal(entry.witness)}.
        </li>)}</ol>}
    </> : <Note caution>No window activity totals were captured for this pair. They are unknown, not zero.</Note>}
    <ReleaseDeclarations evidence={row.dependencies} />
    <ComplexitySamples evidence={row.complexity} />
    <h3>Historical module sizes</h3>
    {!module ? <Empty>No exact module comparison was stored for this pair.</Empty> : <>
      <p>{MODULE_STATUS[module.status]}.</p>
      {module.changedPaths !== null && <>
        <p>{module.observations.length} shown of {module.changedPaths} paths with different recorded observations.</p>
        <Note>Sizes describe eligible source inventory only. A path observed on one side does not prove creation, deletion or rename.</Note>
        {module.observations.length > 0 && <ul>{module.observations.map((entry) => <li key={entry.path}>
          {directory(entry.path)}. <strong>{MODULE_CHANGE[entry.kind]}.</strong>
          {" Before: "}{size(entry.before)}. After: {size(entry.after)}.
        </li>)}</ul>}
      </>}
    </>}
  </details>;
}

function Movement({ row }: { row: EvidenceMovement }) {
  return <details className="history-evidence-item">
    <summary>{directory(row.from)} to {directory(row.to)}: {row.observed} observed file rename pairs</summary>
    <p>Captured commit {literal(row.revision)}; recorded author timestamp {literal(row.date)}.</p>
    <p>{row.witnesses.length} of {row.observed} captured file pairs shown:</p>
    <ul>{row.witnesses.map(({ oldPath, newPath }) => <li key={JSON.stringify([oldPath, newPath])}>
      {literal(oldPath)} to {literal(newPath)}
    </li>)}</ul>
  </details>;
}

export function HistoryEvidence() {
  const { dna } = useDataset();
  const releases = useMemo(() => recordedReleaseEvidence(dna.evolution), [dna.evolution]);
  const movements = useMemo(() => recentMovementEvidence(dna.insights.recentChanges), [dna.insights.recentChanges]);
  return <div className="history-evidence-view">
    <PageHeader title="Release and movement evidence">
      Review saved tag intervals, recorded size observations and recent file-movement witnesses. This view reads the open analysis; it does not re-run Git or open repository paths.
    </PageHeader>
    <p><a href={href("/history")}>Open History</a>{" · "}<a href={href("/time-machine")}>Open Time Machine</a></p>
    <Panel title="Captured release tag windows">
      <SectionStatus status={dna.evolution.status} />
      <Note>These are pairs of listed version tags in the captured history. Tag names do not verify a published release, and display order alone does not establish ancestry.</Note>
      {releases.state === "invalid" ? <Note caution>Imported tag windows were not consistent with the recorded history format.</Note> :
        releases.releases.length === 0 ? <Empty>No tag-window evidence was captured or retained. Older or privacy-filtered artifacts may omit it.</Empty> :
          releases.releases.map((row) => <Release key={JSON.stringify([row.fromTag, row.fromRevision, row.toTag, row.toRevision])} row={row} />)}
    </Panel>
    <Panel title="Recent cross-directory movement evidence">
      <SectionStatus status={dna.git.status} />
      <Note>Rows group recorded Git file rename pairs within a commit by immediate source and destination directory. Git did not record a directory rename, and the sample does not show that every file moved.</Note>
      {movements.state === "invalid" ? <Note caution>Imported movement witnesses or counts could not be reconciled.</Note> :
        movements.state === "missing" ? <Empty>Recent movement evidence was not recorded or was omitted from this artifact.</Empty> :
          <>
            <p>Recent window: {movements.days} days ending at the latest captured commit.</p>
            {movements.historyTruncated && <Note caution>Source history was incomplete.</Note>}
            {movements.projectionTruncated && <Note caution>The movement projection reached its evidence or display limit.</Note>}
            {movements.groups.length === 0 ?
              <Empty>No cross-directory rename pairs were recorded in the retained window. That does not prove there were no moves.</Empty> :
              movements.groups.map((row) => <Movement key={JSON.stringify([row.revision, row.from, row.to])} row={row} />)}
          </>}
    </Panel>
  </div>;
}
