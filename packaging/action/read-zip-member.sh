#!/usr/bin/env bash
# Stream one exact member of a previously checksum-verified Windows ZIP.
set -euo pipefail
archive=$1
member=$2
if command -v powershell.exe >/dev/null && command -v cygpath >/dev/null; then
  # Pass native archive/script paths explicitly; the ZIP member is not a host path.
  helper=$(cygpath -u -- "${BASH_SOURCE[0]}")
  script=$(cygpath -w -- "${helper%/*}/read-zip-member.ps1")
  native_archive=$(cygpath -w -- "$archive")
  MSYS2_ARG_CONV_EXCL='*' exec powershell.exe -NoProfile -NonInteractive -File "$script" "$native_archive" "$member"
fi
if [[ "${RUNNER_OS:-}" != Windows ]] && command -v unzip >/dev/null; then
  exec unzip -p "$archive" "$member"
fi
echo "::error title=RepoDNA::Windows ZIP extraction requires Windows PowerShell and Git Bash cygpath." >&2
exit 1
