#!/usr/bin/env python3
"""Reproducible cold/warm source-scan qualification for existing RepoDNA binaries."""

from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
from time import perf_counter

SIZES = (1_000, 10_000, 50_000, 100_000)
MAX_OUTPUT = 512 * 1024 * 1024
EPOCH = "1790000000"


def digest(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def fixture_bytes(index: int, edited: bool = False) -> bytes:
    direct = "0" if index % 64 == 0 else "prior"
    imported = "" if direct == "0" else f'import {{ value as prior }} from "./f{index - 1:06}";\n'
    return (imported + f"export const value = {direct} + {index + (1 if edited else 0)};\n").encode()


def create_fixture(root: Path, count: int) -> tuple[Path, str]:
    target = root / "src" / "group0000" / "f000001.ts"
    target.parent.mkdir(parents=True)
    layout = hashlib.sha256()
    for index in range(count):
        dest = root / "src" / f"group{index // 64:04}" / f"f{index:06}.ts"
        if index % 64 == 0:
            dest.parent.mkdir(parents=True, exist_ok=True)
        data = fixture_bytes(index)
        dest.write_bytes(data)
        layout.update(dest.relative_to(root).as_posix().encode() + b"\0")
        layout.update(hashlib.sha256(data).digest())
    return target, layout.hexdigest()


def read_bounded(path: Path) -> object:
    with path.open("rb") as file:
        data = file.read(MAX_OUTPUT + 1)
    if len(data) > MAX_OUTPUT:
        raise RuntimeError(f"Report exceeds the fixture reader's {MAX_OUTPUT} byte cap")
    return json.loads(data)


def run(binary: Path, root: Path, home: Path, report: Path, timeout: int,
        gnu_time: Path | None, *, uncached: bool = False) -> dict:
    home.mkdir(parents=True, exist_ok=True)
    env = dict(os.environ, REPODNA_HOME=str(home), SOURCE_DATE_EPOCH=EPOCH)
    command = [str(binary), "analyze", str(root), "--profile", "standard",
               "--reproducible", "--format", "json"]
    if uncached:
        command.extend(["--no-store", "--no-cache"])
    memory_file = report.with_suffix(".peak-kib")
    if gnu_time is not None:
        command = [str(gnu_time), "-f", "%M", "-o", str(memory_file), "--", *command]
    started = perf_counter()
    with report.open("xb") as output, report.with_suffix(".stderr").open("xb") as errors:
        completed = subprocess.run(command, cwd=root, env=env, stdin=subprocess.DEVNULL,
                                   stdout=output, stderr=errors, timeout=timeout, check=False)
    wall_ms = round((perf_counter() - started) * 1000, 3)
    if completed.returncode:
        raise RuntimeError(f"{report.name}: RepoDNA exited {completed.returncode}; see sibling stderr")
    raw = read_bounded(report)
    if not isinstance(raw, dict) or not isinstance(raw.get("structure"), dict):
        raise RuntimeError(f"{report.name}: no structure object")
    memory = int(memory_file.read_text(encoding="ascii").strip()) if gnu_time else None
    structure = raw["structure"]
    metadata = raw.get("analysisMetadata")
    analyzers = metadata.get("analyzers") if isinstance(metadata, dict) else None
    discovery_message = next((row.get("message") for row in analyzers
        if isinstance(row, dict) and row.get("stage") == "discovery"), None) if isinstance(analyzers, list) else None
    hit_signal = re.search(r"; ([\d,]+) analys(?:is|es) reused from the cache", discovery_message) if isinstance(discovery_message, str) else None
    reported_reuse = int(hit_signal.group(1).replace(",", "")) if hit_signal else None
    files = structure.get("files")
    if not isinstance(files, list):
        raise RuntimeError(f"{report.name}: no inventory list")
    entries = []
    seen = set()
    for row in files:
        if not isinstance(row, dict) or not isinstance(row.get("path"), str):
            raise RuntimeError(f"{report.name}: invalid observed path")
        path = row["path"]
        if path in seen:
            raise RuntimeError(f"{report.name}: duplicate inventory path")
        seen.add(path)
        entries.append((path, row.get("hash"), row.get("category"), row.get("lines")))
    entries.sort(key=lambda row: row[0])
    projection = json.dumps(entries, ensure_ascii=False, separators=(",", ":"), sort_keys=True)
    return dict(wall_ms=wall_ms, peak_rss_kib=memory, report_bytes=report.stat().st_size,
                reported_cache_reuse=reported_reuse, inventory_count=len(entries), total_files=structure.get("totalFiles"),
                inventory_truncated=structure.get("truncated", False), path_projection_sha256=digest(projection.encode()),
                observed_hashes={row[0]: row[1] for row in entries[:8]})


def checked_pair(results: dict, before: str, after: str, expected_count: int) -> None:
    a, b = results[before], results[after]
    for result in (a, b):
        if result["total_files"] != expected_count:
            raise RuntimeError(f"Unexpected discovered file count: {result['total_files']}, expected {expected_count}")
    if a["path_projection_sha256"] != b["path_projection_sha256"]:
        raise RuntimeError(f"Observed inventory changed between {before} and {after}")


def run_suite(binary: Path, root: Path, results: Path, count: int, edit: Path,
              timeout: int, gnu_time: Path | None) -> dict:
    results.mkdir()
    home = results / "home"
    reports = {}
    for case in ("cold", "warm"):
        reports[case] = run(binary, root, home, results / f"{case}.json", timeout, gnu_time)
    checked_pair(reports, "cold", "warm", count)
    try:
        edit.write_bytes(fixture_bytes(1, edited=True))
        reports["edited_warm"] = run(binary, root, home, results / "edited-warm.json",
                                      timeout, gnu_time)
        reports["edited_uncached"] = run(binary, root, results / "uncached-home",
            results / "edited-uncached.json", timeout, gnu_time, uncached=True)
        checked_pair(reports, "edited_warm", "edited_uncached", count)
        modified = reports["edited_warm"]["observed_hashes"].get(edit.relative_to(root).as_posix())
        original = reports["warm"]["observed_hashes"].get(edit.relative_to(root).as_posix())
        if original != digest(fixture_bytes(1))[:16] or modified != digest(fixture_bytes(1, True))[:16]:
            raise RuntimeError("Edited fixture file hash was not observed as expected")
    finally:
        edit.write_bytes(fixture_bytes(1))
    return reports


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", type=Path, required=True)
    parser.add_argument("--candidate", type=Path, required=True)
    parser.add_argument("--new-workdir", type=Path, required=True)
    parser.add_argument("--sizes", type=int, choices=SIZES, nargs="+", default=list(SIZES))
    parser.add_argument("--repeats", type=int, choices=range(1, 6), default=2)
    parser.add_argument("--timeout", type=int, choices=range(30, 1801), metavar="30..1800", default=600)
    parser.add_argument("--gnu-time", type=Path, help="optional absolute GNU time path for peak RSS in KiB")
    parser.add_argument("--approve-execution", action="store_true",
                        help="required only after the owner approves running this benchmark")
    args = parser.parse_args()
    if not args.approve_execution:
        parser.error("Explicit approval is required before executing any binaries")
    if len(set(args.sizes)) != len(args.sizes):
        parser.error("Each fixture size must appear once")
    paths = {"baseline": args.baseline, "candidate": args.candidate}
    for path in [*paths.values(), *([args.gnu_time] if args.gnu_time else [])]:
        if not path.is_absolute() or not path.is_file():
            parser.error("Each executable must be specified as an absolute existing file")
    paths = {key: value.resolve(strict=True) for key, value in paths.items()}
    if paths["baseline"] == paths["candidate"]:
        parser.error("Use different baseline and candidate binaries")
    output = args.new_workdir.resolve()
    if output.exists() or not output.parent.is_dir():
        parser.error("Choose a new work directory under an existing parent directory")
    if shutil.disk_usage(output.parent).free < 12 * 1024 ** 3:
        parser.error("Require 12 GiB of free working space in the chosen volume")
    output.mkdir()
    fingerprints = {}
    for label, binary in paths.items():
        with binary.open("rb") as source:
            fingerprints[label] = hashlib.file_digest(source, "sha256").hexdigest()
    summary = []
    for count in sorted(args.sizes):
        work = output / str(count)
        work.mkdir()
        root = work / "fixture"
        edit, fingerprint = create_fixture(root, count)
        for trial in range(args.repeats):
            labels = ("baseline", "candidate") if trial % 2 == 0 else ("candidate", "baseline")
            result = {label: run_suite(paths[label], root, work / f"{trial + 1}-{label}", count,
                                       edit, args.timeout, args.gnu_time) for label in labels}
            summary.append(dict(files=count, fixture_sha256=fingerprint, executable_sha256=fingerprints, trial=trial + 1,
                                order=list(labels), reports=result,
                                same_observed_inventory_across_binaries=(
                                    result["baseline"]["warm"]["path_projection_sha256"] ==
                                    result["candidate"]["warm"]["path_projection_sha256"])))
        (output / "summary.json").write_text(json.dumps(summary, indent=2) + "\n", encoding="utf-8")
    print(f"Saved {len(summary)} paired trials. Peak RSS is null when GNU time was not supplied.")
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        sys.exit(f"Benchmark stopped: {error}")
