#!/usr/bin/env bash
# Build, run or check the native debug CLI. Works offline and installs nothing.
set -euo pipefail

usage() {
  cat <<'EOF'
Usage:
  debug.sh              Build the debug CLI and print its path
  debug.sh -- ARGS...   Build, then run the CLI with ARGS. Only the CLI writes to stdout
  debug.sh --check      Run format, lint, test, documentation and probe checks

Builds use the locked dependencies already on this machine. Fetch them once with
`cargo fetch --locked` in the repository root.
CARGO_TARGET_DIR can name an absolute build directory. The default is target/.
On Windows, use Git Bash, the MSVC Rust toolchain and native Python 3.11 or later.
EOF
}

fail() {
  printf 'error: %s\n' "$1" >&2
  exit 2
}

# Windows installs may offer only python or py, and python3 may be a Store placeholder.
select_windows_python() {
  local candidate
  for candidate in python3 python "py -3"; do
    read -r -a python <<<"$candidate"
    if "${python[@]}" -I -B -c \
      'import sys; sys.exit(sys.platform != "win32" or sys.version_info < (3, 11))' \
      </dev/null >/dev/null 2>&1; then
      return 0
    fi
  done
  fail "Native Python 3.11 or later is required"
}

mode=build
if [[ $# -gt 0 ]]; then
  case "$1" in
    --) mode=run; shift ;;
    --check) [[ $# -eq 1 ]] || fail "--check takes no arguments"; mode=check ;;
    -h | --help) usage; exit 0 ;;
    *) usage >&2; exit 2 ;;
  esac
fi

deny_network=""
windows=""
python=(python3)
case "$(uname -s)" in
  Darwin) deny_network="--deny-network" ;;
  Linux) ;;
  MINGW* | MSYS*) windows=1 ;;
  *) fail "Use macOS, Linux or Git Bash on Windows" ;;
esac

# Keep the pinned toolchain and native output path, whatever the caller exported.
unset CDPATH RUSTUP_TOOLCHAIN CARGO_BUILD_TARGET
export RUSTUP_AUTO_INSTALL=0

caller="$PWD"
root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)"
cd -- "$root"

export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$root/target}"
if [[ -n "$windows" && "$CARGO_TARGET_DIR" == [A-Za-z]:[\\/]* ]]; then
  CARGO_TARGET_DIR="$(cygpath -u "$CARGO_TARGET_DIR")"
fi
[[ "$CARGO_TARGET_DIR" == /* ]] || fail "CARGO_TARGET_DIR must be an absolute path"
# Explicit selection also overrides build.target from Cargo configuration.
host="$(rustc -vV | tr -d '\r' | sed -n 's/^host: //p')"
[[ -n "$host" ]] || fail "Could not determine the native Rust target"
if [[ -n "$windows" ]]; then
  [[ "$host" == *-pc-windows-msvc ]] || fail "Use the MSVC Rust toolchain on Windows"
  # Bash and native programs both accept the C:/directory form.
  root="$(cygpath -am "$root")"
  CARGO_TARGET_DIR="$(cygpath -am "$CARGO_TARGET_DIR")"
fi
binary="$CARGO_TARGET_DIR/$host/debug/zeroagentmemory${windows:+.exe}"

# Leave stdin and stdout untouched for an MCP client.
cargo_offline() {
  local subcommand="$1" status
  shift
  cargo "$subcommand" --locked --offline --target "$host" "$@" </dev/null >&2 || {
    status=$?
    printf 'If a locked dependency is missing, run this once while online:\n' >&2
    printf '  cd %q && cargo fetch --locked\n' "$root" >&2
    return "$status"
  }
}

if [[ "$mode" == check ]]; then
  [[ -z "$windows" ]] || select_windows_python
  cargo fmt --all -- --check >&2
  cargo_offline clippy --workspace --all-targets -- -D warnings
  cargo_offline test --workspace
  RUSTDOCFLAGS="-D warnings" cargo_offline doc --workspace --no-deps
fi

cargo_offline build --package memory-cli

case "$mode" in
  run)
    # Resolve relative CLI paths from where the user started.
    cd -- "$caller"
    exec "$binary" ${1+"$@"}
    ;;
  check)
    "${python[@]}" -B scripts/test_package.py >&2
    ZAM_BINARY="$binary" "${python[@]}" -I -B -S -m unittest discover -s viewer >&2
    for probe in properties recovery permissions; do
      "${python[@]}" -B "scripts/$probe.py" --binary "$binary" ${deny_network:+"$deny_network"} >&2
    done
    printf 'All debug checks passed.\n' >&2
    ;;
esac

printf '%s\n' "$binary"
