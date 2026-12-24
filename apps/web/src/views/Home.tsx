import { useEffect, useRef, useState, type DragEvent } from "react";
import { bytes, date, thousands } from "@repodna/visualization";
import { BrowserScan, useEngine } from "../components/BrowserAnalysis";
import { LocalReportViewers } from "../components/LocalReportViewers";
import { RemoteRefPicker } from "../components/RemoteRefPicker";
import { ScanRecovery } from "../components/ScanRecovery";
import { TransientArchitecturePanel } from "../components/TransientArchitecturePanel";
import { CommandBox, ErrorBox, ExternalLink, Note, SearchBox } from "../components/common";
import { droppedFolder, isArchive } from "../engine/input";
import { analyze, analyzeDroppedFolder, profile } from "../engine/session";
import type { RemoteRevision, RepositorySummary, ScanSummary } from "../lib/backend";
import {
  githubSourceHint,
  looksLikeRemoteSource,
  repositoryInputError,
  validGitRef,
} from "../lib/github-source";
import { demoIndex, loadDemo, type DemoEntry } from "../lib/demo";
import { useOpenFile } from "../lib/openFile";
import { useScanJob } from "../lib/useScanJob";
import { useStoredHistory } from "../lib/useStoredHistory";
import { REPOSITORY } from "../lib/links";
import type { RecentEntry } from "../lib/recent";
import { href, navigate } from "../lib/router";
import { useApp } from "../state";

/** Analysis profiles: their names, short enough for the menu, and what each analyzes. */
const PROFILES = [
  ["standard", "Standard profile", "History, dependencies, architecture, quality, and security."],
  ["quick", "Quick profile", "Structure, languages, and project conventions, without Git history."],
  [
    "deep",
    "Deep profile",
    "Standard, with duplication, file similarity, and historical architecture.",
  ],
] as const;

function message(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function ScanForm({ onDone }: { onDone: (repositoryId: string, scanId?: string) => void }) {
  const { backend, session } = useApp();
  const [input, setInput] = useState("");
  const [profile, setProfile] = useState("standard");
  const [revisionKind, setRevisionKind] = useState<RemoteRevision["kind"] | "auto">("auto");
  const [revisionValue, setRevisionValue] = useState("");
  const [error, setError] = useState<string | null>(null);
  const scan = useScanJob(backend, onDone);

  if (!backend || !session?.allowScans) {
    return null;
  }

  const start = () => {
    setError(null);
    const invalidInput = repositoryInputError(input);
    if (invalidInput) {
      setError(invalidInput);
      return;
    }
    const revision =
      revisionKind === "auto" ? undefined : { kind: revisionKind, value: revisionValue.trim() };
    void scan.start(input.trim(), profile, revision);
  };

  const { job, busy: running } = scan;
  const hint = githubSourceHint(input);
  const inputError = repositoryInputError(input);
  const remoteInput = looksLikeRemoteSource(input);
  const revisionReady =
    revisionKind === "auto" ||
    (remoteInput &&
      (revisionKind === "commit"
        ? /^(?:[0-9a-f]{40}|[0-9a-f]{64})$/i.test(revisionValue.trim())
        : validGitRef(revisionValue.trim())));
  return (
    <section className="panel" aria-labelledby="scan-title">
      <div className="panel-header">
        <div>
          <h2 id="scan-title">Analyze a repository</h2>
          <p>Analyze a directory, archive, Git URL, or GitHub branch URL. Nothing is uploaded.</p>
        </div>
      </div>
      <form
        className="filters"
        onSubmit={(event) => {
          event.preventDefault();
          if (input.trim() && !inputError && revisionReady && !running) {
            start();
          }
        }}
      >
        <label className="visually-hidden" htmlFor="scan-input">
          Repository to analyze
        </label>
        <input
          id="scan-input"
          type="text"
          value={input}
          disabled={running}
          onChange={(event) => {
            setInput(event.target.value);
            setRevisionKind("auto");
            setRevisionValue("");
            setError(null);
          }}
          aria-invalid={inputError ? true : undefined}
          aria-describedby={inputError ? "scan-input-error" : undefined}
          placeholder="/path/to/repository or https://github.com/owner/repo"
          style={{ flex: "1 1 320px" }}
        />
        <label htmlFor="scan-revision-kind">Source revision</label>
        <select
          id="scan-revision-kind"
          value={revisionKind}
          onChange={(event) => {
            setRevisionKind(event.target.value as RemoteRevision["kind"] | "auto");
            setRevisionValue("");
          }}
          disabled={running || !remoteInput}
          aria-describedby="scan-revision-help"
        >
          <option value="auto">URL reference / default branch</option>
          <option value="branch">Branch</option>
          <option value="tag">Tag</option>
          <option value="commit">Commit SHA</option>
        </select>
        {revisionKind !== "auto" ? (
          <>
            <label htmlFor="scan-revision-value">
              {revisionKind === "commit"
                ? "Full commit SHA"
                : revisionKind === "tag"
                  ? "Tag name"
                  : "Branch name"}
            </label>
            <input
              id="scan-revision-value"
              type="text"
              value={revisionValue}
              onChange={(event) => setRevisionValue(event.target.value)}
              placeholder={
                revisionKind === "commit"
                  ? "Full 40- or 64-character SHA"
                  : revisionKind === "tag"
                    ? "v1.5.0"
                    : "feat/initial-audio-platform"
              }
              disabled={running}
              required
            />
          </>
        ) : null}
        {backend.pickDirectory ? (
          <button
            type="button"
            disabled={running}
            onClick={async () => {
              try {
                const picked = await backend.pickDirectory?.();
                if (picked) {
                  setInput(picked);
                  setRevisionKind("auto");
                  setRevisionValue("");
                  setError(null);
                }
              } catch (reason) {
                setError(message(reason));
              }
            }}
          >
            Choose folder…
          </button>
        ) : null}
        <label className="visually-hidden" htmlFor="scan-profile">
          Profile
        </label>
        <select
          id="scan-profile"
          value={profile}
          disabled={running}
          aria-describedby="scan-profile-help"
          onChange={(event) => setProfile(event.target.value)}
        >
          {PROFILES.map(([id, text]) => (
            <option key={id} value={id}>
              {text}
            </option>
          ))}
        </select>
        <button
          type="submit"
          className="primary"
          disabled={!input.trim() || !!inputError || !revisionReady || running}
        >
          {scan.starting ? "Starting…" : running ? "Analyzing…" : "Analyze"}
        </button>
        {running && job ? (
          <button type="button" disabled={scan.cancelling} onClick={() => void scan.stop()}>
            {scan.cancelling ? "Stopping…" : "Stop"}
          </button>
        ) : null}
      </form>
      {inputError ? (
        <div id="scan-input-error" role="alert">
          <p>{inputError}</p>
          <button
            type="button"
            onClick={() => {
              setInput("");
              setRevisionKind("auto");
              setRevisionValue("");
              setError(null);
            }}
          >
            Clear repository input
          </button>
        </div>
      ) : null}
      {remoteInput && !inputError && backend.listRemoteReferences ? (
        <RemoteRefPicker
          key={input.trim()}
          input={input.trim()}
          disabled={running}
          discover={(value, query) =>
            query
              ? backend.listRemoteReferences!(value, query)
              : backend.listRemoteReferences!(value)
          }
          onSelect={(revision) => {
            setRevisionKind(revision.kind);
            setRevisionValue(revision.value);
          }}
        />
      ) : null}
      <p className="muted" id="scan-revision-help">
        {hint
          ? `GitHub ${hint.repository}: ${hint.kind === "tree" ? "branch or tag candidate" : "commit candidate"} ${hint.reference}. `
          : "Remote branch, tag, and commit selection requires native Git. "}
        {revisionKind === "auto"
          ? "For GitHub tree URLs, RepoDNA finds the longest advertised branch or tag, verifies any folder path, and analyzes the whole repository."
          : "Your explicit selection overrides the reference in the URL."}
      </p>
      <p className="muted" id="scan-profile-help">
        {PROFILES.find(([id]) => id === profile)?.[2]}
      </p>
      {job ? (
        <div aria-live="polite">
          <ul className="evidence">
            {job.stages.map(([stage, outcome]) => (
              <li key={stage}>
                {outcome === "completed" ? "✓" : "!"} {stage}
                {outcome !== "completed" ? ` (${outcome})` : ""}
              </li>
            ))}
            {job.stage ? (
              <li>
                … {job.stage}
                {job.filesTotal > 0
                  ? ` ${thousands(job.filesDone)} / ${thousands(job.filesTotal)} files`
                  : ""}
              </li>
            ) : null}
          </ul>
          {job.status === "cancelled" ? <Note>The analysis was stopped.</Note> : null}
          {job.warnings.length ? (
            <ul className="evidence">
              {job.warnings.map((warning, index) => (
                <li key={index}>{warning}</li>
              ))}
            </ul>
          ) : null}
        </div>
      ) : null}
      {backend.listJobs ? (
        <ScanRecovery
          load={() => backend.listJobs!()}
          onChoose={(id) => {
            setError(null);
            void scan.attach(id);
          }}
          disabled={running}
        />
      ) : null}
      {scan.pollError ? (
        <div role="status">
          <p>
            {scan.paused ? "Progress updates paused." : "Retrying progress updates."} The analysis
            may still be running: {scan.pollError}
          </p>
          {scan.paused ? (
            <button type="button" onClick={scan.resume}>
              Resume progress updates
            </button>
          ) : null}
        </div>
      ) : null}
      {error || scan.error ? <ErrorBox>{error ?? scan.error}</ErrorBox> : null}
    </section>
  );
}

/** How many stored analyses the start page lists before it is asked for all of them. */
export const STORED_SHOWN = 8;

function Stored() {
  const { backend, open, close, dataset } = useApp();
  const [repositories, setRepositories] = useState<RepositorySummary[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [query, setQuery] = useState("");
  const [showAll, setShowAll] = useState(false);
  const history = useStoredHistory(backend);
  const { id: expandedId, scans } = history;
  const [deleting, setDeleting] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);

  useEffect(() => {
    if (!backend) {
      return;
    }
    backend.repositories().then(setRepositories, (reason: unknown) => setError(message(reason)));
  }, [backend]);

  if (!backend) {
    return null;
  }
  const openRepository = async (repository: RepositorySummary) => {
    try {
      const dna = await backend.artifact(repository.id);
      open({
        dna,
        origin: { kind: "stored", repositoryId: repository.id, name: repository.name },
        warnings: [],
      });
      navigate("/overview");
    } catch (reason) {
      setError(message(reason));
    }
  };
  const refresh = async () => {
    setRepositories(await backend.repositories());
  };

  const manageScans = (repository: RepositorySummary) => {
    setError(null);
    history.toggle(repository.id);
  };
  const openScan = async (repository: RepositorySummary, scan: ScanSummary) => {
    try {
      const dna = await backend.artifact(repository.id, scan.id);
      open({
        dna,
        origin: { kind: "stored", repositoryId: repository.id, name: repository.name },
        warnings: [],
      });
      navigate("/overview");
    } catch (reason) {
      setError(message(reason));
    }
  };

  const removeRepository = async (repository: RepositorySummary) => {
    if (
      !window.confirm(
        `Permanently delete all ${repository.scans} stored analyses for “${repository.name}”? This removes RepoDNA's saved analysis records and artifacts, NOT your source code or exported reports. This cannot be undone.`,
      )
    ) {
      return;
    }
    setDeleting(true);
    setError(null);
    setNotice(null);
    try {
      await backend.deleteRepository(repository.id);
      if (dataset?.origin.kind === "stored" && dataset.origin.repositoryId === repository.id) {
        close();
      }
      history.reset();
      await refresh();
      setNotice(`Deleted stored analyses for ${repository.name}.`);
    } catch (reason) {
      setError(message(reason));
    } finally {
      setDeleting(false);
    }
  };

  const removeScan = async (repository: RepositorySummary, scan: ScanSummary) => {
    if (
      !window.confirm(
        `Permanently delete analysis ${scan.id} for “${repository.name}”? Its saved record and artifact will be removed, NOT the source code or exported reports. This cannot be undone.`,
      )
    ) {
      return;
    }
    setDeleting(true);
    setError(null);
    setNotice(null);
    try {
      await backend.deleteScan(repository.id, scan.id);
      if (dataset?.origin.kind === "stored" && dataset.origin.repositoryId === repository.id) {
        close();
      }
      const remaining = await backend.repositories();
      setRepositories(remaining);
      if (remaining.some((item) => item.id === repository.id)) {
        await history.refresh(repository.id);
      } else {
        history.reset();
      }
      setNotice(`Deleted analysis ${scan.id}.`);
    } catch (reason) {
      setError(message(reason));
    } finally {
      setDeleting(false);
    }
  };

  const all = repositories ?? [];
  const needle = query.trim().toLowerCase();
  const matching = needle
    ? all.filter((repository) =>
        `${repository.name} ${repository.location}`.toLowerCase().includes(needle),
      )
    : all;
  const shown = showAll || needle ? matching : matching.slice(0, STORED_SHOWN);
  return (
    <section className="panel" aria-labelledby="stored-title">
      <div className="panel-header">
        <div>
          <h2 id="stored-title">Stored analyses</h2>
          <p>Analyses kept in local storage on this machine.</p>
        </div>
      </div>
      {error ? <ErrorBox>{error}</ErrorBox> : null}
      {notice ? <p role="status">{notice}</p> : null}
      {repositories === null && !error ? <p className="muted">Loading…</p> : null}
      {repositories && repositories.length === 0 ? (
        <p className="muted">
          None yet. Analyze a repository above or run <code>repodna analyze &lt;path&gt;</code>.
        </p>
      ) : null}
      {all.length > STORED_SHOWN ? (
        <div className="filters">
          <SearchBox
            value={query}
            onChange={setQuery}
            label="Filter stored analyses"
            placeholder="Filter by name or location"
          />
        </div>
      ) : null}
      {needle && matching.length === 0 ? (
        <p className="muted">No stored analysis matches “{query.trim()}”.</p>
      ) : null}
      <ul className="list">
        {shown.map((repository) => (
          <li key={repository.id}>
            <div>
              <strong>{repository.name}</strong>
              <div className="muted path">{repository.location}</div>
              <div className="muted">
                {repository.scans} {repository.scans === 1 ? "analysis" : "analyses"} · latest{" "}
                {repository.lastScannedAt.slice(0, 10)}
              </div>
              {expandedId === repository.id ? (
                <div aria-label={`History for ${repository.name}`}>
                  {history.loading && scans === null ? (
                    <p className="muted">Loading history…</p>
                  ) : null}
                  {history.error ? <ErrorBox>{history.error}</ErrorBox> : null}
                  {history.error && scans === null ? (
                    <button type="button" onClick={() => void history.refresh(repository.id)}>
                      Retry history
                    </button>
                  ) : null}
                  {scans?.length === 0 ? <p className="muted">No saved scans.</p> : null}
                  {scans && scans.length > 0 ? (
                    <ul className="evidence">
                      {scans.map((scan) => (
                        <li key={scan.id}>
                          <code>{scan.id}</code> · {date(scan.generatedAt)} · {scan.profile}{" "}
                          <button
                            type="button"
                            disabled={deleting}
                            aria-label={`Open stored analysis ${scan.id}`}
                            onClick={() => void openScan(repository, scan)}
                          >
                            Open record
                          </button>{" "}
                          <button
                            type="button"
                            className="ghost"
                            disabled={deleting}
                            aria-label={`Delete stored analysis ${scan.id}`}
                            onClick={() => void removeScan(repository, scan)}
                          >
                            Delete record
                          </button>
                        </li>
                      ))}
                    </ul>
                  ) : null}
                  {scans ? (
                    <p className="muted">
                      Showing {scans.length} of {repository.scans} saved scans.
                    </p>
                  ) : null}
                  {history.cursor ? (
                    <button
                      type="button"
                      disabled={deleting || history.loading}
                      onClick={history.more}
                    >
                      {history.loading ? "Loading older analyses…" : "Load older analyses"}
                    </button>
                  ) : null}
                  {scans?.length === 100 && !backend.history ? (
                    <p className="muted">This backend only returns the 100 most recent scans.</p>
                  ) : null}
                </div>
              ) : null}
            </div>
            <div className="row-actions">
              <button
                type="button"
                disabled={deleting}
                aria-label={`Manage stored analyses for ${repository.name}`}
                onClick={() => void manageScans(repository)}
              >
                {expandedId === repository.id ? "Hide history" : "History"}
              </button>
              <button
                type="button"
                disabled={deleting || repository.scans === 0}
                onClick={() => void openRepository(repository)}
              >
                Open
              </button>
              <button
                type="button"
                className="ghost"
                disabled={deleting}
                aria-label={`Delete all stored analyses for ${repository.name}`}
                onClick={() => void removeRepository(repository)}
              >
                Delete all
              </button>
            </div>
          </li>
        ))}
      </ul>
      {shown.length < matching.length ? (
        <p className="more">
          <button type="button" className="ghost" onClick={() => setShowAll(true)}>
            Show all {matching.length} stored analyses
          </button>
        </p>
      ) : null}
    </section>
  );
}

/** Analysis files opened in this browser before, to open again without picking the file. */
function RecentAnalyses({ busy, onOpen }: { busy: boolean; onOpen: (entry: RecentEntry) => void }) {
  const { recent, forget, forgetAll } = useApp();
  if (recent.length === 0) {
    return null;
  }
  return (
    <section className="panel" aria-labelledby="recent-title">
      <div className="panel-header">
        <div>
          <h2 id="recent-title">Recent analyses</h2>
          <p>
            Files you opened, kept only in this browser so that they open again in one click and
            after a reload. <a href={href("/settings")}>Turn this off in Settings</a>.
          </p>
        </div>
        <div className="actions">
          <button type="button" className="ghost" onClick={forgetAll}>
            Forget all
          </button>
        </div>
      </div>
      <ul className="list">
        {recent.map((entry) => (
          <li key={entry.id}>
            <div>
              <strong>{entry.repository}</strong>
              <div className="muted path">{entry.name}</div>
              <div className="muted">
                Analyzed {date(entry.generatedAt)} · {bytes(entry.size)} · opened{" "}
                {date(entry.openedAt)}
              </div>
            </div>
            <div className="row-actions">
              <button type="button" disabled={busy} onClick={() => onOpen(entry)}>
                Open
              </button>
              <button
                type="button"
                className="ghost"
                aria-label={`Remove ${entry.name} from recent analyses`}
                onClick={() => forget(entry.id)}
              >
                Remove
              </button>
            </div>
          </li>
        ))}
      </ul>
    </section>
  );
}

export function Home() {
  const { backend, open, openRecent, signInNeeded, error: startupError } = useApp();
  const [demos, setDemos] = useState<DemoEntry[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [over, setOver] = useState(false);
  // What is being opened, while a large file is read and checked.
  const [busy, setBusy] = useState<string | null>(null);
  const fileInput = useRef<HTMLInputElement>(null);
  const openAnalysisFile = useOpenFile();
  const engine = useEngine();

  useEffect(() => {
    void demoIndex().then(setDemos);
  }, []);

  /** Runs `task` with the page marked busy, and shows its error if it fails. */
  const opening = async (name: string, task: () => Promise<void | boolean>, failure?: string) => {
    setError(null);
    setBusy(name);
    try {
      if ((await task()) !== false) {
        navigate("/overview");
      }
    } catch (reason) {
      setError(failure ? `${failure}: ${message(reason)}` : message(reason));
    } finally {
      setBusy(null);
    }
  };

  const openFile = async (file: File | undefined) => {
    if (!file) {
      return;
    }
    await opening(file.name, () => openAnalysisFile(file), `Could not open ${file.name}`);
  };

  const openDemo = (entry: DemoEntry) =>
    opening(entry.title, async () => {
      const loaded = await loadDemo(entry);
      open({
        dna: loaded.artifact,
        origin: { kind: "demo", title: entry.title, file: entry.file },
        warnings: loaded.warnings,
      });
    });

  const onDrop = (event: DragEvent<HTMLDivElement>) => {
    event.preventDefault();
    setOver(false);
    const folder = droppedFolder(event.dataTransfer);
    const file = event.dataTransfer.files[0];
    if (folder) {
      setError(null);
      if (engine) {
        void analyzeDroppedFolder(folder, profile());
      } else {
        setError(
          `${folder.name} is a folder. Drop a .repodna or repodna.json file here, or analyze the folder with ${backend ? "Analyze a repository" : "the command line"}.`,
        );
      }
    } else if (file && engine && isArchive(file.name)) {
      setError(null);
      analyze({ kind: "archive", file }, profile());
    } else {
      void openFile(file);
    }
  };

  return (
    <>
      <div className="hero">
        <div>
          <h1>Understand any codebase from the evidence.</h1>
          <p className="lead">
            RepoDNA analyzes a repository's structure, architecture, history, dependencies, and
            health, and explains every conclusion with the files, commits, and measurements behind
            it. It runs on your machine and collects no telemetry.
          </p>
          <div className="actions">
            {demos[0] ? (
              <button
                type="button"
                className="primary"
                disabled={busy !== null}
                onClick={() => void openDemo(demos[0] as DemoEntry)}
              >
                Try the demo
              </button>
            ) : null}
            <button
              type="button"
              disabled={busy !== null}
              onClick={() => fileInput.current?.click()}
            >
              Open an analysis file…
            </button>
          </div>
          <p className="muted busy" role="status">
            {busy ? `Opening ${busy}…` : ""}
          </p>
        </div>
        <div
          className={over ? "dropzone over" : "dropzone"}
          onDragOver={(event) => {
            event.preventDefault();
            setOver(true);
          }}
          onDragLeave={() => setOver(false)}
          onDrop={onDrop}
        >
          {engine ? (
            <>
              <p>
                <strong>Drop a folder, an archive, or a .repodna file here</strong>
              </p>
              <p className="muted">
                A folder or a .zip or .tar.gz archive is analyzed in this browser; an analysis file
                opens. Everything is read on this machine and never uploaded.
              </p>
            </>
          ) : (
            <>
              <p>
                <strong>Drop a .repodna or repodna.json file here</strong>
              </p>
              <p className="muted">
                Create one with <code>repodna export</code> or{" "}
                <code>repodna analyze --format json</code>. The file is read on this machine and
                never uploaded.
              </p>
            </>
          )}
          <input
            ref={fileInput}
            type="file"
            accept=".repodna,.json,application/json"
            className="visually-hidden"
            aria-label="Open an analysis file"
            onChange={(event) => {
              const file = event.target.files?.[0];
              // Cleared, so that choosing the same file again opens it again.
              event.target.value = "";
              void openFile(file);
            }}
          />
        </div>
      </div>
      <LocalReportViewers />
      {startupError ? <ErrorBox>{startupError}</ErrorBox> : null}
      {error ? <ErrorBox>{error}</ErrorBox> : null}
      {signInNeeded ? (
        <Note caution>
          A RepoDNA server is running, but this browser has not signed in. Open the link that{" "}
          <code>repodna serve</code> printed in your terminal.
        </Note>
      ) : null}
      <div className="grid two" style={{ marginTop: 20 }}>
        <div>
          <RecentAnalyses
            busy={busy !== null}
            onOpen={(entry) =>
              void opening(entry.name, () => openRecent(entry), `Could not open ${entry.name}`)
            }
          />
          {backend?.kind === "desktop" ? <TransientArchitecturePanel backend={backend} /> : null}
          {backend ? (
            <ScanForm
              onDone={async (repositoryId, scanId) => {
                try {
                  const dna = await backend.artifact(repositoryId, scanId);
                  open({
                    dna,
                    origin: { kind: "stored", repositoryId, scanId, name: dna.identity.name },
                    warnings: [],
                  });
                  navigate("/overview");
                } catch (reason) {
                  setError(message(reason));
                }
              }}
            />
          ) : engine ? (
            <BrowserScan engine={engine} />
          ) : engine === null ? (
            <section className="panel" aria-labelledby="cli-title">
              <div className="panel-header">
                <div>
                  <h2 id="cli-title">Analyze a repository</h2>
                  <p>Analyses run on your own computer; this page opens their results.</p>
                </div>
              </div>
              <p>
                <ExternalLink href={`${REPOSITORY}/releases/latest`}>Download RepoDNA</ExternalLink>{" "}
                (the command line or the desktop app). In the desktop app, choose a folder. On the
                command line, <code>repodna serve</code> opens this interface with analysis built
                in, and <code>repodna analyze</code> writes a report folder whose{" "}
                <code>repodna.json</code> opens here:
              </p>
              <CommandBox
                lines={["repodna serve", "repodna analyze path/to/repo --output repodna-report"]}
              />
            </section>
          ) : null}
          <Stored />
        </div>
        <div>
          {demos.length > 0 ? (
            <section className="panel" aria-labelledby="demo-title">
              <div className="panel-header">
                <div>
                  <h2 id="demo-title">Demo analyses</h2>
                  <p>Real RepoDNA artifacts bundled with this page; they work offline.</p>
                </div>
              </div>
              <ul className="list">
                {demos.map((entry) => (
                  <li key={entry.file}>
                    <div>
                      <strong>{entry.title}</strong>
                      <div className="muted">{entry.description}</div>
                    </div>
                    <button
                      type="button"
                      disabled={busy !== null}
                      onClick={() => void openDemo(entry)}
                    >
                      Open
                    </button>
                  </li>
                ))}
              </ul>
            </section>
          ) : null}
          <section className="panel" aria-labelledby="minute-title">
            <div className="panel-header">
              <div>
                <h2 id="minute-title">RepoDNA in a minute</h2>
              </div>
            </div>
            <ul className="evidence">
              <li>Every finding lists its evidence, the method used, and its limitations.</li>
              <li>
                Charts always have a table view; severity is shown with words, not only color.
              </li>
              <li>Commands found in a repository are shown as detected, never run.</li>
              <li>Nothing is uploaded, and no telemetry is collected.</li>
              <li>AI explanations are optional and off unless you configure a provider.</li>
            </ul>
          </section>
        </div>
      </div>
    </>
  );
}
