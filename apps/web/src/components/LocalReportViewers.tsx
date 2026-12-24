import { href } from "../lib/router";

const viewers = [
  { path: "/impact", name: "Change impact", command: "repodna impact", detail: "Inspect changed paths, dependents, and recorded evidence chains." },
  { path: "/architecture-diff", name: "Architecture evidence diff", command: "repodna compare --architecture-edges", detail: "Review architecture edges reported as added or removed and see coverage limitations." },
  { path: "/architecture-observations", name: "Architecture observations", command: "repodna architecture --observations", detail: "Inspect recorded workspace declarations, exclusions, and file-pair counts." },
] as const;

export function LocalReportViewers() {
  return <section aria-labelledby="local-report-viewers">
    <h2 id="local-report-viewers">Open a focused CLI report</h2>
    <p>Pick a viewer for the command that created your JSON. These reports are not full analysis files and do not need an open analysis.</p>
    <ul>
      {viewers.map(({ name, path, command, detail }) => <li key={path}>
        <a href={href(path)}>{name}</a>{" "}<small>(<code>{command}</code>)</small>
        <p>{detail}</p>
      </li>)}
    </ul>
    <p>Each viewer opens only the file you choose. It does not run the command or upload the report.</p>
  </section>;
}
