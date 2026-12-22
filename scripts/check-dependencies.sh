#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# © James Ross Ω FLYING•ROBOTS <https://github.com/flyingrobots>
#
# Checks the licenses, advisories, yanked versions and sources of every
# dependency in this repository's three lockfiles, against `deny.toml`.
#
# The `Dependency checks` job in `.github/workflows/ci.yml` runs this with the
# cargo-deny version that job pins. The two Echo-backed crates need the
# sibling Echo checkout, `../echo-warp-drive`. Without one, `cargo deny check`
# in the repository root checks the workspace alone.
#
# Not checked: `crates/warp-drive-g0-spike`, which has no lockfile. Its two
# dependencies are Echo crates that `crates/warp-drive-echo-backend` also has.
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."

if [[ ! -d ../echo-warp-drive ]]; then
  printf 'check-dependencies: no sibling Echo checkout at ../echo-warp-drive\n' >&2
  exit 1
fi

cargo deny --version

# Every lockfile is checked before the script fails, so that one run reports
# all there is to fix.
failed=0
for manifest in \
  Cargo.toml \
  crates/warp-drive-echo-backend/Cargo.toml \
  crates/warp-drive-fuse-echo/Cargo.toml; do
  printf '\ncheck-dependencies: %s\n' "$manifest"
  if ! cargo deny --locked --config deny.toml --manifest-path "$manifest" check; then
    printf 'check-dependencies: FAILED %s\n' "$manifest" >&2
    failed=1
  fi
done
exit "$failed"
