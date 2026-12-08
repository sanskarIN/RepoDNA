#!/usr/bin/env bash
# Packs the staged packages and tests an offline global CLI install of the two
# local tarballs. This exercises npm's bin shim and runs the installed binary.
# The optional web server and WASM analysis are checked separately. Linux x64.
#
# Usage: packaging/npm/check.sh DIR
set -euo pipefail

input=${1:?Usage: packaging/npm/check.sh DIR}
dir=$(cd "$input" && pwd -P)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# Explicit local configuration avoids machine-wide settings such as bin-links=false
# when qualifying the default npm installation. No lifecycle or network is needed.
touch "$work/user.npmrc" "$work/global.npmrc"
npm_args=(--userconfig "$work/user.npmrc" --globalconfig "$work/global.npmrc"
  --cache "$work/npm-cache" --offline --ignore-scripts --no-audit --no-fund)
mkdir -p "$work/tarballs"
node --input-type=module -e '
  import { readFileSync } from "node:fs";
  import { join } from "node:path";
  const root = process.argv[1];
  const load = (name) => JSON.parse(readFileSync(join(root, name, "package.json"), "utf8"));
  const launcher = load("repodna");
  const target = load("repodna-linux-x64");
  if (launcher.version !== target.version ||
      launcher.optionalDependencies?.[target.name] !== target.version ||
      target.name !== "@sanskarin/repodna-linux-x64" ||
      launcher.bin?.repodna !== "bin/repodna.js" ||
      !target.os?.includes("linux") || !target.cpu?.includes("x64")) {
    throw new Error("The staged launcher/platform package metadata does not match.");
  }
' "$dir"
for package in "$dir"/*/; do
  (cd "$package" && npm "${npm_args[@]}" pack --pack-destination "$work/tarballs" >/dev/null)
done

version=$(node -p 'JSON.parse(require("node:fs").readFileSync(process.argv[1], "utf8")).version' \
  "$dir/repodna/package.json")
launcher_tgz="$work/tarballs/sanskarin-repodna-$version.tgz"
platform_tgz="$work/tarballs/sanskarin-repodna-linux-x64-$version.tgz"
prefix="$work/prefix"
npm "${npm_args[@]}" install --global --prefix "$prefix" --bin-links --include=optional \
  "$launcher_tgz" "$platform_tgz"
command="$prefix/bin/repodna"
direct="$dir/repodna-linux-x64/bin/repodna"
actual=$("$command" --version)
if [ "$actual" != "repodna $version" ]; then
  printf 'Installed CLI returned unexpected version: %s (expected repodna %s)\n' "$actual" "$version" >&2
  exit 1
fi

sample="$work/sample café"
mkdir -p "$sample/src"
printf 'pub fn add(a: i32, b: i32) -> i32 { a + b }\n' > "$sample/src/lib.rs"
printf '[package]\nname = "repodna-npm-smoke"\nversion = "0.1.0"\n' > "$sample/Cargo.toml"
analysis_args=(analyze "$sample" --profile quick --format json --quiet --no-store
  --no-user-config --no-project-config)
"$command" "${analysis_args[@]}" >"$work/npm.repodna" 2>"$work/npm-analyze.stderr"
"$direct" "${analysis_args[@]}" >"$work/direct.repodna" 2>"$work/direct-analyze.stderr"
if ! cmp -s "$work/npm-analyze.stderr" "$work/direct-analyze.stderr"; then
  printf 'Installed CLI changed analysis stderr relative to the staged binary.\n' >&2
  exit 1
fi
node --input-type=module -e '
  import assert from "node:assert/strict";
  import { readFileSync } from "node:fs";
  function load(path) {
    const dna = JSON.parse(readFileSync(path, "utf8"));
    if (dna.identity.name !== "sample café" || dna.languages.primary[0] !== "rust") {
      throw new Error("CLI did not analyze the Unicode-path sample correctly.");
    }
    // Exclude only session identity, clock values, and elapsed times. Findings,
    // fingerprints, configuration, and all other report fields still must agree.
    const metadata = dna.analysisMetadata;
    if (metadata) {
      delete metadata.id;
      delete metadata.generatedAt;
      delete metadata.durationMs;
      for (const analyzer of metadata.analyzers ?? []) delete analyzer.durationMs;
      for (const source of metadata.dataSources ?? []) delete source.accessedAt;
    }
    return dna;
  }
  assert.deepStrictEqual(load(process.argv[1]), load(process.argv[2]),
    "Installed CLI analysis differs from the staged binary.");
' "$work/npm.repodna" "$work/direct.repodna"

# Qualify the status and diagnostic bytes as well as where they are written.
for lane in npm direct; do
  if [ "$lane" = npm ]; then binary=$command; else binary=$direct; fi
  if "$binary" repodna-smoke-unknown-command >"$work/$lane-invalid.stdout" 2>"$work/$lane-invalid.stderr"; then
    printf '%s CLI unexpectedly accepted an invalid command.\n' "$lane" >&2
    exit 1
  else
    status=$?
    if [ "$status" -ne 2 ] || [ -s "$work/$lane-invalid.stdout" ] || [ ! -s "$work/$lane-invalid.stderr" ]; then
      printf '%s CLI did not preserve the expected error channel or exit status.\n' "$lane" >&2
      exit 1
    fi
  fi
done
if ! cmp -s "$work/npm-invalid.stderr" "$work/direct-invalid.stderr"; then
  printf 'Installed CLI changed the invalid-command diagnostic.\n' >&2
  exit 1
fi
printf 'Installed npm command %s analyzed the fixture successfully.\n' "$actual"

# A copied directory is sufficient only for the optional web/WASM checks below.
modules="$work/node_modules/@sanskarin"
mkdir -p "$modules"
if [ -d "$dir/repodna-web" ]; then
  cp -r "$dir/repodna-web" "$modules/"
  node "$modules/repodna-web/bin/repodna-web.js" --version
  node --input-type=module -e '
    const { createWebServer, root } = await import(process.argv[1]);
    const server = createWebServer(root).listen(0, "127.0.0.1", async () => {
      const response = await fetch(`http://127.0.0.1:${server.address().port}/`);
      const page = await response.text();
      server.close();
      if (response.status !== 200 || !page.includes("<div id=\"root\">")) {
        console.error(`The web interface was not served: ${response.status}`);
        process.exit(1);
      }
      console.log("The web interface is served.");
    });
  ' "$modules/repodna-web/lib/index.js"
fi

if [ -d "$dir/repodna-wasm" ]; then
  # Its one dependency, as npm would install it next to it.
  repository=$(cd "$(dirname "$0")/../.." && pwd)
  mkdir -p "$work/node_modules/@bjorn3"
  cp -r "$repository/node_modules/@bjorn3/browser_wasi_shim" "$work/node_modules/@bjorn3/"
  cp -r "$dir/repodna-wasm" "$modules/"
  node "$modules/repodna-wasm/bin/repodna-wasm.js" --version
  sample="$work/sample"
  mkdir -p "$sample/src"
  printf 'pub fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n' > "$sample/src/lib.rs"
  printf '[package]\nname = "sample"\nversion = "0.1.0"\n' > "$sample/Cargo.toml"
  node "$modules/repodna-wasm/bin/repodna-wasm.js" analyze "$sample" --profile quick \
    --output "$work/sample.repodna"
  node -e '
    const dna = JSON.parse(require("node:fs").readFileSync(process.argv[1], "utf8"));
    if (dna.identity.name !== "sample" || dna.languages.primary[0] !== "rust") {
      console.error("The WebAssembly analysis did not find the sample repository.");
      process.exit(1);
    }
    console.log("The WebAssembly analysis works.");
  ' "$work/sample.repodna"
fi
