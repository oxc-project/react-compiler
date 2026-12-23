#!/usr/bin/env bash
# Push changes to the mirrored compiler crates in this repo into an oxc branch.
#
#   scripts/sync-to-oxc.sh [base]
#
# <base> is the react-compiler commit that oxc already contains. By default it is read
# from the newest oxc commit whose subject contains "sync from react-compiler@<sha>".
# Commits imported from oxc (those with an `Oxc-Commit:` trailer) are skipped.
#
# Creates branch `sync/react-compiler-<sha>` in the oxc sync worktree off oxc main.
# Push it and open a PR titled "chore(react_compiler): sync from react-compiler@<sha>",
# which oxc squash-merges, recording the new base.
source "$(dirname "$0")/sync-common.sh"

require_clean
ensure_sync_worktree

BASE="${1:-}"
if [ -z "$BASE" ]; then
  BASE="$(git -C "$SYNC_DIR" log "$OXC_REMOTE/main" -1 --format=%s --grep="$TO_OXC_MARKER" -F \
    | sed -nE "s/.*$TO_OXC_MARKER([0-9a-f]+).*/\1/p")"
  if [ -z "$BASE" ]; then
    echo "error: no previous sync found in oxc; pass the base react-compiler commit" >&2
    exit 1
  fi
fi
HEAD_SHA="$(git -C "$ROOT" rev-parse --short=10 HEAD)"
BRANCH="sync/react-compiler-$HEAD_SHA"

PATCHES="$(mktemp -d)"
trap 'rm -rf "$PATCHES"' EXIT

n=0
for c in $(git -C "$ROOT" rev-list --reverse --no-merges "$BASE..HEAD" -- "${PREFIXES[@]}"); do
  if git -C "$ROOT" log -1 --format=%B "$c" | grep -q "^$FROM_OXC_TRAILER:"; then
    continue
  fi
  n=$((n + 1))
  git -C "$ROOT" format-patch --quiet --stdout -1 "$c" -- "${PREFIXES[@]}" > "$PATCHES/$(printf '%04d' "$n").patch"
  echo "apply $(git -C "$ROOT" log -1 --format='%h %s' "$c")"
done

if [ "$n" -eq 0 ]; then
  echo "Nothing to sync since react-compiler@$BASE"
  exit 0
fi

git -C "$SYNC_DIR" checkout --quiet -B "$BRANCH" "$OXC_REMOTE/main"
git -C "$SYNC_DIR" am --3way --keep-cr "$PATCHES"/*.patch

# The workspace manifests differ, so patches only cover the mirrored crates.
# Register the core and its source-hash dependency, including worktrees
# that already have the core from an earlier sync.
if ! grep -q '^hmac-sha256 =' "$SYNC_DIR/Cargo.toml"; then
  hash_dep="$(grep '^hmac-sha256 =' "$ROOT/Cargo.toml")"
  awk -v dep="$hash_dep" '{ print } /^\[workspace.dependencies\]$/ { print dep }' \
    "$SYNC_DIR/Cargo.toml" > "$PATCHES/Cargo.toml"
  cp "$PATCHES/Cargo.toml" "$SYNC_DIR/Cargo.toml"
fi
if [ -f "$SYNC_DIR/crates/react_compiler_core/Cargo.toml" ] &&
  ! grep -q '^react_compiler_core =' "$SYNC_DIR/Cargo.toml"; then
  awk '/^oxc_react_compiler =/ {
    dep = $0
    sub(/ *#.*/, "", dep)
    gsub(/oxc_react_compiler/, "react_compiler_core", dep)
    print dep
  } { print }' "$SYNC_DIR/Cargo.toml" > "$PATCHES/Cargo.toml"
  cp "$PATCHES/Cargo.toml" "$SYNC_DIR/Cargo.toml"
fi
if ! grep -q '^react_compiler_test_support =' "$SYNC_DIR/Cargo.toml"; then
  test_dep="$(grep '^react_compiler_test_support =' "$ROOT/Cargo.toml")"
  awk -v dep="$test_dep" '/^react_compiler_core =/ { print dep } { print }' \
    "$SYNC_DIR/Cargo.toml" > "$PATCHES/Cargo.toml"
  cp "$PATCHES/Cargo.toml" "$SYNC_DIR/Cargo.toml"
fi
if ! git -C "$SYNC_DIR" diff --quiet -- Cargo.toml; then
  (cd "$SYNC_DIR" && cargo tree -p oxc_react_compiler --depth 0)
  git -C "$SYNC_DIR" commit --quiet -m "chore: register React compiler workspace dependencies" -- Cargo.toml Cargo.lock
fi

cat <<MSG

Applied $n commit(s) to $SYNC_DIR on branch $BRANCH.
Next: build and test in oxc, then push and open a PR titled

  chore(react_compiler): $TO_OXC_MARKER$HEAD_SHA
MSG
