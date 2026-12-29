#!/usr/bin/env bash
# Install a reviewed copy into this clone. Only index and tree names are checked.
set -euo pipefail
export LC_ALL=C GIT_NO_REPLACE_OBJECTS=1
shopt -s nocasematch

refuse() {
  printf 'ZeroAgentMemory: %s\n' "$1" >&2
  exit 1
}

check_paths() {
  local path
  while IFS= read -r -d '' path; do
    if [[ $path =~ \.env(rc)?([./]|$) ]]; then
      refuse 'An environment file was found. Keep it out of the index and outgoing history.'
    fi
  done
}

check_push() {
  local ref oid remote old commit
  while read -r ref oid remote old; do
    [[ $oid =~ ^[[:xdigit:]]+$ ]] || refuse 'Invalid push input.'
    if [[ $oid =~ ^0+$ ]]; then continue; fi
    # Inspect every reachable snapshot, including files removed before the tip.
    git rev-parse --verify "$oid^{commit}" >/dev/null || refuse 'Expected a commit.'
    git rev-list "$oid" -- | while IFS= read -r commit; do
      git ls-tree --full-tree --name-only -rz "$commit" | check_paths
    done
  done
}

install_hooks() {
  local hooks name path
  if git config --get core.hooksPath >/dev/null; then
    refuse 'A custom hooks directory is configured. Keep it and integrate the checks manually.'
  fi
  hooks="$(git rev-parse --path-format=absolute --git-common-dir)/hooks"
  [[ ! -L "$hooks" ]] || refuse 'Linked hooks directory.'
  mkdir -p "$hooks"
  for name in pre-commit pre-push; do
    path="$hooks/$name"
    if [[ -L "$path" || -e "$path" ]]; then
      [[ -f "$path" && -x "$path" ]] && cmp -s "$0" "$path" || refuse "Existing $name hook left unchanged."
    fi
  done
  for name in pre-commit pre-push; do
    path="$hooks/$name"
    if [[ ! -e "$path" ]]; then
      (umask 077; set -C; cat "$0" > "$path")
      chmod 700 "$path"
    fi
  done
  printf 'Installed pre-commit and pre-push environment filename checks in this clone.\n'
}

case "$(basename "$0")" in
  pre-commit) git ls-files --cached -z --full-name -- :/ | check_paths ;;
  pre-push) check_push ;;
  *)
    case "${1:-}" in
      install) install_hooks ;;
      pre-commit) git ls-files --cached -z --full-name -- :/ | check_paths ;;
      pre-push) check_push ;;
      *) refuse 'Use install, pre-commit or pre-push.' ;;
    esac
    ;;
esac
