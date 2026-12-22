#!/usr/bin/env bash
# Isolate tool discovery without building shell source from arguments.
set -euo pipefail
fixture=$(cygpath -u -- "${BASH_SOURCE[0]}" 2>/dev/null || printf '%s' "${BASH_SOURCE[0]}")
case "$1" in
  none)
    PATH=''
    shift
    ;;
  native)
    system_dir=$(cygpath -u -- "$2")
    cygpath_bin=$(command -v cygpath)
    PATH="$system_dir/WindowsPowerShell/v1.0:${cygpath_bin%/*}"
    shift 2
    ;;
  *) exit 2 ;;
esac
export PATH
source "${fixture%/*}/../read-zip-member.sh" "$@"
