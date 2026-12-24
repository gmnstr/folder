# Live Codex demonstration

A real `codex exec` session whose model-visible conversation is produced by the kernel in
this repository. Codex runs unmodified (vendor build `codex-cli 0.165.0-alpha.1.2`,
`wire_api = "responses"`); nothing in Codex is patched, and the vendor ACP hook
(`[acp] enabled`) is switched **off** — the projection here comes from `folder_core`, not from
the TypeScript kernel.

This is an integration demonstration, not part of the kernel crate and not a supported
product. The kernel stays a library; everything below is a shim around it.

## The three processes

```
codex exec ──POST /v1/responses──▶ proxy (Bun) ──NDJSON──▶ acp-project (Rust, folder_core)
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
| `checks/` | The assertions, in Bun. `verify.ts` answers one question per subcommand — `retry` and `scenario <runDir> <scenario>`; `fake-project.sh` is a scripted NDJSON kernel; `negative.ts` drives the real proxy and mock against it to separate the failure classes; `modes.ts` prints the Codex config `run.sh` would write and asserts what the sandbox is per mode; `sanitize.ts` walks staged evidence and fails on credential shapes; `lifecycle.ts` drives the real `acp-project` over NDJSON through restore, refold and unfold, and pins the three host-side obligations: a restore returns the material it exposed (`exposed {block, tier, lines, covers, text}` at full depth), a retried lifecycle body replays its answer without advancing the commit, a retry after an intervening turn is planned again rather than replayed from a stale lifecycle cache, and a turn re-sent after a lifecycle is rendered again rather than replayed from a stale turn cache. |
| `NOTES.md` | What the machinery actually needed, protocol facts, and the limits. |
| `RUNLOG.md` | The commands as they were run, failures included. |
| `evidence/` | Recorded request bodies and logs; see `evidence/README.md`. |

## Five header shapes, three of them failure-shaped

Every `/v1/responses` rewrite says what happened in `x-acp-projection`:

| header | meaning |
|---|---|
| `ok:<blocks>:<len>` | the projection was applied |
| `warned:fold_refused:<blocks>:<len>` | the kernel refused the fold; the projection it still stands behind was forwarded |
| `failed:<kind>` | the kernel produced nothing usable (a service failure, a dead transport) |
| `failed:unsupported_body` | the body was not JSON, or carried no `input[]`, so there was nothing to project |
| `mismatch:alignment` | the projection did not align with the conversation that was sent |

Once a projection may be committed, forwarding the caller's raw log would hand the model a
conversation the kernel has already replaced, so `mismatch:alignment` always fails closed
(502, nothing forwarded) and the two `failed:` families fail closed from that point on. What
can still pass through is narrow and loud: a `failed:<kind>` service failure, or a
`failed:unsupported_body`, on a request that arrives while no projection is committed — and
only in `PROXY_ON_ERROR=passthrough` mode (the default). Both answer 200 with the header set, a
meta record whose `path` is `"passthrough"`, and the raw body on disk; under `fail`, both are
refused with 502 and `path:"fail-closed"`. After a commit, the same two families answer 502 with
`path:"fail-closed"` and no upstream request at all.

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
  replaced by `PROXY_UPSTREAM_KEY` on the way out and never recorded. That run predates the
  read-only sandbox below.
- **A real model continued through the committed projection.**
  `evidence/20261030-193748-folds` repeats it after the sandbox restriction with
  `sandbox_mode = "read-only"`: turns 3, 4 and 5 — after the fold committed, through the
  refused fold, and after it — were each answered by the model, from the projected body
  rather than the raw log. Its answers there are vague ("I need a bit more context…"), which
  is the honest reading: the phrase it was asked to remember sits inside the folded block, and
  the fold replaces the text with a summary of what was folded. The evidence directory says
  which files show the continuation and that the key was never recorded.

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
- **The lifecycle replay cache is not an idempotency key.** It remembers exactly the
  immediately preceding lifecycle body and only when it committed; a body re-sent after
  any other request is planned afresh and judged by the kernel on its merits (a repeat
  restore fails `AlreadyRestored`, a repeat unfold fails on a retired block). A client
  that needs retries to survive interleaving must carry its own request identity. The
  kernel's own guarantee is narrower and does not depend on this cache at all: accepting
  the same `Proposal` twice yields `AcceptOutcome::Duplicate` and applies nothing.
- **Grouping is host-declared and adjacency-based.** Codex always sends call/output pairs
  adjacent, so the shim pairs them that way; a non-adjacent pair would stay ungrouped and
  be foldable separately. Hosting owns grouping, so this is a shim limit, not a kernel one.
- **Untested item kinds:** `reasoning`, `custom_tool_call`, images, multi-session.
- **The sandbox is a Codex setting, not a proxy guarantee.** In `REAL_MODEL` mode the run
  writes `read-only` and an uninherited environment, and that is what the evidence run ran
  under; but the proxy inspects conversations, not capabilities, so anything that does not go
  through `run.sh`'s generated config keeps whatever posture it was given.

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
bun checks/modes.ts               # the Codex sandbox, per mode, without codex or cargo
bun checks/sanitize.ts            # staged evidence carries no credential
PROJECT_BIN=<built acp-project> bun checks/lifecycle.ts   # restore/refold/unfold over NDJSON,
                                                          # exposure + retry-idempotence included
```

`REAL_MODEL` replaces the mock as the proxy's upstream; `REAL_UPSTREAM` (default
`https://openrouter.ai/api`) and `REAL_UPSTREAM_KEY` (default `$OPENROUTER_API_KEY`) point it at
any Responses-API provider. The key is sent only to the upstream and never written to the
evidence — the run records the provider and model, not the credential. The defaults are
OpenRouter's only for convenience: for another provider set both `REAL_UPSTREAM` and
`REAL_UPSTREAM_KEY`, since the default key name is OpenRouter's.

**In `REAL_MODEL` mode a real model decides what Codex does, so the sandbox is part of this
demo's posture.** The generated `codex-home/config.toml` then says `sandbox_mode = "read-only"`
and adds `[shell_environment_policy] inherit = "none"`: the model cannot write files, cannot
run a command that reaches the network, and a command it did run would inherit none of this
process's environment — which is where `REAL_UPSTREAM_KEY` / `OPENROUTER_API_KEY` live.
`approval_policy = "never"` stays in both modes: a non-interactive run cannot answer an
approval prompt, so the sandbox, not the prompt, is the boundary. Mock mode keeps
`danger-full-access` because the `tool`/`tool-fold`/`tool-split` scenarios execute a scripted
`exec_command` and the upstream is a fixture no model can influence. `ACP_PRINT_CODEX_CONFIG=1`
prints the config and exits before building anything, which is what `checks/modes.ts` asserts
on — run the same variable by hand to see the difference between modes.

`checks/negative.ts` needs neither codex nor cargo: it starts the real mock and the real
proxy against a scripted kernel, so it runs anywhere `bun` does. `PROXY_TS=<other proxy>`
points the same cases at a different proxy — useful for showing that they fail on an older
one. `bun checks/sanitize.ts` takes no arguments to scan every directory under `evidence/`, or
a list of directories to scan just those.

Everything a run produces lands under `evidence/<timestamp>-<scenario>/`; nothing outside
that directory is touched. The run needs `ss` for port reclamation and kills its own stack
on exit.
