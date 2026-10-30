# Evidence — recorded request bodies from the live Codex runs

Four runs, captured by the proxy on 2026-10-30 against `codex-cli 0.165.0-alpha.1.2`.
Each run directory holds:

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

## What is deliberately not here

Codex's per-run `CODEX_HOME`, stdout of the mock, and the workspace scratch are omitted:
they are host scratch, not evidence. The recorded bodies contain the tester's prompt text
and the mock's canned acknowledgements only — no credentials, no provider traffic.
