#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# © James Ross Ω FLYING•ROBOTS <https://github.com/flyingrobots>
#
# G4a gate acceptance test (in-memory file aperture).
#
# Two writers, one file. One is admitted, one is obstructed, and each has a
# receipt. Verifies, on a mount started with --experimental-in-memory-writes:
#   - a save on a valid basis commits, and the next open reads it
#   - a save on a stale basis is obstructed, and the file is unchanged
#   - a clean handle proposes nothing
#   - a save to one file leaves a handle of another valid
#   - write() then close() with no fsync(), on a valid basis and a stale one
#   - what the receipt names, and what it marks unavailable
#   - the errno of every operation the mount refuses
# and that a mount started with --writable alone refuses to open for writing.
#
# The write-probe program holds the descriptors and reports each call's
# errno. This script starts a process only while no writer has anything
# staged, or where that cannot matter: the probe's descriptors are its own,
# and no child of this shell holds a copy of one.
#
# Linux-only. Usage: cargo xtask acceptance --gate g4a --runtime in-memory
set -euo pipefail

# shellcheck disable=SC1007 # intentional: temporarily unset CDPATH for this cd
SCRIPT_DIR=$(CDPATH= cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
# shellcheck source=scripts/acceptance-lib.sh
source "$SCRIPT_DIR/acceptance-lib.sh"

SAVING=$(mktemp -d "${TMPDIR:-/tmp}/warp-g4a-saving.XXXXXX")
REFUSING=$(mktemp -d "${TMPDIR:-/tmp}/warp-g4a-refusing.XXXXXX")

# ── Cleanup trap ──────────────────────────────────────────────────────────────

SAVING_PID=""
REFUSING_PID=""
# shellcheck disable=SC2329 # invoked by cleanup
end_mount() {
    local mount="$1" pid="$2"
    umount "$mount" 2>/dev/null || fusermount3 -u "$mount" 2>/dev/null || true
    if [ -n "$pid" ]; then
        kill "$pid" 2>/dev/null || true
        wait "$pid" 2>/dev/null || true
    fi
    # Only an empty directory goes, so a mount that would not end keeps its
    # files.
    rmdir "$mount" 2>/dev/null || true
}
# shellcheck disable=SC2329 # invoked by the trap
cleanup() {
    # The probe first: a descriptor it still holds keeps a mount busy.
    if [ -n "${PROBE_PID:-}" ]; then
        kill "$PROBE_PID" 2>/dev/null || true
        wait "$PROBE_PID" 2>/dev/null || true
    fi
    end_mount "$SAVING" "$SAVING_PID"
    end_mount "$REFUSING" "$REFUSING_PID"
}
trap cleanup EXIT INT TERM

# ── Mounts and probe ──────────────────────────────────────────────────────────

await_mount() {
    local mount="$1" pid="$2"
    for _ in $(seq 1 50); do
        if ! kill -0 "$pid" 2>/dev/null; then
            red "ERROR: warp-drive-fuse exited prematurely (pid $pid)"
            exit 1
        fi
        if [[ $(stat -f -c '%T' "$mount" 2>/dev/null) == *fuse* ]]; then
            echo "Mounted $mount (fuse pid $pid)."
            return 0
        fi
        sleep 0.1
    done
    red "ERROR: $mount did not become a FUSE filesystem within 5 s"
    exit 1
}

echo "=== WARP DRIVE G4a acceptance (in-memory file aperture) ==="
echo ""
echo "Starting: warp-drive-fuse --gate=g3 --experimental-in-memory-writes"
echo "  EXPERIMENTAL: every save is held in memory and is gone at the unmount."
warp-drive-fuse --gate=g3 --mount "$SAVING" --experimental-in-memory-writes &
SAVING_PID=$!
await_mount "$SAVING" "$SAVING_PID"
echo "Starting: warp-drive-fuse --gate=g3 --writable"
warp-drive-fuse --gate=g3 --mount "$REFUSING" --writable &
REFUSING_PID=$!
await_mount "$REFUSING" "$REFUSING_PID"

coproc PROBE { exec write-probe; }

# Has the probe obey one command, and leaves its answer in REPLY. It runs in
# this shell, not in a substitution, so that it starts no process.
probe() {
    printf '%s\n' "$*" >&"${PROBE[1]}"
    if ! IFS= read -r -t 10 REPLY <&"${PROBE[0]}"; then
        red "ERROR: the probe did not answer: $*"
        exit 1
    fi
}

# assert_probe EXPECTED LABEL COMMAND...
assert_probe() {
    local expected="$1" label="$2"
    shift 2
    probe "$@"
    assert_eq "$REPLY" "$expected" "$label [$*]"
}

# The receipt, the count of proposals, and a file as a new open reads it.
receipt()   { cat "$SAVING/.warp/intents/last"; }
proposals() { json_int_value "$(cat "$SAVING/.warp/stats")" proposal_count; }
digest_of() { json_hex_value "$1" "$2"; }

# The operation of a receipt, as aperture/session/number. Empty when it has
# another form.
operation_of() {
    echo "$1" | sed -nE 's|.*"operation_id":"([0-9a-f]{32}/[0-9]+/[0-9]+)".*|\1|p'
}

# assert_unavailable RECEIPT MEMBER REASON
assert_unavailable() {
    assert_contains "$1" "\"$2\":{\"unavailable\":\"$3\",\"because\":\"" \
        "the receipt marks $2 unavailable: $3"
}

README="$SAVING/README.md"
PACKAGE="$SAVING/package.json"

# ── A clean handle ────────────────────────────────────────────────────────────

echo ""
echo "── a clean handle proposes nothing ─────────────────────────────────────"
BEFORE=$(receipt)
assert_contains "$BEFORE" '"disposition":"None"' "before any save the receipt says nothing was proposed"
assert_probe ok "a writer opens the file"          open clean "$README"
assert_probe ok "fsync of a clean handle succeeds" fsync clean
assert_probe ok "close of a clean handle succeeds" close clean
assert_eq "$(receipt)" "$BEFORE" "the receipt is byte for byte what it was"
assert_eq "$(proposals)" 0 "no proposal was counted"

# ── Two writers, one file ─────────────────────────────────────────────────────

echo ""
echo "── two writers, one file ───────────────────────────────────────────────"
ORIGINAL=$(cat "$README")
assert_probe ok "the first writer opens the file"      open first "$README"
assert_probe ok "the second writer opens the file"     open second "$README"
assert_probe ok "a writer opens another file"          open other "$PACKAGE"
assert_probe ok "the first writer stages its bytes"    replace first the first writer was here
assert_probe ok "the second writer stages its bytes"   replace second the second writer was here
assert_probe "ok the first writer was here"  "the first writer reads its own bytes"  read first
assert_probe "ok the second writer was here" "the second writer reads its own bytes" read second
assert_eq "$(cat "$README")" "$ORIGINAL" "nobody else reads either before a save"

echo ""
echo "── a save on a valid basis commits ─────────────────────────────────────"
assert_probe ok "the first writer's fsync succeeds" fsync first
COMMITTED=$(receipt)
assert_eq "$(cat "$README")" "the first writer was here" "the next open reads the save"
assert_contains "$COMMITTED" '"disposition":"Committed","obstruction":null' "the receipt says Committed"
assert_nonzero_hex64 "$(digest_of "$COMMITTED" site_id)" "the receipt names the site"
assert_nonzero_hex64 "$(digest_of "$COMMITTED" previous_basis)" "the receipt names the basis it was saved on"
assert_nonzero_hex64 "$(digest_of "$COMMITTED" updated_basis)" "the receipt names the basis that replaced it"
assert_nonzero_hex64 "$(digest_of "$COMMITTED" result_digest)" "the receipt has the digest of the result"
assert_eq "$(digest_of "$COMMITTED" result_digest)" "$(digest_of "$COMMITTED" input_digest)" \
    "the result is what was proposed"
for MEMBER in reference submission commit state_root_before state_root_after tick; do
    assert_unavailable "$COMMITTED" "$MEMBER" NoRuntime
done
assert_contains "$COMMITTED" '"observed_at":{"clock":"host"' "the receipt marks its time as the host's"

echo ""
echo "── a save on a stale basis is obstructed ───────────────────────────────"
assert_probe ESTALE "the second writer's fsync is refused" fsync second
OBSTRUCTED=$(receipt)
assert_eq "$(cat "$README")" "the first writer was here" "the file is unchanged"
assert_contains "$OBSTRUCTED" '"disposition":"Obstructed","obstruction":"StaleBasis"' \
    "the receipt names the obstruction's kind"
assert_eq "$(digest_of "$OBSTRUCTED" previous_basis)" "$(digest_of "$COMMITTED" previous_basis)" \
    "both writers saved on one basis"
COMMITTED_ID=$(operation_of "$COMMITTED")
assert_eq "$(operation_of "$OBSTRUCTED")" "${COMMITTED_ID%/1}/2" \
    "the two saves are two operations"
for MEMBER in updated_basis settled_revision result_digest; do
    assert_unavailable "$OBSTRUCTED" "$MEMBER" Refused
done
assert_probe ESTALE "the refused writer cannot stage again" replace second once more
assert_probe "ok the second writer was here" "the refused writer still reads its own bytes" read second
assert_probe ESTALE "the refused writer's close is refused too" close second
assert_eq "$(proposals)" 2 "two saves were two proposals"

echo ""
echo "── a save to one file leaves another valid ─────────────────────────────"
assert_probe ok "a handle of another file stages"        replace other another file
assert_probe ok "and saves, though it was opened before" fsync other
assert_contains "$(receipt)" '"disposition":"Committed"' "the receipt says Committed"
assert_eq "$(cat "$PACKAGE")" "another file" "the next open reads that save"
assert_probe ok "it closes" close other

# ── close() without fsync() ───────────────────────────────────────────────────

echo ""
echo "── write() then close() with no fsync() ────────────────────────────────"
assert_probe ok "a third writer opens the file"        open third "$README"
assert_probe ok "the third writer stages its bytes"    replace third the third writer never synced
assert_probe ok "on a valid basis its close saves"     close third
assert_contains "$(receipt)" '"disposition":"Committed"' "the receipt says Committed"
assert_eq "$(cat "$README")" "the third writer never synced" "the next open reads the save"
assert_probe ok "the first writer, now stale, stages"  replace first too late
assert_probe ESTALE "on a stale basis its close is refused" close first
assert_contains "$(receipt)" '"disposition":"Obstructed","obstruction":"StaleBasis"' \
    "the receipt names the obstruction's kind"
assert_eq "$(cat "$README")" "the third writer never synced" "the file is unchanged"
assert_eq "$(proposals)" 5 "five saves were five proposals"

# ── Refused operations ────────────────────────────────────────────────────────

echo ""
echo "── operations the mount refuses ────────────────────────────────────────"
for MOUNT in "$SAVING" "$REFUSING"; do
    if [ "$MOUNT" = "$SAVING" ]; then WHICH=experimental; else WHICH=--writable; fi
    for CALL in create mkdir symlink; do
        assert_probe EOPNOTSUPP "$WHICH mount refuses $CALL" "do" "$CALL" "$MOUNT/new"
    done
    for CALL in unlink rename link chmod truncate; do
        assert_probe EOPNOTSUPP "$WHICH mount refuses $CALL" "do" "$CALL" "$MOUNT/README.md"
    done
    assert_probe EOPNOTSUPP "$WHICH mount refuses rmdir" "do" rmdir "$MOUNT/empty"
done
assert_probe EACCES "the receipt cannot be opened for writing" open last "$SAVING/.warp/intents/last"

echo ""
echo "── --writable alone saves nothing ──────────────────────────────────────"
assert_probe EROFS "an open for writing is refused" open refused "$REFUSING/README.md"
assert_eq "$(cat "$REFUSING/README.md")" "$ORIGINAL" "the file is unchanged"
assert_contains "$(cat "$REFUSING/.warp/intents/last")" '"disposition":"None"' "nothing was proposed there"

# ── Report ────────────────────────────────────────────────────────────────────

echo ""
echo "════════════════════════════════════════════"
TOTAL=$((PASS + FAIL))
if [ "$FAIL" -eq 0 ]; then
    green "G4a GATE PASSED (in-memory, experimental)  ($PASS / $TOTAL assertions)"
    exit 0
else
    red   "G4a GATE FAILED (in-memory, experimental)  ($FAIL failed, $PASS passed, $TOTAL total)"
    exit 1
fi
