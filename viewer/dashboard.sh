#!/usr/bin/env bash
# Start a single local dashboard. No daemon, package install or login task.
set -euo pipefail
umask 077
unset CDPATH
root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)"
if [[ -x /opt/homebrew/bin/python3 ]]; then
    python=/opt/homebrew/bin/python3
else
    python="$(command -v python3 || command -v python || true)"
fi
if [[ -z "$python" ]] || ! "$python" -I -B -S -c 'import sys; sys.exit(sys.version_info < (3,11))'; then
    printf '%s\n' 'Python 3.11 or newer is required.' >&2
    exit 1
fi
exec "$python" -I -B -S "$root/dashboard.py" "$@"
