import { useEffect, type ReactNode } from "react";
import { ErrorBoundary } from "./components/ErrorBoundary";
import { Shell } from "./components/Shell";
import { SplashScreen } from "./components/SplashScreen";
import { NAV, neighbors } from "./lib/nav";
import { href, useRoute } from "./lib/router";
import type { RecentStore } from "./lib/recent";
import { AppProvider, useApp, type Dataset } from "./state";
import { About } from "./views/About";
import { Architecture } from "./views/Architecture";
import { ArchitectureDiffView } from "./views/ArchitectureDiffView";
import { ArchitectureObservations } from "./views/ArchitectureObservations";
import { Compare } from "./views/Compare";
import { Dependencies } from "./views/Dependencies";
import { DependencyEvidence } from "./views/DependencyEvidence";
import { Files } from "./views/Files";
import { Findings } from "./views/Findings";
import { History } from "./views/History";
import { HistoryEvidence } from "./views/HistoryEvidence";
import { Impact } from "./views/Impact";
import { Maintenance } from "./views/Maintenance";
import { Home } from "./views/Home";
import { Hotspots } from "./views/Hotspots";
import { Licenses, PrivacyPolicy, TermsOfUse } from "./views/Legal";
import { Overview } from "./views/Overview";
import { Project } from "./views/Project";
import { Quality } from "./views/Quality";
import { Reports } from "./views/Reports";
import { Security } from "./views/Security";
import { Settings } from "./views/Settings";
import { TimeMachine } from "./views/TimeMachine";
import { WhatsNew } from "./views/WhatsNew";

const VIEWS: Record<string, () => ReactNode> = {
  "/": Home,
  "/overview": Overview,
  "/architecture": Architecture,
  "/architecture-diff": ArchitectureDiffView,
  "/architecture-observations": ArchitectureObservations,
  "/dependencies": Dependencies,
  "/dependency-evidence": DependencyEvidence,
  "/history": History,
  "/history-evidence": HistoryEvidence,
  "/time-machine": TimeMachine,
  "/files": Files,
  "/impact": Impact,
  "/hotspots": Hotspots,
  "/quality": Quality,
  "/maintenance": Maintenance,
  "/project": Project,
  "/security": Security,
  "/findings": Findings,
  "/reports": Reports,
  "/compare": Compare,
  "/settings": Settings,
  "/whats-new": WhatsNew,
  "/about": About,
  "/privacy": PrivacyPolicy,
  "/terms": TermsOfUse,
  "/licenses": Licenses,
};

function NotFound() {
  return (
    <>
      <h1>Page not found</h1>
      <p>
        There is no view at this address. <a href={href("/")}>Go to the start page</a>.
      </p>
    </>
  );
}

function NoAnalysis() {
  return (
    <>
      <h1>No analysis is open</h1>
      <p>
        This view shows an analysis. <a href={href("/")}>Open or analyze a repository</a> first, or
        try the demo.
      </p>
    </>
  );
}

/** Links to the views before and after this one, to go through an analysis in order. */
function ViewPager({ path }: { path: string }) {
  const { previous, next } = neighbors(path);
  if (!previous && !next) {
    return null;
  }
  return (
    <nav className="pager" aria-label="Previous and next view">
      {previous ? (
        <a href={href(previous.path)} rel="prev" aria-keyshortcuts="[">
          <span className="muted">Previous</span>
          <span>← {previous.label}</span>
        </a>
      ) : (
        <span />
      )}
      {next ? (
        <a href={href(next.path)} rel="next" className="next" aria-keyshortcuts="]">
          <span className="muted">Next</span>
          <span>{next.label} →</span>
        </a>
      ) : null}
    </nav>
  );
}

function Routes() {
  const { ready, dataset } = useApp();
  const route = useRoute();
  const nav = NAV.find((item) => item.path === route.path);
  const View = VIEWS[route.path];

  useEffect(() => {
    // Each name once, also for RepoDNA's own analysis: "Overview · RepoDNA".
    const parts = new Set([nav?.label, dataset?.dna.identity.name, "RepoDNA"].filter(Boolean));
    document.title = route.path === "/" ? "RepoDNA" : [...parts].join(" · ");
  }, [nav, dataset, route.path]);

  useEffect(() => {
    window.scrollTo?.({ top: 0 });
    document.getElementById("main")?.focus({ preventScroll: true });
  }, [route.path, ready]);

  let content: ReactNode;
  if (!ready) {
    return <SplashScreen />;
  } else if (!View) {
    content = <NotFound />;
  } else if (nav?.needsData && !dataset) {
    content = <NoAnalysis />;
  } else {
    content = (
      <>
        <View />
        {dataset ? <ViewPager path={route.path} /> : null}
      </>
    );
  }
  return (
    <Shell>
      <ErrorBoundary resetKey={`${route.path}:${dataset?.dna.analysisMetadata.id ?? ""}`}>
        {content}
      </ErrorBoundary>
    </Shell>
  );
}

export function App({
  initial = null,
  store,
}: {
  initial?: Dataset | null;
  /** Where recent analyses are kept (tests); the browser's storage otherwise. */
  store?: RecentStore;
}) {
  return (
    <AppProvider initial={initial} store={store}>
      <Routes />
    </AppProvider>
  );
}
