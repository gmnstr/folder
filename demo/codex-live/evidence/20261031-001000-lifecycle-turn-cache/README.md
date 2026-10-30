# Lifecycle: the turn cache after a transition (2026-10-31)

`checks/lifecycle.ts` drives the real `acp-project` binary over its NDJSON surface
— no proxy, no stub. This run adds the mirror case of the replay fix that the
third blind review named (its finding F-A):

1. **A committed lifecycle invalidates the turn replay cache.** A turn body is
   answered and cached; a lifecycle transition then rewrites the projection under
   it. The same turn body re-sent afterwards must be rendered again, not replayed
   from `Svc::last`. Without the fix the reply is the pre-transition picture: a
   summary over a block the kernel has since unfolded. With it the reply is six
   standing messages and no summary slot.
2. **Restore exposure reaches the leaves.** `expose()` now reads
   `retrieval::block(kernel, history, block, Depth::Full)`, so a parent that
   consumed a child exposes the child's messages rather than a line naming the
   child's summary. Block `b1` in this run has no children, so its exposure is
   identical under either depth — see residual §5.13 of
   `docs/kernel-v2-contract.md`.

Sequence: six turns; a caller-supplied fold of the first four messages → block
`b1`; `restore`; the same `restore` again (retry, answered from the record, commit
`2` then `2`); a turn; `restore` again (refused: `AlreadyRestored`); `refold` with a
higher tier; `unfold`; **the same turn body as before the transitions** (rendered
again, six messages, no summary slot); `restore` and `refold` on the retired block →
refused (`block 1 is not live in this epoch`), never resurrected.

`logs/lifecycle-checks.txt` is the recorded stdout — 26 checks, all PASS, exit 0:

```
cargo build --offline            # in project/
bun checks/lifecycle.ts          # in demo/codex-live/
```

The adapter obligation is discriminated by `mutants.sh` case
`A3-lifecycle-leaves-the-turn-cache-stale` (deleting the cache invalidation), which
fails `a turn after a lifecycle re-renders the retired block's messages` and
`a turn after a lifecycle is not replayed from the stale projection cache`.

Previous runs in this directory: `20261030-220000-lifecycle-adapter` (15 checks,
the transition surface) and `20261030-235000-lifecycle-exposure-retry` /
`20261031-003000-lifecycle-retry-after-turn` (22 and 23 checks, exposure and the
lifecycle replay cache).
