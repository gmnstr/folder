# Live Codex demonstration

A real `codex exec` session whose model-visible conversation is produced by the kernel in
this repository. Codex runs unmodified (vendor build `codex-cli 0.165.0-alpha.1.2`,
`wire_api = "responses"`); nothing in Codex is patched, and the vendor ACP hook
(`[acp] enabled`) is switched **off** — the projection here comes from `acp_txn`, not from
the TypeScript kernel.

This is an integration demonstration, not part of the kernel crate and not a supported
product. The kernel stays a library; everything below is a shim around it.

## The three processes

```
codex exec ──POST /v1/responses──▶ proxy (Bun) ──NDJSON──▶ acp-project (Rust, acp_txn)
                                      │                          │
                                      └──── projected body ──────┘
                                      │
                                      ▼
                                  mock (Bun SSE)      ← stands in for a model
```

| Path | What it is |
|---|---|
| `project/` | Rust NDJSON service. Holds `History` + `Host` in memory across turns, so reference binding is genuinely cross-turn, not re-derived per request. |
| `proxy/` | Rewrites the `input` array of each request to the projection, records before/after/meta, forwards to the upstream, streams the answer back untouched. |
| `mock/` | A local Responses-API server emitting valid SSE. It produces canned acknowledgements: this demonstrates the *projection*, not model behaviour. |
| `run.sh` | Starts the stack, runs five turns in one session, collects evidence, and exits nonzero if any turn, the retry check or the scenario assertions failed. Scenarios: `folds` (default), `tool-fold`, `tool-split`, `tool`. |
| `retry-check.sh` | Re-POSTs an identical body to prove the fold decision is content-deterministic. Self-locating: it drives `$ROOT/bin/acp-project` (where `run.sh` installs it, defeat with `ACP_PROJECT_BIN`) and exits nonzero when an assertion fails. |
| `checks/` | The assertions, in Bun. `verify.ts` answers one question per subcommand — `retry` and `scenario <runDir> <scenario>`; `fake-project.sh` is a scripted NDJSON kernel; `negative.ts` drives the real proxy and mock against it to separate the three failure classes. |
| `NOTES.md` | What the machinery actually needed, protocol facts, and the limits. |
| `RUNLOG.md` | The commands as they were run, failures included. |
| `evidence/` | Recorded request bodies and logs from four runs; see `evidence/README.md`. |

## Three verdicts, one header

Every `/v1/responses` rewrite says what happened in `x-acp-projection`: `ok:<blocks>:<len>`
means the projection was applied, `warned:fold_refused:<blocks>:<len>` means the kernel
refused the fold and the projection it still stands behind was forwarded anyway, and
`failed:<kind>` / `mismatch:alignment` mean the kernel produced nothing usable. The last
two fail closed with a 502: once a projection may be committed, forwarding the caller's
raw log would hand the model a conversation the kernel has already replaced, so the only
labelled passthrough left is a service failure on a first request that carries no fold.

## What the recorded runs show

- **The fold is real and the kernel owns it.** Turn 2 of `20261030-130542-folds` sends four
  items and forwards two (543 → 179 characters), replacing the folded span with
  `[Compressed conversation section]…`, block `b1`, every surviving reference still
  validating (4/4). The folded text (`purple-lantern-77`) is present in the received body
  and absent from every forwarded body.
- **It persists across turns.** Turns 3–5 append only; the block stays and grows.
- **Refusals are the kernel's, not the shim's.** Turn 4 asks for an overlapping second fold;
  the kernel answers `OverlapsCommitted { at: MsgId(1), block: BlockId(1) }`, accepted state
  is untouched, and the proxy keeps forwarding the committed projection rather than falling
  back to the raw log.
- **Structural boundaries hold on the wire.** `20261030-130525-tool-fold` folds text while
  carrying a `function_call`/`function_call_output` pair through byte-identically;
  `20261030-130534-tool-split` asks to cut a pair in half and is refused with
  `BoundarySplitsGroup`.
- **Retries are safe.** Same body in, same projection out, history unchanged.
- **A real model answered.** `20261030-174133-folds` runs the same five turns against
  `openai/gpt-4o-mini` (OpenRouter's Responses API) instead of the mock, with `REAL_MODEL` set:
  same 5 requests, same verdicts (`ok, ok, ok, warned:fold_refused, ok`), 19/19 assertions, and
  turn 1's assistant text is the model's own — *"Got it! I've noted the phrase
  \"purple-lantern-77.\" What would you like to do next?"* The proxy's `authorization` is
  replaced by `PROXY_UPSTREAM_KEY` on the way out and never recorded.

## What it does not show

- **No model reasoning and no tiers.** The summary text is caller-supplied; there is no
  compression policy, no nudge, no tier promotion. That is deliberate: this exercises the
  transactional projection, not ACP's policy layer. A real model does answer in the
  `REAL_MODEL` run above, but it is not the model that decides what to fold.
- **Modest whole-body savings (~1.7 %).** Codex re-sends a ~20 KB `developer` preamble each
  turn, and that preamble is outside the kernel's conversation. Over the span the kernel
  owns, the same fold is 543 → 179 characters (67 %).
- **No durable journal behind the service.** The process holds state in RAM; a restart
  rebuilds from the conversation Codex sends. Journal recovery exists in the crate and is
  covered by tests, but it is not wired into this shim.
- **Grouping is host-declared and adjacency-based.** Codex always sends call/output pairs
  adjacent, so the shim pairs them that way; a non-adjacent pair would stay ungrouped and
  be foldable separately. Hosting owns grouping, so this is a shim limit, not a kernel one.
- **Untested item kinds:** `reasoning`, `custom_tool_call`, images, multi-session.

## Running it

Prerequisites on the machine that runs Codex: a `codex` binary from the `0.165.0-alpha.1.x`
line (Responses API only), `bun`, `cargo`, `curl`, and network permission for
`127.0.0.1`.

```sh
cd demo/codex-live
SCENARIO=folds ./run.sh          # five turns, one fold, two refusals
SCENARIO=tool-fold ./run.sh      # fold that carries a tool pair through intact
SCENARIO=tool-split ./run.sh     # fold that would split a pair — refused
CODEX_BIN=/path/to/codex ./run.sh
REAL_MODEL=openai/gpt-4o-mini ./run.sh   # same traffic, a real Responses-API model
bun checks/negative.ts            # the failure taxonomy, against the real proxy
```

`REAL_MODEL` replaces the mock as the proxy's upstream; `REAL_UPSTREAM` (default
`https://openrouter.ai/api`) and `REAL_UPSTREAM_KEY` (default `$OPENROUTER_API_KEY`) point it at
any Responses-API provider. The key is sent only to the upstream and never written to the
evidence — the run records the provider and model, not the credential. The defaults are
OpenRouter's only for convenience: for another provider set both `REAL_UPSTREAM` and
`REAL_UPSTREAM_KEY`, since the default key name is OpenRouter's.

`checks/negative.ts` needs neither codex nor cargo: it starts the real mock and the real
proxy against a scripted kernel, so it runs anywhere `bun` does. `PROXY_TS=<other proxy>`
points the same cases at a different proxy — useful for showing that they fail on an older
one.

Everything a run produces lands under `evidence/<timestamp>-<scenario>/`; nothing outside
that directory is touched. The run needs `ss` for port reclamation and kills its own stack
on exit.
