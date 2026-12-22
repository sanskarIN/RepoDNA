import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

const helper = resolve(dirname(fileURLToPath(import.meta.url)), "../read-zip-member.sh");
// Pin PATH only in the child shell, so these controls do not depend on
// whether Git Bash happens to come with unzip on the runner.
const call = (pathSetup, ...args) =>
  spawnSync("bash", ["-c", pathSetup + '; source "$@"', "--", helper, ...args],
    { encoding: "utf8", env: { ...process.env, REPODNA_TEST_SYSTEMROOT: process.env.SystemRoot ?? "" } });

test("reports a missing ZIP extractor clearly", () => {
  const result = call('PATH=""', "unused.zip", "expected/repodna.exe");
  assert.equal(result.status, 1, result.error?.message ?? result.stderr);
  assert.match(result.stderr, /ZIP extraction requires unzip or Windows tar\.exe/);
});

test("Windows built-in tar extracts only the requested ZIP member", {
  skip: process.platform !== "win32",
}, () => {
  const work = mkdtempSync(join(resolve(dirname(helper), "test"), "zip control "));
  try {
    const tar = join(process.env.SystemRoot, "System32", "tar.exe");
    mkdirSync(join(work, "expected"));
    writeFileSync(join(work, "expected", "repodna.exe"), "expected bytes");
    writeFileSync(join(work, "another.txt"), "not selected");
    const zip = join(work, "archive with spaces.zip");
    const created = spawnSync(tar, ["-a", "-cf", zip, "expected", "another.txt"], { cwd: work });
    assert.equal(created.status, 0, created.error?.message ?? created.stderr?.toString());
    const nativeOnly = 'PATH=$(cygpath -u "$REPODNA_TEST_SYSTEMROOT/System32")';
    const result = call(nativeOnly, zip, "expected/repodna.exe");
    assert.equal(result.status, 0, result.error?.message ?? result.stderr);
    assert.equal(result.stdout, "expected bytes");
    const missing = call(nativeOnly, zip, "expected/missing.exe");
    assert.notEqual(missing.status, 0);
    assert.equal(missing.stdout, "");
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
});