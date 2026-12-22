<!-- SPDX-License-Identifier: Apache-2.0 OR LicenseRef-MIND-UCAL-1.0 -->
<!-- © James Ross Ω FLYING•ROBOTS <https://github.com/flyingrobots> -->

# WARP DRIVE — Process

WARP DRIVE plans its work with [Taskalisk](https://github.com/flyingrobots/taskalisk). GitHub issues are the plan. This document says how work moves from an issue to `main`.

METHOD, the process this repository used until 2026-12-21, is retired. Its files are kept under [`docs/method/`](method/README.md) as an archive. Nothing there is a rule.

---

## Where the plan lives

- Every piece of planned work is a GitHub issue on this repository.
- An issue's first fenced `yaml` block is its `issue-dag/2` frontmatter. It says what kind of issue it is and which issues must close before it.
- A dependency exists only where one issue's `.blocked_by` names another. Labels, prose and GitHub's own issue relationships create none.
- No backlog, roadmap checklist or status ledger is checked in. [`docs/BEARING.md`](BEARING.md) is a signpost. It is not a tracker.

`taskalisk plan` compiles the issues into a dependency graph and names the work that is ready. An issue without frontmatter is listed there as unmodeled and is not part of the graph.

---

## Rules

- One task issue is one independently mergeable change. It merges through one pull request and leaves `main` working.
- An issue is in full template shape before work on it starts: outcome, scope, out of scope, prerequisites, safe intermediate state, and acceptance. An issue nobody is working on may carry frontmatter alone.
- Every write to an issue is shown to the maintainer first and applied only after approval. That covers a new issue, a body edit, a dependency edit, a comment, and a close.
- Tests come first. A change starts with a failing test or a failing acceptance assertion. Tests are the spec.
- CI is green before a merge.
- A merge is a merge commit. History is never rewritten and nothing is force-pushed.
- `CHANGELOG.md`, [`docs/BEARING.md`](BEARING.md) and every affected `docs/topics/<topic>/` page are updated in the pull request that changes the behavior. See [`docs/DOCUMENTATION_STANDARDS.md`](DOCUMENTATION_STANDARDS.md).
- A design record or a gate record is not edited after it is accepted. Behavior that drifts from one is recorded in a topic page.

---

## Gates

A gate is a milestone: an issue whose children are the tasks that reach it. A gate closes when its acceptance condition is demonstrably true, and not before.

A gate moves through these steps.

1. **Design.** `docs/design/<slug>.md` names the gate condition, the approach, the open questions and the acceptance criteria. The condition is exact and falsifiable.
2. **Tasks.** The gate's work is split into task issues, each one mergeable alone. Each task goes RED, then GREEN, through its own pull request.
3. **Acceptance run.** `cargo xtask acceptance --gate <gate>` exits 0 in the Linux runner and in CI. If it does not, the gate is not done.
4. **Gate record.** `docs/gates/GN.md` records the date, the commit, the runner, the full acceptance transcript, and the caveats: what was not tested and which platform limits apply.

---

## Branches

Name a branch with a short, readable slug of its work, such as `ci/echo-rlib-gates` or `docs/retire-method`. One branch carries one task.

`gate/gN` branches belonged to the old process, where one branch carried a whole gate. `gate/g4a` is kept for reference. Nothing new is built on it.

---

## Running Taskalisk

```bash
# Check every issue's frontmatter.
taskalisk doctor --repo flyingrobots/warp-drive --human

# Compile the plan and list the work that is ready.
taskalisk plan --repo . --human
```

Both commands only read from GitHub. Each run writes a receipt under `.parley/` in the directory it runs in. That directory is ignored by Git.

Run `taskalisk doctor` before reading a plan and after every approved issue write.
