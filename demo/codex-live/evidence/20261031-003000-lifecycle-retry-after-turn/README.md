# Lifecycle adapter — third round (retry after an intervening turn)

Run: `bun checks/lifecycle.ts` against `project/target/debug/acp-project` built from this
working tree (`cargo build --offline`), 2026-10-31.

`logs/lifecycle-checks.txt` is the verbatim output: **23 checks, exit 0**, ending
`-- lifecycle: all checks passed`.

This run adds three things to `20261030-235000-lifecycle-exposure-retry`:

1. **Retry after an intervening turn.** The script now sends a plain turn between the
   restore and a second identical restore. The cached lifecycle answer embeds the
   projection it produced, and that turn re-renders the projection, so the adapter drops
   the cache and the retry is planned again — and refused, because the block is already
   restored:

   ```
   PASS a retry after an intervening turn is planned again, not replayed
        ({"detail":"Ref { op: 0, index: 0, err: AlreadyRestored(BlockId(1)) }",
          "kind":"prepare_refused","turn":10,"type":"error"})
   ```

   A stale replay would have been byte-identical to the committed restore answer.

2. The back-to-back retry still replays (`PASS a retried lifecycle body replays the
   original answer`, `PASS … does not advance the commit (2 then 2)`), so the cache is
   narrowed, not removed.

3. The exposure checks are unchanged: the restore reply carries the material behind the
   summary (`PASS the exposed text is the material behind the summary ("first question\n
   first answer\nsecond question\nsecond answer")`, `PASS the exposed material names every
   covered message ([1,2,3,4])`), and a refold carries no material
   (`PASS only a restore carries material; a refold is not evidence of having shown
   anything`).

Discrimination: mutants `A1` (restore does not expose material) and `A2` (lifecycle retry
is carried out twice) each make this script fail; see `MUTATION-EVIDENCE.log`.
