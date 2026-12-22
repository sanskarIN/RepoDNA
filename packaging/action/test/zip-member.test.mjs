import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

const fixture = resolve(dirname(fileURLToPath(import.meta.url)), "run-zip-member-fixture.sh");
// Run fixed shell source; pass tool-directory and ZIP/member paths as data.
const call = (...args) => spawnSync("bash", [fixture, ...args], { encoding: "utf8" });

test("reports a missing ZIP extractor clearly", () => {
  const result = call("none", "unused.zip", "expected/repodna.exe");
  assert.equal(result.status, 1, result.error?.message ?? result.stderr);
  assert.match(result.stderr, /Windows ZIP extraction requires Windows PowerShell and Git Bash cygpath/);
});

test("Windows PowerShell streams only the exact ZIP member", {
  skip: process.platform !== "win32",
}, () => {
  const work = mkdtempSync(join(dirname(fixture), "zip control "));
  try {
    const systemDir = join(process.env.SystemRoot, "System32");
    const tar = join(systemDir, "tar.exe");
    mkdirSync(join(work, "expected"));
    writeFileSync(join(work, "expected", "repodna.exe"), "expected bytes");
    writeFileSync(join(work, "another.txt"), "not selected");
    const zip = join(work, "archive with spaces.zip");
    const created = spawnSync(tar, ["-a", "-cf", zip, "expected", "another.txt"], { cwd: work });
    assert.equal(created.status, 0, created.error?.message ?? created.stderr?.toString());
    const result = call("native", systemDir, zip, "expected/repodna.exe");
    assert.equal(result.status, 0, result.error?.message ?? result.stderr);
    assert.equal(result.stdout, "expected bytes");
    const missing = call("native", systemDir, zip, "expected/missing.exe");
    assert.notEqual(missing.status, 0);
    assert.equal(missing.stdout, "");
    const duplicate = join(work, "two same members.zip");
    const repeated = spawnSync(tar, ["-a", "-cf", duplicate,
      "expected/repodna.exe", "expected/repodna.exe"], { cwd: work });
    assert.equal(repeated.status, 0, repeated.error?.message ?? repeated.stderr?.toString());
    const ambiguous = call("native", systemDir, duplicate, "expected/repodna.exe");
    assert.notEqual(ambiguous.status, 0);
    assert.equal(ambiguous.stdout, "");
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
});
