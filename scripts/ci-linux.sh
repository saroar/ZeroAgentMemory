#!/usr/bin/env bash
# Native Linux distribution check. Run only on a disposable GitHub runner.
set -euo pipefail

if [[ "${GITHUB_ACTIONS:-}" != true || "${RUNNER_ENVIRONMENT:-}" != github-hosted ||
      "${RUNNER_OS:-}" != Linux || "$(uname -s)" != Linux || "$EUID" == 0 ||
      "$(uname -m)-unknown-linux-gnu" != "${EXPECTED_HOST:-}" ]]; then
  echo 'Use a non-root account on the expected GitHub-hosted Linux runner' >&2
  exit 2
fi
case "${GITHUB_EVENT_NAME:-}" in
  push | workflow_dispatch) ;;
  *) echo 'Use a push or manual qualification run' >&2; exit 2 ;;
esac
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
root="$(pwd -P)"
target="${EXPECTED_HOST%-gnu}-musl"
export CARGO_TARGET_DIR="$root/target"
export TMPDIR
TMPDIR="$(mktemp -d /tmp/zam-musl.XXXXXXXX)"
dpkg-query -W musl musl-dev musl-tools
export "CC_${target//-/_}=musl-gcc"
export "CFLAGS_${target//-/_}=-ffile-prefix-map=$HOME=/local"
# The package verifier requires a static executable without a dynamic loader.
export RUSTFLAGS="--remap-path-prefix=$HOME=/local -C relocation-model=static -C target-feature=+crt-static"
cargo test --locked --offline --workspace --target "$target"
cargo build --locked --offline --release --package memory-cli --target "$target"
binary="$CARGO_TARGET_DIR/$target/release/zeroagentmemory"
"$binary" --version
digest="$(sha256sum "$binary" | cut -d ' ' -f1)"

# Create an isolated network namespace, then drop privileges before running
# any project code. No changes to the host firewall or its network interfaces.
for probe in properties recovery permissions; do
  sudo -n /usr/bin/unshare --net --setgid "$(id -g)" --setuid "$(id -u)" -- \
    /usr/bin/env -i PATH=/usr/bin:/bin HOME="$HOME" TMPDIR="$TMPDIR" LANG=C.UTF-8 \
    /usr/bin/python3 -B "$root/scripts/$probe.py" --binary "$binary"
done
python3 -B "$root/scripts/package.py" --target "$target" --binary "$binary" \
  --sha256 "$digest" --out "$TMPDIR/verified"
archives=("$TMPDIR"/verified/*.zip)
[[ ${#archives[@]} == 1 && -f "${archives[0]}" ]]
zip_digest="$(sha256sum "${archives[0]}" | cut -d ' ' -f1)"
printf 'musl_%s=%s\narchive_%s=%s\n' "$RUNNER_ARCH" "$digest" "$RUNNER_ARCH" "$zip_digest" >> "$GITHUB_OUTPUT"
printf '\nStatic %s passed network-isolated probes. SHA-256 %s\n' \
  "$target" "$digest" >> "$GITHUB_STEP_SUMMARY"
