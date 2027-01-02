import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { once } from "node:events";
import { cpSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createInterface } from "node:readline";
import { after, before, test } from "node:test";

let fixture;
let entry;
const version = "1.6.0";
const page = "<!doctype html><title>RepoDNA CLI test</title>";

before(() => {
  fixture = mkdtempSync(join(tmpdir(), "repodna-web-cli-"));
  cpSync(new URL("../web/", import.meta.url), fixture, { recursive: true });
  writeFileSync(join(fixture, "package.json"), JSON.stringify({ type: "module", version }));
  mkdirSync(join(fixture, "dist"));
  writeFileSync(join(fixture, "dist", "index.html"), page);
  entry = join(fixture, "bin", "repodna-web.js");
});

after(() => rmSync(fixture, { recursive: true, force: true }));

async function start(t, ...args) {
  const child = spawn(process.execPath, [entry, "--port", "0", ...args], {
    stdio: ["ignore", "pipe", "pipe"],
  });
  const closed = once(child, "close");
  let stderr = "";
  child.stderr.setEncoding("utf8");
  child.stderr.on("data", (chunk) => (stderr += chunk));
  const lines = createInterface({ input: child.stdout });
  t.after(async () => {
    lines.close();
    child.kill();
    await closed;
  });
  const readiness = await Promise.race([
    once(lines, "line").then(([line]) => ({ line })),
    closed.then(([code]) => ({ code })),
  ]);
  assert.ok("line" in readiness, "web CLI exited before announcing readiness: " + stderr);
  return { line: readiness.line, lines, stderr: () => stderr };
}

test("JSON mode announces a reachable ephemeral local server", { timeout: 5000 }, async (t) => {
  const { line, lines, stderr } = await start(t, "--json");
  const extra = [];
  lines.on("line", (line) => extra.push(line));
  const status = JSON.parse(line);
  assert.ok(status.port > 0 && status.port <= 65535);
  assert.deepEqual(status, {
    version,
    host: "127.0.0.1",
    port: status.port,
    url: "http://127.0.0.1:" + status.port + "/",
    localOnly: true,
  });
  const response = await fetch(status.url);
  assert.equal(response.status, 200);
  assert.equal(await response.text(), page);
  assert.deepEqual(extra, []);
  assert.equal(stderr(), "");
});

test("the default still announces a human-readable local URL", { timeout: 5000 }, async (t) => {
  const { line } = await start(t);
  assert.match(line, /^The RepoDNA web interface 1\.6\.0 is at http:\/\/127\.0\.0\.1:\d+\/ \(this machine only\)\.$/);
});

test("JSON mode still sends a usage error for an invalid port", () => {
  const result = spawnSync(process.execPath, [entry, "--json", "--port", "65536"], {
    encoding: "utf8",
    timeout: 5000,
  });
  assert.ifError(result.error);
  assert.equal(result.status, 2);
  assert.equal(result.stdout, "");
  assert.match(result.stderr, /65536 is not a port/);
});
