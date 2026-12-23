# Shared settings for scripts/sync-*.sh. Sourced, not executed.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# Mirror shared tests with the compiler. SWC dependencies stay local.
# Each workspace has its own build and verification instructions.
PREFIXES=(crates/react_compiler_core crates/oxc_react_compiler crates/react_compiler_test_support
  ':(exclude)crates/oxc_react_compiler/AGENTS.md')
# Main oxc checkout; only used to own the sync worktree.
OXC_DIR="${OXC_DIR:-$ROOT/../oxc}"
# Dedicated oxc worktree for syncing, so the main oxc checkout is never touched.
SYNC_DIR="${OXC_SYNC_DIR:-$ROOT/../oxc-sync}"
OXC_REMOTE="${OXC_REMOTE:-origin}"
# Subject marker of the oxc commit that applies react-compiler changes.
TO_OXC_MARKER="sync from react-compiler@"
# Trailer added to react-compiler commits imported from oxc.
FROM_OXC_TRAILER="Oxc-Commit"

ensure_sync_worktree() {
  git -C "$OXC_DIR" fetch --quiet "$OXC_REMOTE" main
  if [ ! -e "$SYNC_DIR/.git" ]; then
    git -C "$OXC_DIR" worktree add --quiet --detach "$SYNC_DIR" "$OXC_REMOTE/main"
  fi
  if [ -n "$(git -C "$SYNC_DIR" status --porcelain)" ]; then
    echo "error: $SYNC_DIR has uncommitted changes" >&2
    exit 1
  fi
}

require_clean() {
  if [ -n "$(git -C "$ROOT" status --porcelain)" ]; then
    echo "error: react-compiler has uncommitted changes" >&2
    exit 1
  fi
}

# The OXC release commits change package manifests. The workspace dependency
# lives outside the mirrored paths, and the core may be new to this release.
align_compiler_versions() {
  local dir="$1" version manifest
  local manifests=(crates/react_compiler_core/Cargo.toml)
  if [ "$dir" = "$ROOT" ]; then
    manifests+=(crates/swc_react_compiler/Cargo.toml)
  fi
  version="$(sed -nE 's/^version = "([^"]+)".*/\1/p' "$dir/crates/oxc_react_compiler/Cargo.toml")"
  if [[ ! "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+([-+][a-zA-Z0-9.+-]+)?$ ]]; then
    echo "Cannot determine the OXC React Compiler version in $dir" >&2
    return 1
  fi
  for manifest in "${manifests[@]}"; do
    sed -E "s/^version = \"[^\"]+\"/version = \"$version\"/" "$dir/$manifest" > "$PATCHES/version.toml"
    cp "$PATCHES/version.toml" "$dir/$manifest"
  done
  sed -E "/^react_compiler_core = /s/version = \"[^\"]+\"/version = \"$version\"/" \
    "$dir/Cargo.toml" > "$PATCHES/version.toml"
  cp "$PATCHES/version.toml" "$dir/Cargo.toml"
}
