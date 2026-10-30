# Evidence — 2026-10-30 19:37:48, `folds`, real model

One real-model run: `REAL_MODEL=openai/gpt-4o-mini SCENARIO=folds bash run.sh`, in a
full-repo relocation (`/tmp/work/acp-mock`, because a lone `demo/` copy breaks the
cargo path dependency). Five requests, 19/19 assertions, verdicts
`ok, ok, ok, warned:fold_refused, ok`, `sandbox_mode = "read-only"`.

This is the run that shows the projection surviving a committed fold **against a
model that actually answers**, which the mock cannot demonstrate: the mock returns
`ack <word>` no matter what it is sent, so a dropped projection there costs
nothing observable.

## Which files show the post-fold continuation

The first two turns establish the block; turn 2 commits the caller's fold. The
turns after that are answered through the committed projection, not through the
raw log:

| file | what it shows |
| --- | --- |
| `logs/turn3.out` | turn after the fold committed: the model answered, so request 3 (`ok`) carried a usable projection |
| `logs/turn4-negative.out` | a second, overlapping fold was refused; the proxy forwarded the committed projection unchanged (`warned:fold_refused`) and the model still answered |
| `logs/turn5-after-refusal.out` | the turn after the refusal: still projected, still answered |
| `requests/003-before.json` / `003-after.json` | what Codex sent vs what went upstream: folded block `[1]` intact, `after` shorter |
| `requests/004-before.json` / `004-after.json` | the refused fold: `before` is longer and carries the folded text, `after` still carries the summary |
| `requests/005-before.json` / `005-after.json` | the continuation after the refusal |
| `logs/assertions.txt` | all 19 assertions, including "004-after still carries the committed summary" and "004-after is shorter than 004-before" |

The model's answers on those three turns were:

- turn 3: *"I need a bit more context to assist you effectively. Could you please
  provide details on what you would like to continue or any specific topic you
  want to discuss?"*
- turn 4 (fold refused): *"I still need more context to continue effectively.
  Please provide specific details or questions, and I'll do my best to assist
  you!"*
- turn 5 (after the refusal): *"I'm here to help with any questions or topics you
  have! Please let me know what you would like to discuss or any specific requests
  you might have."*

They are answered but they are vague, and that is the honest reading: turn 1 asked
the model to remember `purple-lantern-77`, and that phrase lives in the block the
fold removed — the summary says what was folded, not what it said. The point of
the run is that a *conversation* continues through the projection; not that a
folded detail comes back.

## The key was never recorded

Staged here: `control.json`, `requests/`, `logs/`, `retry/`. Deliberately **not**
staged: `codex-home/` (the rollout store, ~130 MB, and the one place a config
names the provider key) and `bin/` (built binaries). The upstream key reaches only
the proxy process, which attaches it to the outgoing request as a header (see
`forwardHeaders` in `proxy/proxy.ts`); it is not written to a record.

`bun checks/sanitize.ts` scans this directory — every file, every line — for the
API-key prefix, the credential scheme a header would use, that header's own name,
each of the three upstream-key variables, the provider's key-name setting (the
exact list is in `checks/sanitize.ts`), and for base64-shaped runs of 32+
characters. It reports zero findings here. It is a shape guard, not a proof: it
never compares against the live key, because reading the secret to look for it is
the mistake it exists to catch.

## Limits of this evidence

- It is a copy. Anything the copy dropped is not recoverable from here — the
  rollout store that would show exactly what Codex did with the model's output is
  not staged.
- The provider is whichever `openai/gpt-4o-mini` serves on the day of the run, so
  the answers are not reproducible; the request/response shapes and the assertion
  set are.
- `logs/` carries the model's answers and the harness's own output, not a full
  transcript of codex's internal state.
