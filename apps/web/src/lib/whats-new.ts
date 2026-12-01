/** Release highlights displayed offline using the changelog bundled with the app. */
export interface ReleaseNotes {
  version: string;
  date: string | null;
  highlights: string[];
}

export const WHATS_NEW_SEEN_KEY = "repodna-whats-new-seen";
let sessionSeen: string | null = null;

/** Return only the chosen released version, never upcoming Unreleased changes. */
export function releaseNotes(changelog: string, version: string, maximum = 6): ReleaseNotes {
  const lines = changelog.split(/\r?\n/);
  const heading = `## [${version}]`;
  const start = lines.findIndex((line) => line === heading || line.startsWith(heading + " - "));
  if (start === -1 || maximum <= 0) return { version, date: null, highlights: [] };

  const title = lines[start] ?? "";
  const date = title.startsWith(heading + " - ") ? title.slice(heading.length + 3).trim() : null;
  const highlights: string[] = [];
  const limit = maximum === Infinity ? Number.MAX_SAFE_INTEGER : Math.floor(maximum);
  if (!Number.isFinite(limit) || limit <= 0) return { version, date, highlights };

  // A changelog bullet may wrap across multiple indented Markdown lines.
  // Read each complete bullet instead of silently truncating release highlights.
  let pending: string | null = null;
  const flush = () => {
    if (pending === null || highlights.length >= limit) return;
    // Changelog is trusted bundled text, but never interpret it as HTML.
    const text = pending
      .replace(/\[([^\]]+)\]\([^)]+\)/g, "$1")
      .replace(/[\u0060*]/g, "")
      .replace(/\s+/g, " ")
      .trim();
    if (text) highlights.push(text);
    pending = null;
  };
  for (const line of lines.slice(start + 1)) {
    if (line.startsWith("## [")) break;
    if (line.startsWith("- ")) {
      flush();
      if (highlights.length >= limit) break;
      pending = line.slice(2);
    } else if (
      pending !== null &&
      /^[ \t]{2,}\S/.test(line) &&
      !/^[ \t]+[-*+]\s/.test(line)
    ) {
      pending += " " + line.trim();
    } else {
      flush();
      if (highlights.length >= limit) break;
    }
  }
  flush();
  return { version, date, highlights };
}

/** Per-browser version gate. Falls back to memory when browser storage is disabled. */
export function needsWhatsNew(version: string, storage?: Pick<Storage, "getItem">): boolean {
  if (!version.trim()) return false;
  try {
    return (storage ?? window.localStorage).getItem(WHATS_NEW_SEEN_KEY) !== version;
  } catch {
    return sessionSeen !== version;
  }
}

/** A dismissed announcement stays dismissed until the next version is installed. */
export function markWhatsNewSeen(version: string, storage?: Pick<Storage, "setItem">): void {
  sessionSeen = version;
  try {
    (storage ?? window.localStorage).setItem(WHATS_NEW_SEEN_KEY, version);
  } catch {
    // Disabled storage does not prevent dismissing the announcement in this session.
  }
}
