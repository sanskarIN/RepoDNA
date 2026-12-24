import { useEffect, useRef, useState } from "react";
import type { RepositoryDna } from "@repodna/schema";
import type { Backend } from "../lib/backend";

type TransientResult = {
  architecture: Pick<RepositoryDna["architecture"], "modules" | "resolvedImports">;
};

type TransientBackend = Pick<Backend, "kind" | "pickDirectory" | "clearTransientArchitecture"> & {
  runTransientArchitecture?(directory: string): Promise<TransientResult>;
};

/** This view owns the only frontend copy. It never enters the dataset or history store. */
export function TransientArchitecturePanel({ backend }: { backend: TransientBackend }) {
  const [enabled, setEnabled] = useState(false);
  const [directory, setDirectory] = useState("");
  const [result, setResult] = useState<TransientResult | null>(null);
  const [notice, setNotice] = useState("");
  const [busy, setBusy] = useState(false);
  const [picking, setPicking] = useState(false);
  const choosing = useRef(false);
  const epoch = useRef(0);
  const mounted = useRef(false);
  const running = useRef(false);
  const clearing = useRef(0);

  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      epoch.current++;
      void backend.clearTransientArchitecture?.().catch(() => {});
    };
  }, [backend]);

  if (backend.kind !== "desktop" || !backend.runTransientArchitecture ||
      !backend.clearTransientArchitecture || !backend.pickDirectory) return null;

  async function clear() {
    epoch.current++;
    setResult(null);
    setNotice("");
    const request = epoch.current;
    clearing.current++;
    try {
      await backend.clearTransientArchitecture?.();
    } catch (error) {
      if (mounted.current && epoch.current === request) setNotice(String(error));
    } finally {
      clearing.current--;
    }
  }

  async function choose() {
    if (choosing.current || running.current || clearing.current) return;
    const request = ++epoch.current;
    choosing.current = true;
    setPicking(true);
    try {
      const path = await backend.pickDirectory?.();
      if (!path || path === directory || !mounted.current || request !== epoch.current) return;
      await backend.clearTransientArchitecture?.();
      if (!mounted.current || request !== epoch.current) return;
      setDirectory(path);
      setResult(null);
      setNotice("");
    } catch (error) {
      if (mounted.current && request === epoch.current) setNotice(String(error));
    } finally {
      choosing.current = false;
      if (mounted.current) setPicking(false);
    }
  }

  async function analyze() {
    const run = backend.runTransientArchitecture?.bind(backend);
    if (!run || running.current || clearing.current || choosing.current || !directory) return;
    const request = ++epoch.current;
    running.current = true;
    setBusy(true);
    setResult(null);
    setNotice("");
    try {
      const data = await run(directory);
      if (mounted.current && request === epoch.current) setResult(data);
    } catch (error) {
      if (mounted.current && request === epoch.current) setNotice(String(error));
    } finally {
      running.current = false;
      if (mounted.current) setBusy(false);
    }
  }

  if (!enabled) return (
    <button type="button" onClick={() => setEnabled(true)}>
      Open no-history architecture analysis
    </button>
  );

  const architecture = result?.architecture;
  const topModules = (architecture ? [...architecture.modules] : undefined)?.sort((a, b) => b.centrality - a.centrality).slice(0, 12);
  return (
    <section className="panel" aria-labelledby="transient-architecture-title">
      <h2 id="transient-architecture-title">No-history architecture analysis</h2>
      <p>Analyze a folder on this device. Results are shown here only and cannot be saved or exported from this panel.</p>
      <p>{directory || "No folder selected."}</p>
      <button type="button" disabled={busy || picking} onClick={() => void choose()}>Choose folder</button>
      <button type="button" disabled={!directory || busy || picking} onClick={() => void analyze()}>
        {busy ? "Analyzing…" : "Analyze folder"}
      </button>
      <button type="button" onClick={() => void clear()}>{busy ? "Cancel and clear" : "Clear result"}</button>
      <button type="button" onClick={() => {
        void clear();
        setDirectory("");
        setEnabled(false);
      }}>Close</button>
      {notice ? <p role="alert">{notice}</p> : null}
      {architecture ? (
        <div aria-live="polite">
          <p>{architecture.modules.length} modules; {architecture.resolvedImports} resolved imports.</p>
          {topModules?.length ? (
            <ul aria-label="Top architecture modules">
              {topModules.map((module) => <li key={module.id}>{module.name}</li>)}
            </ul>
          ) : <p>No modules were reported.</p>}
        </div>
      ) : null}
    </section>
  );
}
