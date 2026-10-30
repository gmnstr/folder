# Evidence — 2026-10-30 19:48:56, `tool-fold`, mock model, current run.sh

One mock-mode run made with the working tree this change produces:
`SCENARIO=tool-fold bash run.sh`, in a full-repo relocation (`/tmp/work/acp-verify`, because a
lone `demo/` copy breaks the cargo path dependency). Real `cargo` (its `Finished` line is in
`logs/build.log`) and the real Codex CLI drove it; the upstream and the model (`mock-1`) are
fixtures. Five requests, 13/13 assertions, 9/9 retry checks, five turn exits at 0, verdicts
`ok, ok, ok, ok, ok` with the fold applied on request 3 (`6 -> 5 items`, `blocks=[1]`).

This is the run that shows the sandbox split did not disarm the mock scenarios: the fold
scenario needs Codex to execute a scripted command, and turn 2 still does it.

## Which file shows the tool call

| file | what it shows |
| --- | --- |
| `logs/turn2.out:6-7` | `command_execution` item: `"/bin/bash -lc 'echo mock-tool-ok'"`, then `aggregated_output: "mock-tool-ok\n"`, `exit_code: 0` |
| `logs/turn2.out` (whole) | the tool turn is two requests (call, then output); the fold lands after it |
| `requests/003-before.json` / `003-after.json` | the fold applied at request 3, folded block `[1]` intact in `after` |
| `logs/assertions.txt` | all 13 assertions for this scenario |
| `logs/acp-project.log` | `turn 3: BLOCK CREATED blocks=[1] sources=2 …` |

The config this run used is not staged (`codex-home/` is excluded), but `checks/modes.ts` pins
it without codex: mock mode prints `sandbox_mode = "danger-full-access"` and no
`[shell_environment_policy]`; real mode prints `read-only` and `inherit = "none"`.

## What is staged

`control.json`, `requests/`, `logs/`, `retry/` — the same whitelist as the other run
directories; `codex-home/` (130 MB rollout store), `workspace/`, `mock-requests/` and built
binaries are not. No credential is involved in a mock run, and `bun checks/sanitize.ts` scans
this directory along with the rest.

## Limits of this evidence

- The model is a fixture: it proves the *harness* still executes tool calls in mock mode, not
  that a real model would.
- Codex 0.165 reports `[acp]` and `model_max_output_tokens` as unrecognized settings, visible
  as `item.completed` error items at the top of each `turn*.out`. Both are ignored — the window
  the real-model run relies on is `model_context_window` — and this run's outcome does not
  depend on them; they are left in `run.sh` rather than churned in this change.
- It is a copy; `codex-home/` is not staged, so Codex's internal rollout is not recoverable
  from here.
