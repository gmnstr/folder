# acp-live — a real Codex CLI session whose model-visible conversation is produced by the Rust ACP kernel

Working end-to-end demo, all three processes on CT 104 (`<proxmox-host>`, container 104),
nothing outside `/tmp/acp-live` touched, no real provider credentials anywhere.

```
codex exec (vendor 0.165.0-alpha.1.2)
   │  POST /v1/responses  { model, tools, input[ … ] }
   ▼
proxy:18001  (Bun)  ── splits input into policy (developer/system) + conversation
   │                     │
   │                     └─ NDJSON ─► acp-project (Rust, folder_core) ─┐
   │                          ◄── projection + stats               │  History + Host
   │  rewritten input = policy items in place + projected convo    │  (one process, whole run)
   ▼
mock:18002  (Bun)  ── valid Responses SSE, "ack N"
```

## Files / size

| file | LOC | what it is |
|---|---|---|
| `project/src/main.rs` | 548 | `acp-project`: long-lived NDJSON service over the kernel (`Host` + `History` in memory across turns) |
| `proxy/proxy.ts` | 540 | Bun HTTP shim on `POST /v1/responses`; owns the item mapping, the caller's fold rules and the verdict taxonomy |
| `mock/mock.ts` | 141 | Bun SSE upstream; answers per request ordinal, optional tool call |
| `run.sh` | 310 | builds, boots the stack, runs five `codex exec` turns, asserts the scenario, exits nonzero on any failure |
| `retry-check.sh` | 41 | retry determinism, without codex or the proxy; self-locating, exits on the assertion result |
| `checks/verify.ts` | 233 | the assertions themselves: `retry <dir>` and `scenario <runDir> <scenario>` |
| `checks/negative.ts` | 563 | the failure taxonomy, real proxy + real mock against a scripted kernel |
| `checks/modes.ts` | 106 | the Codex config `run.sh` writes, printed per mode and asserted without codex or cargo |
| `checks/sanitize.ts` | 145 | staged evidence, walked and failed on credential shapes |
| `checks/fake-project.sh` | 27 | that scripted NDJSON kernel, one step file per request |

**2654 LOC total**, of which ~40 % is comments and evidence plumbing. The line counts grew when
each of the two big functions was split into named steps of one job each — `main.rs` now reads
`turn_inner` (receive → reconcile → plan → project → answer) over `reconcile`, `check_prefix`,
`append_remainder`, `fold_from_request`, `render_projected` and `apply_fold`/`record_fold`, and
`proxy.ts` reads `fetch` → `handleResponses` over `matchFold`, `projectTurn`, `alignmentReason`
/`alignIds`, `rebuildItems`, `spliceProjection` and `finishProjection`, with the three failure
paths in `failProjection`, `mismatchProjection` and `unsupportedBody`. No behaviour changed; the
re-run numbers below are the pre-split ones, and the counts that moved since are the ones this
change touched. The kernel itself is
consumed as a path dependency (`vendor/acp-kernel`, a copy of `folder` @ `e09f53d`) and was
not modified.

## Run

```bash
# local edit → push → run (CT 104 cannot dial back to this container)
tar czf /tmp/work/acp-live.tgz --exclude=acp-live/project/target --exclude=acp-live/bin \
  --exclude=acp-live/evidence --exclude='acp-live/smoke*' -C /tmp/work acp-live
scp -i <key> /tmp/work/acp-live.tgz root@<proxmox-host>:/tmp/acp-live.tgz
ssh -i <key> root@<proxmox-host> 'pct push 104 /tmp/acp-live.tgz /tmp/acp-live.tgz && \
  pct exec 104 -- bash -lc "cd /tmp && tar xzf acp-live.tgz && chmod +x acp-live/*.sh"'
ssh -i <key> root@<proxmox-host> 'pct exec 104 -- bash /tmp/acp-live/run.sh'          # folds scenario
ssh -i <key> root@<proxmox-host> 'pct exec 104 -- env SCENARIO=tool-fold  bash /tmp/acp-live/run.sh'  # fold + tool pair
ssh -i <key> root@<proxmox-host> 'pct exec 104 -- env SCENARIO=tool-split bash /tmp/acp-live/run.sh'  # refused pair-splitting fold
ssh -i <key> root@<proxmox-host> 'pct exec 104 -- env SCENARIO=tool       bash /tmp/acp-live/run.sh'  # no fold at all
```

Evidence lands in `/tmp/acp-live/evidence/<RUNID>-<scenario>/`:
`logs/` (per-turn stdout+stderr, `acp-project.log`, `proxy.log`, `mock.log`, `ports.txt`, `retry.txt`),
`requests/NNN-{before,after,meta}.json`, `mock-requests/NNN.json`.
Pulled back here: `evidence/20261030-130024-folds` (original fold run), `20261030-130525-tool-fold`,
`20261030-130534-tool-split`, `20261030-130542-folds` (fold scenario rerun after the grouping change),
and `20261030-130052-tool` (kept as the *no-fold* counter-example: it proves nothing about projection).

## Acceptance, with the numbers

Run `20261030-130024-folds` — five `codex exec` turns, all exit 0, agent text "ack one"…"ack five".
The kernel only ever sees **conversation** items; Codex's two `developer` messages (17.7 KB agent
preamble + 2.5 KB skills block) are carried outside the kernel, in place, on every request.

| turn | conv in → out | chars in → out | block | refs validated |
|---|---|---|---|---|
| 1 | 2 → 2 | 496 → 496 | — | 0/0 |
| 2 | 4 → 2 | 543 → **179** | [1] created, 3 sources | 4/4 |
| 3 | 6 → 4 | 571 → **207** | [1] | 4/4 |
| 4 (negative) | 8 → 6 | 637 → **273** | [1] | 4/4 |
| 5 | 10 → 8 | 688 → **324** | [1] | 4/4 |

- Turn 1 is unprojected (`001-after.json` is byte-identical to `001-before.json`).
- The `out` figures above are the kernel's own count (summary text as committed). The recorded
  after-bodies are exactly 34 characters larger, because the proxy prefixes each summary with
  `[compressed conversation section] ` (213/241/307/358 items-as-sent) — same fold, counted at two
  layers. Both are auditable in `requests/*-meta.json`.
- Turn 2 commits the one caller-supplied fold; turns 3–5 keep that block and only append.
- The folded span's text (`purple-lantern-77`, the whole `<environment_context>`) is present in
  `002-before.json` and absent from `002/003/004/005-after.json`, where the summary is present.
- Block ids recorded: `[1]`, created exactly once (`BLOCK CREATED blocks=[1] sources=3 (seqs 1..=3)`).
- `refs=4/4 valid` on every projected turn; no `ref_invalid`, no `history_diverged`, no
  `render_failed` lines. The only `ERROR` line in the whole log is the deliberate one in turn 4.
- Codex rendered an assistant message each turn and exited 0, i.e. the provider pipeline accepted
  the rewritten body without complaint.

**Honest note on the 98.3 % figure.** Measured over the *whole* request body the saving is ~1.7 %,
because 20 KB of that body is Codex's invariant developer preamble re-sent every turn. Over the
conversation the kernel actually owns it is 543 → 179 chars (67 %). Both numbers are in
`requests/*-meta.json` and in the independent verifier's table; the small one is the honest one.

### Negative run (same run, turn 4)

A second rule asks for a fold at conversation length 8 with `first_n: 2`, which touches the
committed block. The kernel refuses at prepare time:

```
turn 4: ERROR fold_refused: prepare refused: Range { op: 0, err: OverlapsCommitted { at: MsgId(1), block: BlockId(1) } }
```

Refused **by the kernel**, surfaced by the proxy, and the turn still completes: the proxy logs
`FOLD REFUSED by kernel (fold_refused): … — forwarding the CURRENT committed projection unchanged`,
returns the projection the kernel still stands behind (8 → 6 items, summary intact), and sets
`x-acp-projection: warned:fold_refused:1:6`. Turn 5 then shows block `[1]` and `refs=4/4` — the
rejection left the host untouched. Nothing was rolled back and nothing was silently degraded.

### Retry determinism (both runs)

`retry-check.sh` drives the service directly with `turn1, turn2(fold), turn2'(identical), turn3`:

```
PASS turn 2' (replayed body) is byte-identical to turn 2
PASS history length unchanged by the replay
PASS block 1 survives the replay ([1])
```

This exists because Codex **re-POSTs the identical body on any 5xx** (`stream_max_retries 5`,
`request_max_retries 4`). The fold decision is therefore a pure function of the request
(conversation length equality + a replay cache in the service), never of mutable bookkeeping.

### Tool loop, with the projection actually active (`20261030-130525-tool-fold`)

`MOCK_TOOL_TURN=2` makes the mock answer with a `function_call` for `exec_command`
(`{"cmd":"echo mock-tool-ok"}`). Codex executed it for real:

```
{"type":"item.started","item":{"type":"command_execution","command":"/bin/bash -lc 'echo mock-tool-ok'", …}}
{"type":"item.completed","item":{"type":"command_execution", … ,"aggregated_output":"mock-tool-ok\n","exit_code":0}}
{"type":"item.completed","item":{"type":"item_2","type":"agent_message","text":"ack three"}}
```

One `output_item.done` carrying a complete `function_call` was sufficient; no `arguments.delta`
frames were emitted.

The tool exchange is **one host-declared group**. A call and the output that answers it are
meaningless apart, so `acp-project` appends them as one `append_grouped` batch (`GroupId(1)`,
logged as `turn 3: GROUP items 4..=5 declared indivisible as group 1`), and the kernel then folds
them whole or not at all. This scenario fires the fold at conversation length 6 with `first_n: 2`,
i.e. the span stops **before** the pair:

| request | conv in → out | chars | block | refs |
|---|---|---|---|---|
| 3 (fold) | 6 → 5 | 906 → 586 | [1] created, 2 sources | 6/6 |
| 4 | 8 → 7 | 936 → 616 | [1] | 6/6 |
| 5 | 10 → 9 | 1001 → 681 | [1] | 6/6 |
| 6 | 12 → 11 | 1052 → 732 | [1] | 6/6 |

`requests/003-after.json` and `003-before.json`, filtered to the two tool items, are equal as JSON
objects, `id`s included:

```json
[{"type":"function_call","id":"msg_2","name":"exec_command","arguments":"{\"cmd\":\"echo mock-tool-ok\"}","call_id":"call_2"},
 {"type":"function_call_output","id":"fco_01a18cea-…","call_id":"call_2","output":"Chunk ID: 5f6d3b\n…\nOutput:\nmock-tool-ok\n"}]
```

with `purple-lantern-77` present before and gone after, and the summary present after — so this is a
real projection, not a passthrough. All five Codex turns exit 0.

**This replaces an earlier claim.** The run `20261030-130052-tool` had `{"rules":[]}` — no fold ever
fired — so its "byte-identical" observation was a passthrough and proved nothing about the mapper.
My lane's independent verification caught it; the corrected evidence is the run above, plus
`20261030-130542-folds`, a rerun of the fold scenario on the same (now grouping-aware) service whose
numbers are identical to `20261030-130024-folds`.

### Negative run 2: a fold that would split the call from its output (`20261030-130534-tool-split`)

Same tool turn, but the single rule is `{"at_conv_len":6,"first_n":5}` — a span that ends **on** the
`function_call` and leaves the output outside. The kernel refuses:

```
turn 3: ERROR fold_refused: prepare refused: Range { op: 0, err: BoundarySplitsGroup { at: MsgId(5), group: GroupId(1) } }
```

The proxy logs `FOLD REFUSED by kernel (fold_refused): … — forwarding the CURRENT committed
projection unchanged`, `003-after.json` is byte-identical to `003-before.json`, `blocks=[]`,
`conversation 6 → 6`, and turns 4–6 continue unprojected. All five Codex turns exit 0 — a refusal is
never a failed turn. This is the group rule doing real work: without the declared group the same
span would have folded a call away from its own result.

### Failure classes are four, not one

Both negative runs above end in the same shape — a `warning` on a projection the kernel still
stands behind — and it took a second look to notice that the proxy had been treating three
different things as one. **A fold refusal is not a failure.** The kernel rejects the *request
to fold*, keeps the state it already committed, and answers with a valid projection plus
`warning:{kind:"fold_refused"}`; the proxy forwards that projection, header
`warned:fold_refused:1:6`, and the turn completes (`checks/negative.ts` case 1: HTTP 200, the
summary in the forwarded body, the folded text gone, the mock asked once).

**A service failure or a transport death after any possible commit is a failure, and it fails
closed.** Once a turn carrying a fold has been dispatched the kernel may have committed it even
if the reply never arrives, so forwarding the caller's raw log would hand the model a
conversation the kernel has already replaced — a silent divergence, not a degradation. Those
cases answer 502 `{type:"acp_projection_failed",kind,message}` with `x-acp-projection:
failed:<kind>`, `path:"fail-closed"` in the meta, and nothing reaches the upstream (cases 2 and
3; `mock count still 1`). An **alignment mismatch** is its own verdict for the same reason:
`mismatch:alignment`, 502, `path:"fail-closed"`, never a passthrough (case 5). Because state
survives the failed request, the client's retry is answered from the committed projection again
— case 4 gets 200, 502, 200 with the third header and body equal to the first.

**Only a service failure with nothing committed is degraded, and it says so.** Before any
projection exists there is no committed state to lose, so `PROXY_ON_ERROR=passthrough` may
forward the raw body — but the header still reads `failed:service_call_failed`, the meta carries
`path:"passthrough"`, and the proxy logs a `DEGRADED` line instead of pretending it projected
(case 6). That is a labelled degradation, not an unlabelled one.

**A body the proxy cannot read is the fourth class, and it was the one unguarded.** Not JSON, or
no `input[]`: there is nothing to project, so `parseRequestBody` hands the caller's bytes back —
and until now `handleResponses` forwarded them with no header and no look at
`kernelMayHoldProjection`. After a committed fold that silently drops the projection and
restores the raw log the kernel had replaced, which is the same defect the service-failure path
already refuses. The verdict is one name for both shapes, `failed:unsupported_body`, with
`reason` `not_json` or `no_input`: 502 and `path:"fail-closed"` once a projection may be
committed (cases 12, 14 — the mock is not asked again), a labelled 200 with
`path:"passthrough"` before it (case 13, and only under `PROXY_ON_ERROR=passthrough`: `fail`
refuses the unprojectable body before any commit too, case 15). The case that discriminates is not the 502 — it is the
mock count: the old proxy answered 200 and asked the model a second time through a body the
kernel had already replaced.

**The sandbox is not part of this taxonomy.** The proxy sees conversations; what the model may
*do* is Codex's `sandbox_mode`. In `REAL_MODEL` mode `run.sh` now writes `read-only` with
`[shell_environment_policy] inherit = "none"`, because the environment it would otherwise
inherit holds the upstream key; mock mode keeps `danger-full-access` for the scripted
`exec_command` in the tool scenarios (`checks/modes.ts` asserts both).

One limit stays, and it is a property of the seam rather than of this proxy: alignment binds ids
to *positions*, not to content. A kernel that renumbered consistently — `[100,101]` naming the
same two items, with `messages` referencing 100 and 101 — would pass every check here and splice
the wrong original text. Catching that needs an id-space commitment on the kernel side, which
`project/src/main.rs` (out of scope for this change) does not expose.

## What Codex did that we did not expect

1. **It retries 5xx silently with the identical body.** A proxy 502 on request 1 produced an
   immediate, byte-identical request 2. This forced the fold plan to be keyed on conversation
   length and made retry determinism a first-class requirement (see above). A client-side error
   is *not* proof of anything: Codex never validates what the server echoes back, and it never
   compares its history to what the server saw.
2. **There is no `instructions` field.** The agent preamble is spliced in as `input[0]`, a
   `developer` message of 17.7 KB, re-sent every turn — and it is structural. Hoisting or
   reordering policy items would have been a contract violation, not a cosmetic bug.
3. **It re-reads stdin.** Non-tty stdin makes it print "Reading additional input from stdin..."
   and swallow whatever is there, so every invocation redirects `</dev/null`.
4. **`codex exec resume` needs `--skip-git-repo-check` too.** Without it the turn dies before any
   request: `Not inside a trusted directory and --skip-git-repo-check was not specified.`
   That is why the *first* attempt at a multi-turn run looked like a projection bug: turns 1 and 2
   "worked", turns 2–5 never sent a request at all.
5. **The tool surface is `exec_command` / `write_stdin` / `request_user_input` / `view_image` /
   `multi_agent_v1` / `get_goal` / `create_goal` / `update_goal` / `web_search`** — not `shell`.
   The arguments are a JSON string, and `exec_command` runs it as `/bin/bash -lc`.
6. **`Model metadata for \`mock-1\` not found`** arrives as an `item.completed` *error item*, and
   the turn still exits 0. Harmless, but it looks like a failure in the transcript.
7. **Requests were not zstd-compressed** (`RequestCompression::None` is the default). The proxy
   still decodes `content-encoding: zstd` defensively.

## What the mock had to emit (minimum for codex 0.165)

Codex parses `data:` lines and ignores `event:` names entirely. Eight frames, in order:

```
response.created{response{id}}
response.output_item.added{item{type:message,role:assistant,id,content[]}}
response.content_part.added            (traced and ignored)
response.output_text.delta{delta}      (traced and ignored)
response.output_text.done              (traced and ignored)
response.content_part.done             (traced and ignored)
response.output_item.done{item{…,content[{type:output_text,text}]}}   ← load-bearing
response.completed{response{id,usage{input_tokens,input_tokens_details,output_tokens,output_tokens_details,total_tokens}}}  ← load-bearing
```

The four ignored frames can be dropped: a stream of `response.created` + `output_item.done` +
`response.completed` is accepted. `usage` must have exactly that shape or the stream fails with
`failed to parse ResponseCompleted`. For a tool call, `output_item.done` carries
`item{type:function_call, call_id, name, arguments:"<json string>"}` — `call_id` is required,
`id` is optional, and no delta frames are needed.

## Gaps and limitations

- **The projection is only as honest as the item mapping.** Every item type met in these runs
  (`message`, `function_call`, `function_call_output`) is carried whole; anything unknown is
  refused loudly (`PROXY_ON_UNKNOWN=fail`, 502 + `unknown_types` in meta) rather than dropped.
  `reasoning` / `custom_tool_call` / `custom_tool_call_output` are in the known set but were not
  exercised, because the mock never emitted them and Codex therefore never echoed them back.
- **Grouping is by adjacency.** `tool_pair_at` only declares a group when the call and its output
  are adjacent items in one request, which is what Codex always sends. A non-adjacent pair would be
  left ungrouped — and then a fold could split it, because the kernel can only enforce groups the
  host declared.
- **Non-text parts** (images, refusals) cannot round-trip through the kernel's text-only
  `History`. Such items are counted (`non_text_messages`) and, when retained, re-emitted as the
  original item; a *folded* message with an image would lose the image. Not exercised.
- **The summary is synthesised**, mirroring Codex's message shape with a
  `[compressed conversation section] ` prefix so the model does not read it as a user turn to
  answer. Codex does not care; a real provider might.
- **Compression is small in this demo.** The conversation is a few hundred characters, so
  folding trades 3 items for 1 summary item and saves ~67 % of conversation text. The mechanism
  is what is demonstrated, not the ratio.
- **`acp-project` is single-process, single-session, in-memory.** A restart loses the history and
  the journal; there is no recovery path exercised here (`Host::bootstrap` is used on an empty
  history only).
- **Folds are caller-supplied only** — one flat range per turn, `tier: 1`, no nesting, no
  automatic policy, no tiers, no nudges. That is the brief, and it is all the service implements.
- **The negative cases do not all end the same way.** A fold refusal arrives as a `warning` on a
  valid projection and the committed projection is forwarded unchanged; once anything may have
  been committed, a service failure, an alignment mismatch or a body the proxy cannot project is
  a 502 and the raw log is never forwarded. Only a request that arrives while nothing is
  committed may be passed through — and it is still labelled `failed:<kind>`. See "Failure
  classes are four, not one".
- **Ports 18001/18002 and `CODEX_HOME=/tmp/acp-live/codex-home`** are fixed; a crashed run leaves
  them held unless `run.sh` reclaims them (it does, via `ss -ltnp`, because `fuser` is absent).

## The ugly middle

Kept verbatim in `RUNLOG.md`. Short version: a 261 MB vendor copy, `memchr` missing from CT 104's
cargo cache, `Bun.spawn` rejecting a FileSink for stderr, a proxy that crashed on a stale variable
name, an unset `CODEX_BIN`, a stale mock that silently answered an entire run, a fold plan that
shifted by one because Codex retried a 502, and a JSON `null` that the service read as "a fold with
no fields".
