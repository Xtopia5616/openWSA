#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Vendor the workspace's crates so it can be built without network access.
#
# The launcher depends on windows-sys only for the registry bindings. Vendoring it
# adds about 17 MB, so the vendored tree stays out of the repository: run this on a
# machine with network, then build with `cargo build --workspace --offline`.
set -euo pipefail

root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)
cd "$root"

[[ -f Cargo.toml ]] || { echo "run this from the OpenWSA repository" >&2; exit 1; }

rm -rf vendor
mkdir -p .cargo
cargo vendor vendor >.cargo/config.toml

count=$(find vendor -mindepth 1 -maxdepth 1 -type d | wc -l)
size=$(du -sh vendor | cut -f1)
printf 'Vendored %s crate(s), %s, into vendor/\n' "$count" "$size"
printf 'Wrote .cargo/config.toml; build offline with: cargo build --workspace --offline\n'
