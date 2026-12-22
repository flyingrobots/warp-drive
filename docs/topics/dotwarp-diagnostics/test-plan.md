<!-- SPDX-License-Identifier: Apache-2.0 OR LicenseRef-MIND-UCAL-1.0 -->
<!-- © James Ross Ω FLYING•ROBOTS <https://github.com/flyingrobots> -->

# Test plan: `.warp/` diagnostics surface

Companion to [`README.md`](README.md). Requirement IDs are stable within
this file; do not renumber on edit, append instead.

| ID | Behavior | Oracle | Evidence | Status |
| --- | --- | --- | --- | --- |
| DIAG-01 | Reading `/.warp/stats` does not increment `read_count` | `scripts/acceptance-g3.sh` / `acceptance-g3-echo.sh`: two consecutive reads, `read_count` unchanged | Acceptance script | Implemented |
| DIAG-02 | `/.warp/stats` size and byte content stay in sync across separate opens (`FOPEN_DIRECT_IO`) | Acceptance script: second open's `open_count` strictly increases | Acceptance script | Implemented |
| DIAG-03 | `lookup_count` increases by at least *n* after *n* distinct guaranteed-missing lookups | Acceptance script: 8-probe bulk delta assertion | Acceptance script | Implemented |
| DIAG-04 | `getattr_count` increases by at least *n* after *n* forced attribute refreshes | Acceptance script: `stat --cached=never` × 8, bulk delta assertion | Acceptance script | Implemented |
| DIAG-05 | `read_count`, `readdir_count`, `readlink_count` each increase on the first real operation of their kind | Acceptance script: first `cat`/`ls`/`readlink` after mount | Acceptance script | Implemented |
| DIAG-06 | `runtime_observe_count` is exactly `0` for `in-memory`, exactly `2` for `echo-rlib` G3 | Acceptance script: exact numeric `assert_eq` | Acceptance script | Implemented |
| DIAG-07 | `runtime_observe_error_count` is exactly `0` in any observable (successfully mounted) run | Acceptance script: exact numeric `assert_eq` | Acceptance script | Implemented |
| DIAG-08 | `/.warp/stats` reported size (`stat`) matches bytes actually read (not `st_size`-optimized) | Acceptance script: `fresh_stat_size` vs. a piped (non-optimizable) read | Acceptance script | Implemented |
| DIAG-09 | `.warp/stats`/`.warp/runtime` snapshot JSON has constant byte length across counter magnitudes (0, 9, 10, `u64::MAX`) | Unit test | `crates/warp-drive-fuse/src/stats.rs::snapshot_byte_length_is_stable_across_decimal_boundaries` | Implemented |
| DIAG-10 | `MountStats` snapshot contains all 11 required keys with correct labels | Unit test | `crates/warp-drive-fuse/src/stats.rs::snapshot_has_the_eleven_g3_keys_and_one_for_each_write_call` (named `snapshot_has_all_eleven_keys` before #38), `fresh_snapshot_is_all_zero_with_correct_labels` | Implemented |
| DIAG-11 | `open_reply_flags` grants `FOPEN_DIRECT_IO` only for the live-stats inode | Unit test | `crates/warp-drive-fuse/src/adapter.rs::open_reply_flags_grants_direct_io_only_for_live_stats` | Implemented |
| DIAG-12 | `.warp/coordinate`, `.warp/runtime`, `.warp/stats` agree on `"gate"` for the active mount; `/echo/head.json`'s own `"gate"` is untouched payload provenance | Acceptance script: explicit four-way assertion in `acceptance-g3-echo.sh` | Acceptance script | Implemented |
| DIAG-13 | `runtime_observe_count`/`_error_count` reflect only mount-startup observations, no live post-mount refresh | — | — | Gap. No live refresh exists; nothing to test yet. Tracked informally in `docs/method/backlog/cool-ideas/` (historical location — new tracking should be a GitHub issue). |
| DIAG-14 | `/.warp/stats` reads within one `open()` are mutually coherent (per-open snapshot, not per-read) | — | — | Gap, by design (see README "Known gaps"). Not required by any current gate. |
| DIAG-15 | A guessed `WARP_STATS_INO` value only yields live content if the fixture tree actually backs it with a `RegularFile` node — the "right inode, wrong kind" branch specifically | Unit test | `crates/warp-drive-fuse/src/adapter.rs::a_live_file_needs_both_its_inode_and_the_regular_file_kind` | Implemented (2026-07-22, closed issue #19 — previously untested; see [`fuse-method-surface`](../fuse-method-surface/README.md) FUSEM-03 for the full picture) |
| DIAG-16 | `/.warp/stats` has one counter for each of the seventeen write-adjacent calls, after the eight G3 counters and with the same 20-character width. A call bumps only its own counter, and the document's length does not change when one is counted | Unit tests, and a real mount that reads the counter after each call | `crates/warp-drive-fuse/src/stats.rs::exact_snapshot_string_for_fresh_g1_in_memory`, `a_write_call_bumps_only_its_own_counter`, `the_seventeen_write_calls_have_seventeen_different_keys`, `snapshot_byte_length_is_stable_when_a_write_call_is_counted`. `crates/warp-drive-fuse/tests/write_refusals.rs`, whose tests each read their call's counter through the mount: see [`fuse-method-surface`](../fuse-method-surface/test-plan.md) FUSEM-10 to FUSEM-13 | Implemented (CI) |
| DIAG-17 | Adding counters leaves `schema_version` at `1` and the G3 keys where a G3 reader finds them | `scripts/acceptance-g3.sh`, unmodified: it parses the G3 keys by name and asserts `schema_version` is `1` | Acceptance script, 44 / 44 after #38 | Implemented |
| DIAG-18 | After a committed save the receipt has the operation, the site, both digests and both bases, and the next save's basis is the one it named. Every runtime identifier and the tick are present and unavailable with a reason, because the in-memory aperture has no runtime | Real mount | `crates/warp-drive-fuse/tests/saving.rs`: `a_committed_save_is_receipted_with_what_the_aperture_answered` | Implemented (CI) |
| DIAG-19 | After a refused save the receipt names the obstruction, and not the errno | Real mount | `saving.rs`: `a_refused_save_is_receipted_with_the_obstruction` | Implemented (CI) |
| DIAG-20 | A handle that staged nothing leaves the receipt byte for byte as it was, before the first proposal and after one | Real mount | `saving.rs`: `a_clean_handle_leaves_the_receipt_as_it_was` | Implemented (CI) |
| DIAG-21 | One open of the receipt reads the second save's receipt after a save, and `stat` gives its length | Real mount | `saving.rs`: `an_open_receipt_is_read_afresh_after_a_save` | Implemented (CI) |
| DIAG-22 | A mount that saves nothing has the file, which says so. It cannot be opened for writing | Real mount | `crates/warp-drive-fuse/tests/write_refusals.rs`: `a_mount_that_saves_nothing_has_an_empty_receipt`, `opening_a_diagnostic_file_for_writing_is_refused_for_an_ordinary_user_and_for_root` | Implemented (CI) |
| DIAG-23 | Each of the contract's six obstructions has a name of its own in the receipt | Unit test | `crates/warp-drive-fuse/src/receipt.rs`: `every_obstruction_has_a_name_of_its_own` | Implemented (CI) |
| DIAG-24 | An infrastructure failure and an indeterminate settlement have different receipts, and each says whether the save may have landed. Only a first submission that was never sent is `NotSaved` | Unit test | `receipt.rs`: `a_proposal_with_no_decision_says_what_failed_and_whether_the_save_may_have_landed` | Implemented (CI) |
| DIAG-25 | A lost answer is `Unknown` until its retry is decided, under one operation ID. A retry that is obstructed leaves it `Unknown`, with the obstruction named as the retry's | Session tests over a scripted aperture, which a mounted process cannot arrange | `crates/warp-drive-fuse/src/staging_save_tests.rs`: `a_lost_answer_is_receipted_as_unknown_until_its_retry_is_decided`, `an_obstructed_retry_is_not_receipted_as_a_refusal` | Implemented (CI) |
| DIAG-26 | `operation_id`, `tick` and `observed_at` are separate, the time is marked as the host's, and a receipt without one is whole. The whole document is compared, so no member can change unnoticed | Unit test with a clock the test controls | `receipt.rs`: `a_receipt_reports_every_field_the_runtime_supplied`, `the_hosts_time_is_kept_apart_and_may_be_missing` | Implemented (CI) |

## Coverage note

DIAG-01 through DIAG-12 are proven by the same acceptance scripts and unit
tests the G3 gate itself uses — this test plan doesn't introduce new
executable evidence, it indexes evidence that already exists so a reader
doesn't have to reconstruct the mapping from the gate record or the source
tree by hand. DIAG-13/14 are honestly marked as gaps rather than silently
omitted. DIAG-15 was added alongside the 2026-07-22 backlog crunch (see
the new [`fuse-method-surface`](../fuse-method-surface/README.md) topic
for the broader FUSE-method context this one detail sits inside).
