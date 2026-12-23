#!/usr/bin/env -S just --justfile

set windows-shell := ["powershell"]
set shell := ["bash", "-cu"]

_default:
  @just --list -u

init:
  cargo binstall watchexec-cli cargo-insta -y
  pnpm install

ready:
  git diff --exit-code --quiet
  just fmt
  just check
  just test
  just lint
  git status

fmt:
  cargo fmt --all
  pnpm run fmt

check:
  cargo check --workspace --all-targets --all-features --locked

test:
  cargo test --workspace --all-features
  cargo test --locked -p oxc_react_compiler -p compiler-frontends perf_enter_ssa_cfg_many_sequential_blocks_fixture -- --ignored
  cargo run --locked -p compiler-frontends --bin numbers
  cargo run --locked -p compiler-frontends --bin hir
  cargo run --locked -p compiler-frontends --bin codegen
  cargo run --locked -p compiler-frontends --bin configured
  cargo run --locked -p compiler-frontends --example host

lint:
  cargo clippy --workspace --all-targets --all-features -- --deny warnings

# Runtime conformance: compare original and compiled fixture behavior.
sprout *args:
  node tasks/sprout/src/runner.ts {{args}}

# Build and test the `oxc-transform-react` napi package.
napi:
  pnpm --filter oxc-transform-react build-test
  pnpm --filter oxc-transform-react test

# Import oxc commits that touched the core or OXC adapter (default: up to oxc main).
sync-from-oxc *rev:
  scripts/sync-from-oxc.sh {{rev}}

# Export this repo's core and OXC adapter commits onto a branch in the ../oxc-sync worktree.
sync-to-oxc *base:
  scripts/sync-to-oxc.sh {{base}}

# Build against the local ../oxc-sync worktree instead of the pinned git rev.
check-local-oxc:
  cargo --config .cargo/config.toml.example check --workspace --all-targets
