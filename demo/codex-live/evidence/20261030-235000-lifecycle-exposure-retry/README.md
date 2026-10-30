# Lifecycle: exposure and retry through the real adapter (2026-10-30)

`checks/lifecycle.ts` drives the real `acp-project` binary over its NDJSON
surface — no proxy, no stub — and now pins the two host-side obligations the
review of `366c7fe` named:

1. **A restore exposes the material it claims to have shown.** The reply carries
   `exposed {block, tier, lines, covers, text}` resolved from
   `retrieval::block(kernel, history, block, Depth::OneTierUp)` *before* the
   kernel accepts the restore, so `restored = true` is never recorded for text
   nobody saw. A refold carries no `exposed`: summarising again is not evidence
   of having shown the source.
2. **A retried lifecycle body is answered, not applied twice.** The identical
   restore request is sent twice back to back; the second reply is byte-identical
   and `stats.commit_rev` does not move (2 then 2).

Sequence: six turns; a caller-supplied fold of the first four messages → block
`b1`; `restore`; the same `restore` again (retry); `refold` with a higher tier;
`unfold`; `restore` and `refold` on the retired block → refused
(`block 1 is not live in this epoch`), never resurrected.

`logs/lifecycle-checks.txt` is the recorded stdout — 22 checks, all PASS, exit 0:

```
cargo build --offline            # in project/
bun checks/lifecycle.ts          # in demo/codex-live/
```

Not covered here: the adapter still has no retrieval *request* type. Exposure is
the host surfacing material inline as part of a restore; a model that asks to
expand a summary on demand is still a library concern (`retrieval::at_slot`),
exercised by the library tests and `src/bin/acp-lifecycle-demo.rs`.
