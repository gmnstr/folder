# Evidence — recorded request bodies from the live Codex runs

Four runs, captured by the proxy on 2026-10-30 against `codex-cli 0.165.0-alpha.1.2`, plus three
post-split re-runs of the same scenarios (see "The regression re-runs"), one real-model run
("The real-model run") and one mock tool run made with the restricted tree ("The mock run made
with the restricted tree"). Each run directory holds:

| File | What it is |
|---|---|
| `control.json` | the caller-supplied fold rules for that run |
| `requests/NNN-before.json` | the request body Codex sent (as received) |
| `requests/NNN-after.json` | the body the proxy forwarded (the projection) |
| `requests/NNN-meta.json` | per-turn metadata: item counts, chars, block ids, ref validation, warnings |
| `logs/` | `acp-project.log`, `proxy.log`, `mock.log`, per-turn `codex` stdout/stderr, `exits.log` |
| `retry/` | re-POST determinism captures |

`requests/*-before.json` and `*-after.json` are **trimmed to the turns that matter** for
each run; every `*-meta.json` is kept, so the full per-turn trajectory is present without
committing ten near-identical 40 KB bodies per run. The bodies that remain are byte
exact — minified, not edited.

## The four runs

| Run | Scenario | What it shows |
|---|---|---|
| `20261030-130542-folds` | five turns, one fold then two refused folds | turn 2 shrinks 4→2 items (543→179 chars, block `b1`, 4/4 refs valid); turns 3–5 append only and keep the block; turn 4's overlapping fold is refused and the committed projection is still forwarded |
| `20261030-130525-tool-fold` | fold whose span stops before a `function_call`/`function_call_output` pair | the pair survives byte-identically, ids included, while earlier text is replaced by the summary |
| `20261030-130534-tool-split` | fold whose span ends *on* the `function_call` | refused: `BoundarySplitsGroup { at: MsgId(5), group: GroupId(1) }`; the forwarded body is byte-identical to the received one |
| `20261030-130052-tool` | no fold rule at all | the counter-example: every turn 100.0 %, `blocks: []` — passthrough cannot be cited as evidence of anything |

## The regression re-runs

`20261030-154700-folds`, `20261030-154846-tool-fold` and `20261030-154853-tool-split` repeat the
three scenarios against the service and proxy after the structural split (RUNLOG §9). Same
curation, same file names, unedited bodies.

Their **input** char counts are uniformly 42 higher than the recorded runs' (folds 543→585 on turn
2, tool-fold 906→948, tool-split 908→950) because Codex embeds its working directory in the
conversation and these runs were deployed under a 34-character path instead of `/tmp/acp-live`.
Every projection count, block id, ref count, refusal kind and turn-by-turn transition is identical;
`retry/` in each re-run directory is `retry-check.sh` run against the post-split service — it passes
the same six checks, and both of its output files are byte-identical to the pre-split service's.

`logs/retry.txt` is absent from these three directories on purpose: `run.sh` calls
`retry-check.sh`, which hardcodes `ROOT=/tmp/acp-live`, so inside a differently-pathed deployment
it reports `FAIL 4 responses (0)` because no binary exists at that path. The `retry/` files above
were produced by the same script with `ROOT` pointed at the deployed tree.

## The real-model run

`20261030-193748-folds` is the odd one out: `REAL_MODEL=openai/gpt-4o-mini` replaced the mock
with a real Responses-API provider, so the assistant text in its `logs/` is a model's, not a
fixture's. It is the run that shows the committed projection surviving against a model that
actually answers — turns 3, 4 and 5 (after the fold, through the refused fold, and after the
refusal) were each answered from the projected body. Codex ran under
`sandbox_mode = "read-only"` with `[shell_environment_policy] inherit = "none"`.

Its curation differs in one way: `requests/` is complete (all five turns, before/after/meta)
rather than trimmed to the turns that matter, because the post-fold bodies are the point of
the run. Its own `README.md` names the files that carry the continuation, quotes the model's
answers, and states that the upstream key was never recorded.

## The mock run made with the restricted tree

`20261030-194856-tool-fold` is the counterpart to the real-model run: mock mode, but the
working tree this change produces, so it shows the sandbox split did not disarm the scenarios
that need a tool call. Turn 2's `command_execution` item still executes
`/bin/bash -lc 'echo mock-tool-ok'` and gets `aggregated_output: "mock-tool-ok\n"`,
`exit_code: 0`; the fold applies at request 3 (`6 -> 5 items`, `blocks=[1]`), 13/13 assertions
pass, and all five turns exit 0. The config that run used is pinned without codex by
`checks/modes.ts`: mock mode stays `danger-full-access` with no `[shell_environment_policy]`,
real mode is `read-only` with `inherit = "none"`.

## What is deliberately not here

Codex's per-run `CODEX_HOME`, the built binaries, stdout of the mock, and the workspace scratch
are omitted: they are host scratch, not evidence. The mock runs' recorded bodies contain the
tester's prompt text and the mock's canned acknowledgements only — no credentials, no provider
traffic; the real-model run's bodies carry the same conversation through a provider, and its key
went to the proxy process only.

`bun checks/sanitize.ts` is the standing guard on that claim: it walks every directory here and
fails on the API-key prefix, a credential scheme, an authorization header, the three
upstream-key variables, `env_key`, and base64-shaped runs of 32+ characters. It also fails a run
directory that contains anything besides `control.json`, `logs/`, `requests/`, `retry/` and a
`README.md` — a stray `codex-home/` is exactly what must not appear. It is a shape guard rather
than a proof: it never compares against the live key.
