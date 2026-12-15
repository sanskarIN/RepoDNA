"""Offline Windows Git Bash regression for the built-in ZIP extraction path.

Run in Git Bash with unzip absent:
  python packaging/action/test/install_windows_zip.py --bash "$(which bash)"
No network, GitHub credentials, or actual release binaries are used.
"""
import argparse
import hashlib
import os
from pathlib import Path
import subprocess
import tempfile
import zipfile

CURL = """#!/usr/bin/env bash
set -euo pipefail
while [ "$#" -gt 1 ]; do
  if [ "$1" = -o ]; then output=$2; shift; fi
  shift
done
case "${1##*/}" in
  *.zip|SHA256SUMS.txt) cp "$TEST_RELEASE/${1##*/}" "$output"; printf 200 ;;
  *) printf 404 ;;
esac
"""


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--bash", required=True)
    parser.add_argument("--baseline", type=Path)
    args = parser.parse_args()
    if os.name != "nt":
        parser.error("Windows and Git Bash are required")
    installer = Path(__file__).resolve().parents[1] / "install.sh"
    tar = Path(os.environ["SystemRoot"]) / "System32" / "tar.exe"
    assert tar.is_file(), "Windows tar.exe is absent"
    check = subprocess.run(
        [args.bash, "-c", "command -v cygpath >/dev/null && ! command -v unzip >/dev/null"],
        check=False,
    )
    if check.returncode:
        parser.error("run with Git Bash and no unzip on PATH")
    with tempfile.TemporaryDirectory(prefix="repodna zip test ", dir=Path.cwd()) as tmp:
        work = Path(tmp)
        stubs = work / "stubs"
        stubs.mkdir()
        stub = stubs / "curl"
        stub.write_bytes(CURL.encode())
        stub.chmod(0o755)
        name = "repodna-9.9.9-x86_64-pc-windows-msvc"
        archive = work / (name + ".zip")
        with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED) as z:
            # A real installed native executable with a deterministic --version path.
            z.write(tar, name + "/repodna.exe")
        digest = hashlib.sha256(archive.read_bytes()).hexdigest()
        sums = work / "SHA256SUMS.txt"
        env = {
            **os.environ,
            "RUNNER_OS": "Windows",
            "RUNNER_ARCH": "X64",
            "TEST_RELEASE": work.as_posix(),
            "TEST_STUBS": stubs.as_posix(),
            "TMPDIR": work.as_posix(),
        }
        def run(script, out):
            return subprocess.run(
                [args.bash, "-c", 'export PATH="$(cygpath -u "$TEST_STUBS"):$PATH"; export TMPDIR="$(cygpath -u "$TMPDIR")"; exec bash "$1" 9.9.9 "$2"',
                 "installer-test", script.as_posix(), out.as_posix()],
                env=env,
                text=True,
                capture_output=True,
                check=False,
                timeout=45,
            )
        sums.write_text(f"{digest}  {archive.name}\n", encoding="ascii")
        if args.baseline is not None:
            baseline = run(args.baseline, work / "baseline output")
            assert baseline.returncode == 127 and "unzip: command not found" in baseline.stderr, baseline
            print("PASS stock installer reproduces missing unzip")
        out = work / "candidate output"
        fixed = run(installer, out)
        assert fixed.returncode == 0 and "bsdtar" in fixed.stdout.lower(), fixed
        assert (out / "repodna.exe").read_bytes() == tar.read_bytes()
        print("PASS checked ZIP installs and runs without unzip (spaces in paths)")
        sums.write_text(f"{'0' * 64}  {archive.name}\n", encoding="ascii")
        bad_out = work / "invalid output"
        failed = run(installer, bad_out)
        assert failed.returncode == 1 and "does not match the checksum" in failed.stderr, failed
        assert not (bad_out / "repodna.exe").exists()
        print("PASS bad checksum is rejected before installing")


if __name__ == "__main__":
    main()
