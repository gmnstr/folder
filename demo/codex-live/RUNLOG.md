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
