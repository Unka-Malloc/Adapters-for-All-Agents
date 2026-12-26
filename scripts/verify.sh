#!/usr/bin/env bash
# Single-shot verification gate for the a4aa workspace: format, lint, test
# across the core crate and every a4aa-<agent> dialect crate.
set -euo pipefail
cd "$(dirname "$0")/.."

cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings

# The raw context/hook/statistics base is one-way: hook engines, context
# operators, analytics and orchestration crates may depend on a4aa surfaces,
# but this workspace never depends back on those sibling repositories.
dependency_tree="$(cargo tree --workspace --edges normal)"
forbidden_internal='(^|[[:space:]])((ahe|acop|metera|orditela)([-][[:alnum:]_]+)*|token-usage-detector)[[:space:]]'
if printf '%s\n' "$dependency_tree" | grep -Eq "$forbidden_internal"; then
    echo "error: internal sibling agent-platform dependency in cargo tree" >&2
    printf '%s\n' "$dependency_tree" | grep -E "$forbidden_internal" >&2
    exit 1
fi

cargo test --workspace --all-targets
