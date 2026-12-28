#!/usr/bin/env bash
# Check everything, then build and probe the native release CLI. Never signs, installs or publishes.
set -euo pipefail

fail() {
  printf 'error: %s\n' "$1" >&2
  exit "${2:-1}"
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
  fail "Native Python 3.11 or later is required" 2
}

[[ $# -eq 0 ]] || fail "release.sh takes no arguments" 2
[[ -n "${HOME:-}" ]] || fail "HOME must be set to remap build paths" 2

deny_network=""
windows=""
python=(python3)
shell=bash
case "$(uname -s)" in
  Darwin) deny_network="--deny-network" ;;
  Linux) ;;
  MINGW* | MSYS*)
    windows=1
    # Another bash on PATH may belong to the Windows Subsystem for Linux.
    shell="$BASH"
    select_windows_python
    ;;
  *) fail "Use macOS, Linux or Git Bash on Windows" 2 ;;
esac

# Keep the pinned toolchain and native output path, whatever the caller exported.
unset CDPATH RUSTUP_TOOLCHAIN CARGO_BUILD_TARGET
export RUSTUP_AUTO_INSTALL=0

root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)"
cd -- "$root"

export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$root/target}"
if [[ -n "$windows" && "$CARGO_TARGET_DIR" == [A-Za-z]:[\\/]* ]]; then
  CARGO_TARGET_DIR="$(cygpath -u "$CARGO_TARGET_DIR")"
fi
[[ "$CARGO_TARGET_DIR" == /* ]] || fail "CARGO_TARGET_DIR must be an absolute path" 2
# Explicit selection also overrides build.target from Cargo configuration.
host="$(rustc -vV | tr -d '\r' | sed -n 's/^host: //p')"
[[ -n "$host" ]] || fail "Could not determine the native Rust target"
if [[ -n "$windows" ]]; then
  [[ "$host" == *-pc-windows-msvc ]] || fail "Use the MSVC Rust toolchain on Windows" 2
  # Bash and native programs both accept the C:/directory form.
  root="$(cygpath -am "$root")"
  CARGO_TARGET_DIR="$(cygpath -am "$CARGO_TARGET_DIR")"
fi
binary="$CARGO_TARGET_DIR/$host/release/zeroagentmemory${windows:+.exe}"

# Mandatory gate. A failure stops here with the same status.
"$shell" scripts/debug.sh --check >&2

# Replace ambient compiler flags with the path remapping described in RELEASE.md.
# Cargo and the C build split these variables on whitespace.
if [[ -n "$windows" ]]; then
  # Cargo splits the encoded form only at \x1f, so the profile path may contain
  # spaces. The second flag keeps the linker from recording the full PDB path. Git
  # Bash must not rewrite either as a path. No C prefix map is set for MSVC.
  unset CFLAGS RUSTFLAGS
  profile="$(cygpath -aw "${USERPROFILE:-$HOME}")"
  export MSYS2_ENV_CONV_EXCL="CARGO_ENCODED_RUSTFLAGS${MSYS2_ENV_CONV_EXCL:+;$MSYS2_ENV_CONV_EXCL}"
  export CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=$profile=/local"$'\x1f'"-Clink-arg=/PDBALTPATH:%_PDB%"
else
  case "$HOME" in
    *[[:space:]]*)
      printf 'warning: HOME contains whitespace. The executable may contain local paths\n' >&2
      ;;
    *)
      unset CARGO_ENCODED_RUSTFLAGS
      export RUSTFLAGS="--remap-path-prefix=$HOME=/local"
      export CFLAGS="-ffile-prefix-map=$HOME=/local"
      ;;
  esac
fi

cargo build --locked --offline --target "$host" --release --package memory-cli >&2

package="$(cargo pkgid --locked --offline --package memory-cli | tr -d '\r')"
expected="zeroagentmemory ${package##*[#@]}"
actual="$("$binary" --version | tr -d '\r')"
[[ "$actual" == "$expected" ]] || fail "Expected version '$expected' but found '$actual'"

for probe in properties recovery permissions; do
  "${python[@]}" -B "scripts/$probe.py" --binary "$binary" ${deny_network:+"$deny_network"} >&2
done

digest="$("${python[@]}" -I -B -c \
  'import hashlib, sys; print(hashlib.sha256(open(sys.argv[1], "rb").read()).hexdigest())' \
  "$binary" | tr -d '\r')"

printf 'Executable: %s\nSHA-256: %s\n' "$binary" "$digest"
