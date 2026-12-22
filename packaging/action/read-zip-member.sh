#!/usr/bin/env bash
# Write one exact member of a previously checksum-verified ZIP to stdout.
set -euo pipefail
archive=$1
member=$2
if command -v unzip > /dev/null; then
  exec unzip -p "$archive" "$member"
fi
if command -v tar.exe > /dev/null; then
  exec tar.exe -xOf "$archive" -- "$member"
fi
echo "::error title=RepoDNA::ZIP extraction requires unzip or Windows tar.exe (bsdtar)." >&2
exit 1
