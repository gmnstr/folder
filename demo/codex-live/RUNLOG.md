# RUNLOG — commands actually run, in order, failures included

All from this container unless marked **[104]**. Key:
`<ssh-key>`, host `root@<proxmox-host>`, `pct exec 104`.

## 0. Recon

```
ssh -i <key> root@<proxmox-host> 'pct exec 104 -- bash -lc "codex --version"'      # 0.165.0-alpha.1.2
ssh … 'codex exec --help'                                                        # subcommands: resume, fork, review
ssh … 'codex exec resume --help'                                                 # [SESSION_ID] [PROMPT], --last
```
Read on CT 104: `codex-rs/codex-api/src/sse/responses.rs` (parser), `codex-rs/codex-api/src/common.rs`
(request struct — no `instructions` field), `codex-rs/core/tests/common/responses.rs` (SSE fixtures),
`codex-rs/app-server-test-client/src/loopback_responses_server.rs` (minimal loopback),
`codex-rs/model-provider-info/src/lib.rs:112-184` (only `wire_api = "responses"`),
`codex-rs/core/src/config/mod.rs:249-285` (`acp.enabled`).

## 1. Vendoring the kernel

```
cp -r /mnt/vault/workspaces/acp-rust /tmp/work/acp-live/vendor/acp-kernel   # 261 MB: included target/
mv /tmp/work/acp-live/vendor/acp-kernel /tmp/work/vendor-junk-acp-rust      # rm -rf denied by policy
cp -r <src, tests, Cargo.toml, Cargo.lock, README.md> /tmp/work/acp-live/vendor/acp-kernel   # 280 KB
```

## 2. First builds

```
[cargo] CARGO_HOME=/tmp/work/.cargo cargo build --offline   # acp-project: Finished in 7.62s, zero errors
```
Kernel API matched the brief except `Host::accept(&prepared)` (one arg, returns
`(AcceptOutcome, Option<CommitRev>)`).

**[104]**
```
error: failed to download `memchr v2.8.0`
Caused by: attempting to make an HTTP request, but --offline was specified
```
CT 104's cargo cache has serde/serde_json but not `memchr`. Fixed by vendoring locally:

```
cd project && cargo vendor --offline ../vendor-crates     # 7.1 MB, 11 crates
# project/.cargo/config.toml: [source.crates-io] replace-with="vendored-sources"
#                             [source.vendored-sources] directory="../vendor-crates"
```

## 3. Mock, first contact (no proxy)

First SSE attempt was accepted immediately: `codex exec … ` exited 0 and printed `ack one`
(`item.completed` `agent_message`), with `turn.completed` carrying my usage. No iteration needed
on the event sequence — `response.created` + `output_item.done` + `response.completed` sufficed.
The only noise was `Model metadata for \`mock-1\` not found…` as an *error item*, exit still 0.

## 4. Whole-stack runs (each line is one full `run.sh`)

```
run 20261030-125158  FATAL: proxy did not come up
    TypeError: stdio must be an array of 'inherit', 'ignore', or null     (proxy.ts:59, Bun.spawn + FileSink)
run 20261030-125214  turn1 exit=0, turn2..4 exit=1
    turn1.err: /tmp/acp-live/run.sh: line 87: CODEX_BIN: unbound variable
run 20261030-125316  FATAL: proxy did not come up
    ReferenceError: folds is not defined                                  (stale name after control.json → rules)
run 20261030-125345  all 5 exit 0, but mock-requests/ empty
    mock.log: error: Failed to start server. Is port 18002 in use?  EADDRINUSE
    → a mock from run 125214 was still alive and answered every request,
      writing its records into the OLD run's directory. `fuser` is not installed on CT 104.
run 20261030-125416  same taint
run 20261030-125447  clean: 5/5 exit 0, fresh pids, mock-requests/001..005.json
```

Also seen during the same period:

```
turn 1: ERROR fold_refused: fold.first_n missing      (JSON null fold read as "a fold with no fields")
turn 2.err: Not inside a trusted directory and --skip-git-repo-check was not specified.
            → `codex exec resume` needs the same flag as `exec`
```

Fixes: `kill_port()` via `ss -ltnp` + `kill -9` (+ trap), `grep -q "listening on" mock.log` as a
startup assertion, `ss -ltnp > logs/ports.txt`, `openSync` instead of a FileSink, `</dev/null`
on every codex invocation, `CODEX_BIN` defaulted.

## 5. Review findings, and the two corrections from lane B

Applied to `proxy.ts` / `main.rs`:

- alignment guard — refuse the rewrite if `msg_ids.length !== conversation.length`
  (positional reuse would otherwise substitute the wrong original item, silently);
- the conversation subsequence is substituted **in place**; policy items are never hoisted
  (`input[0]` is structural — it is Codex's developer preamble);
- the summary keeps a `[compressed conversation section] ` prefix;
- non-text message parts are counted (`non_text_messages`) instead of being flattened to empty;
- the fold rule is a pure function of the request (`messages.length === at_conv_len`) plus a
  service-side replay cache, because Codex re-POSTs identical bodies on 5xx.

## 6. Retry determinism

```
bash retry-check.sh …   → PASS ×6 (turn 2' byte-identical to turn 2, history untouched, block 1 survives)
```

## 7. Negative run, second revision

First version: a refused fold fell back to the **unprojected** body for that turn — the independent
verifier flagged it (`FAIL: turn 4: summary disappeared after it was projected in turn 2`) because
`004-after.json` did not exist at all. Changed the service to return the projection it still stands
behind plus a `warning`, and the proxy to forward that (keeping the summary) while logging the fault.

```
run 20261030-130024-folds  5/5 exit 0; verifier VERDICT: pass
run 20261030-130052-tool   5/5 exit 0; tool loop executed /bin/bash -lc 'echo mock-tool-ok'
```

Verifier (independent, lane C):

```
turn  items in->out   chars in->out   summary
1     4->4           19831->19831 (100.0%)      -
2     6->4           19878->19548 (98.3%)       yes
3     8->6           19906->19576 (98.3%)       yes
4     10->8          19972->19642 (98.3%)       yes
5     12->10         20023->19693 (98.4%)       yes
VERDICT: pass
```

## 8. Correction: the tool run had no fold, so the tool items were never projected

Lane C's independent check of the pulled-back evidence found the defect in a claim, not in the
code: `20261030-130052-tool` ran with `control.json {"rules":[]}`, so every request was
`projection == history` (`blocks=[]`, `summaries=0`, 100.0 %). The tool loop itself was real
(Codex executed `/bin/bash -lc 'echo mock-tool-ok'`, `exit_code 0`), but "byte-identical through
the projection" described a passthrough. Fixed by making the tool exchange a host-declared
group and re-running with a fold that actually fires.

```
project/src/main.rs  + tool_pair_at(): adjacent function_call/custom_tool_call + its
                       (custom_)function_call_output with the same call_id
                     + append as one append_grouped batch with GroupId(self.next_group++)
                     + log "turn N: GROUP items i..=j declared indivisible as group G"
                     + error kind group_append_failed if the batch is refused
run.sh               + SCENARIO=tool-fold  {"at_conv_len":6,"first_n":2}  (span ends BEFORE the pair)
                     + SCENARIO=tool-split {"at_conv_len":6,"first_n":5}  (span ends ON the call)
```

Service-level smoke first (no codex, NDJSON straight into the binary):

```
turn 1: GROUP items 4..=5 declared indivisible as group 1
turn 1: BLOCK CREATED blocks=[1] sources=2 (seqs 1..=2) ... refs=6/6 valid
   → projection 6 items/261 chars -> 5 items/273 chars, pair retained verbatim
same history, fold first_n=5:
turn 3: ERROR fold_refused: prepare refused: Range { op: 0, err: BoundarySplitsGroup { at: MsgId(5), group: GroupId(1) } }
   → projection 6 items/261 chars unchanged, warning on the response
```

Then the full stack, three runs (all five Codex turns exit 0 in each):

```
run 20261030-130525-tool-fold
  request 3: fold at conv 6, 6->5 items, 906->586 chars, BLOCK CREATED [1] sources=2, refs 6/6
  requests 4/5/6: 8->7, 10->9, 12->11 items, block [1], refs 6/6 each
  003-before vs 003-after tool items: identical JSON incl. ids msg_2 / fco_01a18cea-…
  purple-lantern-77 gone from after, summary present
run 20261030-130534-tool-split
  request 3: fold at conv 6 refused, BoundarySplitsGroup { at: MsgId(5), group: GroupId(1) }
  003-after == 003-before (byte-identical), blocks=[], 6->6, turns 4-6 unprojected
run 20261030-130542-folds
  regression rerun of the fold scenario on the grouping-aware service:
  2/496 -> 4/543->2/179 -> 6/571->4/207 -> 8/637->6/273 + OverlapsCommitted -> 10/688->8/324,
  block [1] once, refs 4/4 on every projected turn — identical to 20261030-130024-folds
```

Pulling evidence: `pct pull 104 /tmp/new-evidence.tgz …` — the tar is built *inside* CT 104, so it
must be pulled to the host first; a direct `scp` of `/tmp/new-evidence.tgz` fails with
`No such file or directory` on the host.

Lesson: an empty rule set reads as "the mechanism worked" in every log line that only compares
before and after. A checker that asserts `fold != null` on the request it is verifying, or that
`blocks != []`, would have caught this without reading the config.

## 9. The structural gate, and the split it forced

The repository runs a structural gate over revisions (`slop-gate check --base e09f53d --head HEAD`).
Against the demo as committed it reported six findings: the two Cargo dependencies, three functions
over the mass limit (`proxy.ts` `fetch` 476.66, `main.rs` `turn_inner` 329.58, `apply_fold` 84.85)
and `structural erosion +8.77 %`.

What changed, and why it is a split rather than a rearrangement — each new function is one job, and
the orchestrator only sequences them:

```
proxy/proxy.ts   fetch (9 sloc) → handleResponses
                 → parseRequestBody → splitInput → refuseUnknownItem → matchFold → projectTurn
                 → alignIds → rebuildItems → spliceProjection → finishProjection → forward
project/src/main.rs
                 turn_inner (24 sloc, cc 9) → reconcile → check_prefix → append_remainder
                 → fold_from_request → render_projected → (apply_fold → record_fold)
                 main() → handle_line → dispatch → write_response
```

One sentence was deleted, not moved: `svc.turn = svc.turn.wrapping_add(0);` on the bad-JSON path —
a no-op left from an earlier `svc.turn` field. Nothing else changed semantically; the log lines, the
record file names and the `x-acp-projection` header values are unchanged.

The two dependency findings are suppressed in `.slop-gate.toml` at exact locations (line 14, the
kernel path dependency; line 15, `serde_json` for NDJSON), with the reason inline. No threshold was
touched.

Did the split change behaviour? Both trees were deployed on CT 104 — the committed one at
`/tmp/pkg3/acp-rust/demo/codex-live`, the pre-split one at `/tmp/pkg4/acp-rust/demo/codex-live` —
and the three scenarios were run on each:

```
folds      recorded 1547h rerun        new input chars differ only by the install path
  request 2   4->2 items  543->179      4->2 items  585->179   blocks [1] refs 4/4
  request 3   6->4 items  571->207      6->4 items  613->207   blocks [1] refs 4/4
  request 4   8->6 items  637->273      8->6 items  679->273   OverlapsCommitted, projection kept
  request 5  10->8 items  688->324     10->8 items  730->324   blocks [1] refs 4/4
tool-fold
  request 3   6->5 items  906->586      6->5 items  948->586   pair byte-identical, refs 6/6
  requests 4/5/6  8->7, 10->9, 12->11   8->7, 10->9, 12->11  block [1], refs 6/6 each
tool-split
  request 3   6->6 items  908->908      6->6 items  950->950   BoundarySplitsGroup, unprojected
```

Input char counts are uniformly **+42** in the re-run because Codex embeds its working directory in
the conversation and the deployment path is 34 characters instead of `/tmp/acp-live`'s 11. Every
projection count, block id, ref count, refusal kind and turn-by-turn transition is identical; the
re-run's `logs/` and `requests/` for the decisive turns are in `evidence/20261030-154700-folds`,
`-154846-tool-fold`, `-154853-tool-split`, next to the recorded runs, unedited.

`retry-check.sh` was re-run against both binaries: `RETRY-CHECK: PASS` on each, and the two
`responses.ndjson` plus `acp-project.log` files are byte-identical. That run needs `ROOT` pointed
at the deployment, because the script hardcodes `/tmp/acp-live`; `run.sh`'s own invocation inside
these runs therefore wrote `FAIL 4 responses (0)` into `logs/retry.txt` — a path failure, not a
service failure — and those three files are not kept.

## 10. Three verdicts, and the assertions that hold them

Nine defects, one theme: the proxy and the demo scripts could not tell "the kernel refused the
fold" from "the kernel never answered", and nothing asserted that a scenario had produced the
behaviour it exists to show.

`proxy.ts` now carries a module-level `kernelMayHoldProjection`, raised before any turn that
carries a fold is dispatched and again the moment a `type:"projection"` reply arrives, never
cleared. Three outcomes, three headers:

```
ok:<blocks>:<len>                      projection applied
warned:fold_refused:<blocks>:<len>     kernel refused the fold, committed projection forwarded
failed:<kind> | mismatch:alignment     nothing usable produced — 502, fail closed
```

The last line is the substantive change. Forwarding the unprojected body after a possible commit
hands the model a conversation the kernel has already replaced, so `PROXY_ON_ERROR=passthrough`
now applies only to a service failure on a first request that carries no fold — and even then the
header says `failed:<kind>`, the meta says `path:"passthrough"`, and a `DEGRADED` line is logged.
`alignIds` was also only length + monotonicity; it now requires a `messages` array and every
`m.msg` to be an integer present in `msg_ids` (`shape`, `length`, `monotonic`, `unknown_ref`), and
the new `alignmentReason` / `refsResolvable` / `strictlyIncreasing` split keeps each function one
job under the structural gate. Response building moved out into `failClosed`.

Scripts: `retry-check.sh` derives `ROOT` from its own path and takes `ACP_PROJECT_BIN`
(`$ROOT/bin/acp-project` by default), `timeout 60`s the service, hands the assertions to
`checks/verify.ts` and exits on the assertion result, not on the producer's. `run.sh` has a
failure ledger (`logs/failures.log`, `FAILURES`), fails fast on a missing `codex`, a failed build
(full output kept in `logs/build.log`) or a dead stack, records `exit=<rc>` per turn and fails on
nonzero, takes `${PIPESTATUS[0]}` after both the retry `| tee` and the new assertion `| tee`, and
ends with `== RUN OK ==` or `== RUN FAILED: n failure(s) ==`.

Commands run here, in order (cargo, codex and slop-gate are off `PATH` but present under
`/tmp/work` — see §11; `ss` is present, so the stack and port-reclamation paths are live):

```
bash -n demo/codex-live/run.sh demo/codex-live/retry-check.sh demo/codex-live/checks/fake-project.sh
                                                                                    # exit 0
bun build --target=bun --outfile=/tmp/work/verify.js   demo/codex-live/checks/verify.ts   # ok
bun build --target=bun --outfile=/tmp/work/negative.js demo/codex-live/checks/negative.ts # ok
bun build --target=bun --outfile=/tmp/work/proxy.js    demo/codex-live/proxy/proxy.ts     # ok
```

`retry-check.sh` against the prebuilt binary (not a copy in `$ROOT/bin`, hence the override):

```
$ ACP_PROJECT_BIN=$PWD/project/target/debug/acp-project bash retry-check.sh /tmp/work/retry-real
PASS 4 responses (4)
PASS turn 2 is a projection
PASS turn 2' (replayed body) is deep-equal to turn 2
PASS history length unchanged by the replay (4)
PASS turn 3 history is 6 items (6)
PASS block 1 survives the replay ([1])
PASS kernel log records the replay (REPLAY identical body)
PASS kernel log has no ERROR line
RETRY-CHECK: PASS
exit=0
```

The failure taxonomy, end to end: real mock, real proxy, `ACP_PROJECT_BIN=checks/fake-project.sh`
(a scripted kernel that answers step files and dies when one is missing):

```
$ bun checks/negative.ts
PASS case1 fold refusal is not a failure: HTTP 200 (200)
PASS case1 fold refusal is not a failure: header warned:fold_refused:1:2 (warned:fold_refused:1:2)
…
PASS case2 service failure after a commit fails closed: HTTP 502 (502)
PASS case2 service failure after a commit fails closed: header failed:service_call_failed (failed:service_call_failed)
… case3 transport death: same shape, the model was still asked once …
PASS case4 the retry still gets the committed projection: 200, 502, 200 (200, 502, 200)
PASS case4 the retry still gets the committed projection: the third forwarded body is equal to the first
PASS case5 alignment mismatch is its own verdict (duplicate id): 502 mismatch:alignment (502 mismatch:alignment)
PASS case5 alignment mismatch is its own verdict (unknown ref): nothing was forwarded (0)
PASS case6 nothing committed is a labelled passthrough: header failed:service_call_failed (failed:service_call_failed)
PASS case7 retry-check honours ROOT and propagates failure: a missing binary exits 2 (2)
PASS case8 alignment names the broken invariant (shape): 502 mismatch:alignment (502 mismatch:alignment)
PASS case8 alignment names the broken invariant (shape): meta reason shape (shape)
PASS case8 alignment names the broken invariant (length): meta reason length (length)
PASS case9 ON_ERROR=fail fails a first request instead of passing it through: 502 failed:service_call_failed (502 failed:service_call_failed)
PASS case9 ON_ERROR=fail fails a first request instead of passing it through: meta path fail-closed (fail-closed)
PASS case10 a refused fold is unaffected by ON_ERROR=fail: 200 warned:fold_refused:1:2 (200 warned:fold_refused:1:2)
PASS case10 a refused fold is unaffected by ON_ERROR=fail: the model was asked once (1)
PASS case11 the upstream key replaces the caller's placeholder: HTTP 200 (200)
PASS case11 the upstream key replaces the caller's placeholder: the upstream saw the run key (Bearer sk-test-4242)
PASS case11 the upstream key replaces the caller's placeholder: the key is not in the recorded evidence
50 PASS, exit=0
```

Do those cases discriminate? Same suite against the pre-change proxy
(`git show HEAD:demo/codex-live/proxy/proxy.ts` → `/tmp/work/proxy-before.ts`, injected with the
`PROXY_TS` override the suite takes for exactly this):

```
$ PROXY_TS=/tmp/work/proxy-before.ts bun checks/negative.ts
FAIL case2 service failure after a commit fails closed: HTTP 502 (200)
FAIL case2 service failure after a commit fails closed: header failed:service_call_failed (refused:service_call_failed)
FAIL case2 service failure after a commit fails closed: the model was still asked once (2)
FAIL case3 transport death after a commit fails closed: HTTP 502 (200)
FAIL case4 the retry still gets the committed projection: 200, 502, 200 (200, 200, 200)
FAIL case4 the retry still gets the committed projection: the model was asked twice (3)
FAIL case5 alignment mismatch is its own verdict (duplicate id): 502 mismatch:alignment (200 refused:alignment)
FAIL case5 alignment mismatch is its own verdict (unknown ref): 502 mismatch:alignment (200 ok:1:2)
FAIL case6 nothing committed is a labelled passthrough: header failed:service_call_failed (refused:service_call_failed)
FAIL case8 alignment names the broken invariant (shape): 502 mismatch:alignment (500 null)
FAIL case8 alignment names the broken invariant (length): meta reason length (undefined)
FAIL case9 ON_ERROR=fail fails a first request instead of passing it through: 502 failed:service_call_failed (502 refused:service_call_failed)
FAIL case11 the upstream key replaces the caller's placeholder: the upstream saw the run key (Bearer placeholder)
22 FAIL, exit=1
```

Case 8 is the sharpest of the taxonomy additions: the pre-change proxy answered a non-array
`messages` with an uncaught 500 (no header at all), and a `msg_ids`/conversation length mismatch
with `200 refused:alignment` — a forwarded body. Case 11 guards the newest seam the same way: the
upstream sees the run's key, never Codex's placeholder (`Bearer placeholder` on the old proxy).

Cases 1, 7 and 10 pass on both proxies, and that is correct: the fold-refusal path was already
handled right (cases 1 and 10 are the controls for it), and `retry-check.sh` is new, so case 7
has nothing to distinguish.

`checks/verify.ts scenario` was validated against the **real** kernel, driving `/v1/responses`
through the real mock and proxy with the prebuilt `acp-project` and the four `control.json` rule
sets (`/tmp/work/replay-scenario.ts`). The verdicts the proxy reported were exactly the scenario
shape, and each simulated run directory then verified clean:

```
folds      ok::2  ok:1:2  ok:1:4  warned:fold_refused:1:6  ok:1:8        19 PASS  exit 0
tool-fold  ok::2  ok::4   ok:1:5  ok:1:7  ok:1:9  ok:1:11                13 PASS  exit 0
tool-split ok::2  ok::4   warned:fold_refused::6  ok::8  ok::10  ok::12   13 PASS  exit 0
tool       ok::2 … ok::12 (no fold ever fires)                           12 PASS  exit 0
```

and a mutated copy proves the assertions bite (`004-meta.json` rewritten to `verdict:"ok"`,
`warning:null`):

```
FAIL request 4 verdict warned:fold_refused (ok)
FAIL turn 4 asked for a fold and was refused
FAIL turn 4 verdict warned:fold_refused (ok)
exit=1
```

Missing evidence is a clean usage error, not a traceback:
`bun checks/verify.ts retry /tmp/work/no-such-dir` → `FAIL missing file …/responses.ndjson`,
`verify: missing file …`, `exit=2`.

**Deviation, recorded rather than hidden:** the brief said `scenario` reads *exactly 5* request
metas. Every recorded tool-scenario run has **6** — the tool turn sends the call and then the
result, two requests, one Codex turn. `verify.ts` therefore counts per scenario
(`folds: 5, tool-fold: 6, tool-split: 6, tool: 6`) and still asserts exactly 5 `exits.log` lines.

Not run here, and why: the structural gate was run — and it caught this change. Outside the
committed history the working tree has to be probed as a revision, so it was committed in a
throwaway clone (`/tmp/work/acp-sg`) and checked against `3be40cc`:

```
$ slop-gate index --ref 3be40cc --output .slop-gate-index.json
$ slop-gate check --base 3be40cc --head HEAD --index .slop-gate-index.json
demo/codex-live/checks/negative.ts:424: error[near-clone]: whole-function structural similarity
  86.55% to case1 exceeds threshold 85.00% [high]
```

The finding is real: `case10` was a copy of `case1` differing by one environment value. Fixed by
one `refusedFold(tag, name, onError)` helper called twice, so the pair differs only in what the
thesis says — and the gate then reports:

```
$ slop-gate check --base 3be40cc --head HEAD --index .slop-gate-index.json
slop-gate: no findings
exit=0
```

## 11. The harness itself, run end to end

The tools are here, off `PATH`: a Rust toolchain under `/tmp/work/cargo` and `/tmp/work/rustup`,
`slop-gate 0.7.4` at `/tmp/work/bin/slop-gate`, and the Codex CLI installable from npm
(`bun add @openai/codex@0.165.0`, 15 s). A `command -v` check is not an inventory of the machine;
the log said "no codex and no cargo" on the strength of one, and that was wrong.

A ledger that is only read is not evidence. So the demo was run from a relocated clone of the whole
repository — `/tmp/work/acp-run`, clone plus the working-tree diff, so `ROOT` is not
`/tmp/acp-live` and `bin/` starts empty — with the real toolchain and the real Codex client:

```
$ cd /tmp/work/acp-run/demo/codex-live
$ CARGO_HOME=/tmp/work/cargo RUSTUP_HOME=/tmp/work/rustup PATH=/tmp/work/cargo/bin:$PATH \
  CODEX_BIN=/tmp/work/codex-cli-install/node_modules/.bin/codex SCENARIO=folds bash run.sh
== run 20261030-172952-folds ==
turn turn1 exit=0
turn turn2 exit=0
turn turn3 exit=0
turn turn4-negative exit=0
turn turn5-after-refusal exit=0
== RUN OK: 20261030-172952-folds ==
exit=0
```

That run's own logs: 0 `failures.log` lines, 19/19 assertions, 8/8 retry checks, 5/5 turns, and
the header verdicts `ok, ok, ok, warned:fold_refused, ok`.

The same tree was then deployed to CT 104 (`h1-runner`, reached through the Proxmox node `lab` at
`10.250.250.6` — a different node from `10.250.250.2`, whose `pct list` has no 104; checking one
node and concluding the guest was gone was the same mistake as the `command -v` one), which has
`codex-cli 0.165.0-alpha.1.2` and `cargo` at `/root/.cargo/bin/cargo`:

```
$ pct exec 104 -- bash -lc 'cd /tmp/pkg5/acp-rust/demo/codex-live && SCENARIO=folds bash run.sh'
-- cargo build (offline)
error: failed to download `memchr v2.8.0`        # §2's cache gap, still there
FATAL: cargo build failed (full output in …/logs/build.log)
$ pct exec 104 -- bash -lc 'cd /tmp/pkg5/acp-rust/demo/codex-live/project && cargo fetch'
  Downloaded memchr v2.8.0 …
$ pct exec 104 -- bash -lc 'cd /tmp/pkg5/acp-rust/demo/codex-live && SCENARIO=folds bash run.sh'
== RUN OK: 20261030-163436-folds ==
```

That run's logs: 0 failures, 19/19 assertions, 8/8 retry, 5/5 turns, verdicts
`ok, ok, ok, warned:fold_refused, ok` — and the first attempt failed *loudly at the build step*:
the build's own exit status is the gate, so the missing crate stopped the run instead of being
swallowed by a `tee` and surfacing later as a stale binary. That is the behaviour this change is
about. The other three scenarios (`tool-fold`, `tool-split`, `tool`) were run the same way on 104
and all exited 0.

The failure side cannot be produced with the real client — a healthy Codex does not exit 1 on
turn 3 — so it uses a scripted driver that POSTs one `/v1/responses` turn per invocation with
2, 4, 6, 8, 10 items and can be told to fail. The proxy, the mock and the kernel stay real, and
the substitution is named here so nothing reads as a Codex run that was not:

```
$ cd /tmp/work/acp-run/demo/codex-live
$ CARGO_HOME=/tmp/work/cargo RUSTUP_HOME=/tmp/work/rustup PATH=/tmp/work/cargo/bin:$PATH \
  FAKE_FAIL_TURN=3 CODEX_BIN=/tmp/work/fake-codex/codex SCENARIO=folds bash run.sh
== run 20261030-173047-folds ==
-- cargo build (offline)
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 0.01s
turn turn1 exit=0
turn turn2 exit=0
turn turn3 exit=1
FAIL: turn turn3 exited 1 (see logs/turn3.err)
turn turn4-negative exit=0
turn turn5-after-refusal exit=0
-- retry determinism
… 8 PASS, RETRY-CHECK: PASS …
-- scenario assertions (folds)
PASS exits.log records 5 codex turns (5)
FAIL every codex turn exited 0
FAIL folds sent 5 requests (4)
FAIL request 3 verdict ok (warned:fold_refused)
FAIL request 4 verdict warned:fold_refused (ok)
…
FAIL: scenario folds assertions failed (see logs/assertions.txt)
== RUN FAILED: 2 failure(s), see .../20261030-173047-folds/logs/failures.log ==
exit=1
```

That is the propagation the old script did not have: a failed turn is one entry in the ledger, the
assertions still run on the truncated evidence, the retry check still passes on the surviving
turns, and both failures reach the caller as `exit 1`.

**What this does not prove:** the model call is real only in the `REAL_MODEL` run above (see
§12); the tool scenarios and the failing-turn case still run against the mock or a scripted
driver, because a healthy model does not emit a deliberate tool call or fail on cue. The
structural gate was probed from a throwaway clone (§9), not from a landing commit; the first
real commit through the gate is the deployment check.

## 12. A real model answered

Same stack, same rules, mock removed: `REAL_MODEL` makes the proxy talk to a real Responses-API
provider, so the assistant text in the transcript is a model's, not a fixture's.

```
$ cd /tmp/work/acp-real/demo/codex-live        # clone + working diff, ROOT ≠ /tmp/acp-live
$ REAL_MODEL=openai/gpt-4o-mini SCENARIO=folds bash run.sh
== run 20261030-174133-folds ==
-- upstream: real model openai/gpt-4o-mini via https://openrouter.ai/api (key not logged)
turn turn1 exit=0 … turn turn5-after-refusal exit=0
== RUN OK: 20261030-174133-folds ==
```

5 requests, 19/19 assertions, verdicts `ok, ok, ok, warned:fold_refused, ok`, and turn 1's
assistant message is the model's own:

```
Got it! I've noted the phrase "purple-lantern-77." What would you like to do next?
```

Getting there took three harness fixes, none of them in the kernel:

1. **The upstream base was doubled.** The proxy appends the request path, so
   `REAL_UPSTREAM` is `https://openrouter.ai/api`, not `…/api/v1`; the first attempt died with
   `404 Not Found` retried five times.
2. **The proxy could not authenticate an upstream.** It forwards the caller's headers, and
   Codex sends a placeholder key. `PROXY_UPSTREAM_KEY` replaces `authorization` on the outgoing
   request; the key never reaches the evidence.
3. **Codex compacted under fallback metadata.** For an unknown model id Codex assumes a small
   window, compacts after the first turn, and sends two items where the kernel had committed
   five. The proxy refused that correctly (fail-closed 502, `failed:history_diverged` /
   `failed:history_shrank` — kernel error kinds at `project/src/main.rs:215`, `:234`, `:241`)
   and Codex retried five times per turn. Those aborted attempts' evidence directories were
   removed while diagnosing, so the claim rests on the kernel source and the retry noise in the
   logs, not on a retained artifact. Stating `model_context_window` fixes the cause;
   setting `HOME` per run fixes the second one — this Codex build keeps its rollout store under
   `$HOME`, and `resume --last` had adopted a thread from an earlier run, sending a history the
   kernel never saw.

The refusal path in those two aborted attempts is the same code the negative suite pins: the
proxy did not fall back to an unprojected body, and it said which class of failure it was.

## 13. The body it could not read, and the sandbox the model gets

Two holes left by `51c59be`. Neither is in the kernel; the kernel was not touched.

**The body it could not read.** `parseRequestBody` returned the caller's bytes untouched when
the body was not JSON or carried no `input[]`, and `handleResponses` forwarded that result with
no header and no thought for `kernelMayHoldProjection`. Before a fold that is defensible —
nothing is committed, so there is no projection to drop, and `passthrough` mode forwards it
with a label. After one it is the same mistake the proxy already refuses for service failures:
the committed projection is silently discarded and the model is handed the raw log the kernel
had replaced, with nothing on the wire to say so.
The mock cannot show the damage (`ack <word>` either way), which is why this survived.

The fix adds a fourth failure-shaped verdict, `failed:unsupported_body`, with
`path` and a `reason` of `not_json` or `no_input` in the meta record:

```sh
$ bun checks/negative.ts                       # current tree
PASS case12 no input[] after a commit fails closed: HTTP 502 (502)
PASS case12 no input[] after a commit fails closed: the model was not asked again (1)
PASS case13 an unsupported body before any commit is a labelled passthrough: HTTP 200 (200)
PASS case14 a non-JSON body after a commit fails closed: meta reason not_json (not_json)
PASS case15 ON_ERROR=fail refuses an unprojectable body before a commit: HTTP 502 (502)
… 73 PASS, 0 FAIL, exit 0

$ PROXY_TS=/tmp/work/proxy-before.ts bun checks/negative.ts     # proxy.ts as of 51c59be
FAIL case12 no input[] after a commit fails closed: HTTP 502 (200)
FAIL case12 no input[] after a commit fails closed: header failed:unsupported_body (null)
FAIL case12 no input[] after a commit fails closed: the model was not asked again (2)
FAIL case14 a non-JSON body after a commit fails closed: HTTP 502 (200)
FAIL case15 ON_ERROR=fail refuses an unprojectable body before a commit: HTTP 502 (200)
… 16 FAIL, exit 1
```

`(2)` is the hole in one number: the old proxy asked the model a second time, through a body
the kernel had already replaced. `case13` is the control that keeps the surgery honest — the
pre-commit path still forwards in `passthrough` mode, `case13`'s status and mock count pass on
both proxies; only its two labelling assertions fail on the old one, because the label did not
exist yet. `case15` pins that the forwarding is a `passthrough`-mode concession and not an
unconditional one: under `PROXY_ON_ERROR=fail` the same body is refused before any commit,
because `fail` means the caller's raw log never reaches the model.

**The sandbox the model gets.** `run.sh` wrote `sandbox_mode = "danger-full-access"` and
`approval_policy = "never"` unconditionally. With `REAL_MODEL` set, that is a real provider's
model running arbitrary commands with this process's environment — which holds
`REAL_UPSTREAM_KEY` / `OPENROUTER_API_KEY` — in reach. Real mode now writes
`sandbox_mode = "read-only"`, keeps `approval_policy = "never"` (a non-interactive run cannot
answer a prompt, so the sandbox is the boundary), and adds
`[shell_environment_policy] inherit = "none"`. Mock mode is unchanged on purpose: the
`tool`/`tool-fold`/`tool-split` scenarios execute a scripted `exec_command`, and
`20261030-194856-tool-fold/logs/turn2.out` (`6-7`, made with this tree) still shows it —
`"command":"/bin/bash -lc 'echo mock-tool-ok'"`, `"aggregated_output":"mock-tool-ok\n"`,
`exit_code:0`.

The seam that makes this testable is `ACP_PRINT_CODEX_CONFIG=1`: `run.sh` prints the config it
would write and exits before the codex check, the cargo build and the run directory, so the
assertion needs neither codex nor cargo:

```sh
$ bun checks/modes.ts
PASS real mode: sandbox_mode is read-only
PASS real mode: spawned commands inherit no environment
PASS mock mode: sandbox_mode is unchanged at danger-full-access
PASS config seam: printing the config creates no run directory (9 -> 9)
… 12 PASS, exit 0

$ RUN_SH=/tmp/work/run-before.sh bun checks/modes.ts      # run.sh as of 51c59be
FAIL real mode: run.sh prints the config and exits 0 (1)
…
exit 1
```

**The real run, after the restriction.**

```sh
$ cd /tmp/work/acp-mock/demo/codex-live         # full-repo relocation; a lone demo/ breaks the cargo path dep
$ REAL_MODEL=openai/gpt-4o-mini SCENARIO=folds bash run.sh
== run 20261030-193748-folds ==
turn turn1 exit=0 … turn turn5-after-refusal exit=0
== RUN OK: 20261030-193748-folds ==
```

5 requests, 19/19 assertions, verdicts `ok, ok, ok, warned:fold_refused, ok`, and
`codex-home/config.toml` in that run says `sandbox_mode = "read-only"` with
`[shell_environment_policy] inherit = "none"`. Turns 3, 4 and 5 — after the fold committed,
through the refused fold, after the refusal — were each answered by the model. The answers are
vague: *"I need a bit more context to assist you effectively…"*. That is the honest reading of
this run rather than a defect: turn 1 asked the model to remember `purple-lantern-77`, that
phrase sits in the folded block, and the fold replaces the block's text with a summary of what
was folded. What the run shows is that a *conversation* continues through the committed
projection; not that a folded detail is recoverable.

**The evidence, sanitized.** `evidence/20261030-193748-folds/` is a copy of that run's
`control.json`, `requests/`, `logs/` and `retry/` — 600 KB, 38 files. `codex-home/` (130 MB in
the source run, and the one file that names the provider key) and `bin/` are not staged. The
directory has its own `README.md` saying which files show the post-fold continuation, the
model's answer text, and that the key was never recorded. `bun checks/sanitize.ts` walks every
staged file and fails on the API-key prefix, a credential scheme, an authorization header, the
three upstream-key variables, `env_key`, and base64-shaped runs of 32+ characters:

```sh
$ bun checks/sanitize.ts
PASS 20261030-193748-folds: 38 file(s) scanned, 0 finding(s)
PASS 20261030-194856-tool-fold: 41 file(s) scanned, 0 finding(s)
… all 9 run directories PASS, exit 0
```

Two things about that scan are deliberate. It never compares against the live key — reading the
secret to search for it is the mistake it exists to catch — so it is a shape guard, not a
proof: a lowercase-only hex secret would pass. And the long-run rule counts only unbroken
base64-alphabet runs that mix case with digits; Codex's ids carry `-` or `_` and its paths `/`,
so a naive 32-character regex does not fire on the 246 legitimate tokens in a single real
request body, which is what it did on the first attempt.

**What this does not prove.** The sandbox is a Codex setting in a generated file, not a
property of the proxy: the proxy inspects conversations, not capabilities. A caller who does
not run through `run.sh`'s config keeps whatever posture it was given. The `tool` scenarios
therefore still exercise `danger-full-access` by design, and the real-mode run exercises a
model that answers text — no evidence here shows a real model *attempting* a tool call under
the read-only sandbox, because `openai/gpt-4o-mini` did not attempt one.

