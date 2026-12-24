# Lifecycle through the real adapter (2026-10-30)

`checks/lifecycle.ts` drives the real `acp-project` binary over its NDJSON
surface — no proxy, no stub — through the reversible transitions a host issues
when a model asks about something it already saw:

1. six turns (the caller's Responses-API input, cumulative as Codex sends it);
2. a caller-supplied fold of the first four messages → block `b1`;
3. `restore` → block stays `Active`, committed;
4. `refold` with a new summary and a higher tier → same block id, projection
   renders the new summary;
5. `unfold` → all six messages stand again, block `Retired(Unfolded)`;
6. `restore` and `refold` on the retired block → refused
   (`block 1 is not live in this epoch`), never resurrected.

`logs/lifecycle-checks.txt` is the recorded stdout of that run (15 checks, all
PASS) against
the adapter built from tree `05ea6d0` on the build host (the test container), copied back and
run here with `PROJECT_BIN=/tmp/work/acp-project bun checks/lifecycle.ts`.

What this adds to the run evidence in this directory: those runs prove the
projection path (fold, continuation, refusals) under a live Codex; this one
proves the lifecycle path — restore, in-place refold, unfold, and the refusal of
a retired identity — through the same process boundary a host actually uses.

Not covered here: retrieval (`src/retrieval.rs`) is exercised by the library
tests and `src/bin/acp-lifecycle-demo.rs`, not by the adapter; the adapter has no
retrieval request type yet.
