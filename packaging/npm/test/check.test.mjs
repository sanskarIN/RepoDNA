// End-to-end npm-shim contract tests. The fixture executable is intentionally
// synthetic; release.yml also runs check.sh with the actual distribution binary.
import assert from "node:assert/strict";
import { chmodSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { spawnSync } from "node:child_process";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { build } from "../build.mjs";
import { PLATFORMS } from "../launcher/lib/platforms.js";

test("the npm gate checks real tarball contents, JSON stdout and exit status", {
  skip: process.platform !== "linux" || process.arch !== "x64",
}, (t) => {
  const dir = mkdtempSync(join(tmpdir(), "repodna npm é "));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const binaries = join(dir, "binaries");
  const out = join(dir, "stage");
  const version = "9.8.7";
  for (const { target, binary } of PLATFORMS) {
    const path = join(binaries, target, binary);
    mkdirSync(join(binaries, target), { recursive: true });
    writeFileSync(path, "#!/bin/sh\nexit 1\n");
  }
  const analyze = `case "$1" in
  --version) printf '%s\\n' 'repodna ${version}' ;;
  analyze)
    test -f "$2/src/lib.rs" || exit 6
    printf '%s\\n' '{"identity":{"name":"sample café"},"languages":{"primary":["rust"]}}' ;;
  *) printf '%s\\n' 'unknown command' >&2; exit 2 ;;
esac\n`;
  const native = join(binaries, "x86_64-unknown-linux-musl", "repodna");
  const check = fileURLToPath(new URL("../check.sh", import.meta.url));
  function run() {
    build({ version, out, binaries });
    return spawnSync("bash", [check, "stage"], { cwd: dir, encoding: "utf8", timeout: 60_000 });
  }
  writeFileSync(native, "#!/bin/sh\n" + analyze);
  chmodSync(native, 0o755);
  const good = run();
  assert.equal(good.error, undefined);
  assert.equal(good.status, 0, good.stderr);
  assert.match(good.stdout, /repodna 9\.8\.7 analyzed the fixture successfully/);

  writeFileSync(native, "#!/bin/sh\n" + analyze.replace("exit 2", "exit 0"));
  const wrongExit = run();
  assert.equal(wrongExit.error, undefined);
  assert.equal(wrongExit.status, 1, wrongExit.stderr);
  assert.match(wrongExit.stderr, /unexpectedly accepted an invalid command/);
});
