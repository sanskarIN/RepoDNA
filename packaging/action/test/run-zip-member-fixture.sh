#!/usr/bin/env bash
# Isolate tool discovery for the ZIP-member tests without building shell code.
set -euo pipefail
case "$1" in
  none)
    PATH=''
    shift
    ;;
  native)
    PATH=$(cygpath -u -- "$2")
    shift 2
    ;;
  *) exit 2 ;;
esac
export PATH
source "${BASH_SOURCE[0]%/*}/../read-zip-member.sh" "$@"
