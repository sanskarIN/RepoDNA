#!/usr/bin/env python3
"""Verify committed dependency evidence via the actual native RepoDNA Windows CLI."""

import argparse
import ctypes
import hashlib
import json
import os
from pathlib import Path
import subprocess
import time
from ctypes import wintypes

MIB = 1024**2
SCALES = (20, 1000, 10000, 50000, 100000)


class MemoryStatus(ctypes.Structure):
    _fields_ = [
        ("length", wintypes.DWORD),
        ("load", wintypes.DWORD),
        *[(name, ctypes.c_uint64) for name in (
            "total_physical", "available_physical", "total_pagefile",
            "available_pagefile", "total_virtual", "available_virtual",
            "extended_available_virtual",
        )],
    ]


class ProcessMemory(ctypes.Structure):
    _fields_ = [
        ("length", wintypes.DWORD),
        ("page_faults", wintypes.DWORD),
        *[(name, ctypes.c_size_t) for name in (
            "peak_working", "working", "quota_peak_paged", "quota_paged",
            "quota_peak_nonpaged", "quota_nonpaged", "pagefile", "peak_pagefile",
        )],
    ]


def available_mib():
    record = MemoryStatus()
    record.length = ctypes.sizeof(record)
    if not ctypes.windll.kernel32.GlobalMemoryStatusEx(ctypes.byref(record)):
        raise OSError("cannot verify available physical memory")
    return record.available_physical // MIB


def guard(minimum):
    available = available_mib()
    if available < minimum:
        raise RuntimeError(f"RAM guard: {available} MiB available; minimum {minimum} MiB")
    return available


def process_peak(process):
    kernel = ctypes.windll.kernel32
    kernel.OpenProcess.restype = wintypes.HANDLE
    kernel.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
    kernel.CloseHandle.argtypes = [wintypes.HANDLE]
    psapi = ctypes.windll.psapi
    psapi.GetProcessMemoryInfo.argtypes = [
        wintypes.HANDLE, ctypes.POINTER(ProcessMemory), wintypes.DWORD
    ]
    handle = kernel.OpenProcess(0x1000 | 0x0010, False, process.pid)
    if not handle:
        return None
    try:
        item = ProcessMemory()
        item.length = ctypes.sizeof(item)
        if psapi.GetProcessMemoryInfo(handle, ctypes.byref(item), item.length):
            return item.peak_working
        return None
    finally:
        kernel.CloseHandle(handle)


def git(root, *args, date=None):
    env = os.environ | {"GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}
    if date:
        env |= {"GIT_AUTHOR_DATE": date, "GIT_COMMITTER_DATE": date}
    return subprocess.run(
        ["git", "-C", str(root), "-c", "user.name=Fixture Author",
         "-c", "user.email=fixture@example.invalid", *args],
        env=env, check=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        text=True, timeout=240,
    ).stdout.strip()


def manifest(root, directory, package, dependency, version):
    p = root / directory
    p.mkdir(exist_ok=True, parents=True)
    (p / "package.json").write_text(
        json.dumps({"name": package, "dependencies": {dependency: version}}),
        encoding="utf-8",
    )


def fixture(root, size):
    root.mkdir()
    git(root, "init", "-q")
    for i in range(size):
        if i % 1000 == 0:
            guard(2048)
        d = root / "src" / f"module-{i // 500:03}"
        d.mkdir(parents=True, exist_ok=True)
        (d / f"file-{i:06}.ts").write_text(f"export const value = {i};\n", encoding="utf8")
    manifest(root, "workspace-a", "a", "same", "1")
    manifest(root, "workspace-b", "b", "same", "2")
    manifest(root, "old-only", "old", "removed-dep", "4")
    manifest(root, "original location", "move", "stable-dep", "5")
    git(root, "add", "-A")
    git(root, "commit", "-qm", "baseline", date="2023-01-01T10:00:00Z")
    (root / "intermediate.md").write_text("A source-only change.\n", encoding="utf8")
    git(root, "add", "-A")
    git(root, "commit", "-qm", "source edit", date="2024-01-01T10:00:00Z")
    manifest(root, "workspace-b", "b", "same", "3")
    git(root, "rm", "--", "old-only/package.json")
    git(root, "mv", "--", "original location", "moved location")
    git(root, "add", "-A")
    git(root, "commit", "-qm", "dependency update", date="2025-01-01T10:00:00Z")
    manifest(root, "workspace-b", "b", "same", "9000")
    return git(root, "rev-parse", "HEAD"), git(root, "status", "--porcelain")


def digest(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def invoke(binary, root, folder, key, timeout):
    available_start = guard(2560)
    target = folder / (key + ".json")
    log = folder / (key + ".stderr.log")
    start = time.perf_counter()
    mem_min, peak = available_start, None
    with target.open("xb") as out, log.open("xb") as err:
        p = subprocess.Popen(
            [str(binary), "analyze", str(root), "--profile", "deep",
             "--no-store", "--reproducible", "--format", "json"],
            stdout=out, stderr=err, env=os.environ | {"SOURCE_DATE_EPOCH": "1767225600"},
        )
        try:
            while p.poll() is None:
                mem_min = min(mem_min, guard(2048))
                measured = process_peak(p)
                if measured is not None:
                    peak = max(peak or 0, measured)
                if time.perf_counter() - start > timeout:
                    raise TimeoutError("bounded native CLI trial timed out")
                time.sleep(.1)
        finally:
            if p.poll() is None:
                p.terminate()  # only the exact benchmark-owned CLI process
                p.wait(timeout=15)
    elapsed_seconds = time.perf_counter() - start
    if p.returncode:
        raise RuntimeError(f"native CLI returned {p.returncode}; see {log.name}")
    with target.open(encoding="utf-8") as f:
        artifact = json.load(f)
    snapshots = [x.get("dependencies") for x in artifact["evolution"]["snapshots"]]
    actual = artifact["insights"]["recentChanges"].get("dependencyChanges", [])
    changes = [
        [x["manifest"], x["name"], x["change"], x.get("from"), x.get("to")]
        for x in actual
    ]
    return {
        "elapsed_seconds": elapsed_seconds, "min_available_mib": mem_min,
        "sampled_cli_peak_working_set_bytes": peak, "snapshot_dependency_counts": snapshots,
        "dependency_changes": changes, "artifact_sha256": digest(target),
        "version": artifact["tool"]["version"],
    }


def main(a):
    if not 30 <= a.timeout <= 900:
        raise ValueError("timeout must be between 30 and 900 seconds")
    if os.name != "nt":
        raise RuntimeError("Windows-only guard and working-set accounting")
    folder = a.fresh_output.resolve()
    if folder.drive.upper() != "E:" or not folder.parent.is_dir():
        raise ValueError("Specify a new output directory with an existing parent on E:")
    guard(2560)
    folder.mkdir()
    want = [
        ["old-only/package.json", "removed-dep", "removed", "4", None],
        ["workspace-b/package.json", "same", "changed", "2", "3"],
    ]
    trials = []
    for n in a.files:
        trial = folder / f"files-{n}"
        trial.mkdir()
        root = trial / "Repository with space"
        rev, initial = fixture(root, n)
        repetitions = []
        if a.before:
            repetitions.append(("baseline", a.before.resolve(strict=True)))
        repetitions.append(("candidate", a.candidate.resolve(strict=True)))
        result = {"files": n, "fixture_head": rev, "executions": {}}
        for name, binary in repetitions:
            if binary.suffix.lower() != ".exe":
                raise ValueError("Provide pinned native Windows .exe paths")
            runs = [
                invoke(binary, root, trial, f"{name}-{sample+1}", a.timeout)
                for sample in range(a.repeat)
            ]
            assert git(root, "rev-parse", "HEAD") == rev and git(root, "status", "--porcelain") == initial
            if name == "candidate":
                for x in runs:
                    assert x["snapshot_dependency_counts"][0] == 3, x
                    assert x["snapshot_dependency_counts"][-1] == 2, x
                    assert x["dependency_changes"] == want, x
            result["executions"][name] = {"binary_sha256": digest(binary), "runs": runs}
        trials.append(result)
    report = {
        "trials": trials,
        "method": "Sequential native CLI; first launch then repeats, no OS cache flush; "
        "scope is CLI process working set sampled every 100ms, not aggregate process tree.",
        "supported_scales": SCALES,
    }
    (folder / "aggregate.json").write_text(json.dumps(report, indent=2) + "\n", encoding="utf8")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("candidate", type=Path)
    parser.add_argument("fresh_output", type=Path)
    parser.add_argument("--before", type=Path)
    parser.add_argument("--files", nargs="+", type=int, choices=SCALES, default=[20])
    parser.add_argument("--repeat", choices=range(1, 6), type=int, default=2)
    parser.add_argument("--timeout", type=int, default=240, metavar="SECONDS")
    main(parser.parse_args())
