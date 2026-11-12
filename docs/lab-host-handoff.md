# Lab-host handoff (CT104) — 2026-10-31

Note only. Nothing in this repository was built, tested or edited to produce it, and it
records no verification result of its own. It says where Rust work moved and which paths in
and around this repo no longer exist.

## Why this file is here

Three verification tracks used this repository as their subject and each ran on a private
local toolchain:

- `system/Meta/reports/acp-oc2-fidelity-campaign/` — kernel × `acp-oc2` compatibility and
  request fidelity (`/tmp/work/acp-fidelity-a`, toolchain `/tmp/work/cargo` +
  `/tmp/work/rustup`).
- `system/Meta/reports/acp-kernel-conformance-baseline/` — 228-test baseline at `3732412`
  (local target dirs `/tmp/work/kconf-3732412-a1-target*`, plus one CT104 run).
- `system/Meta/reports/2026-10-31-acp-concurrency-isolation/` — two-arm isolation run
  (`/tmp/work/conc-iso-b71d/toolchain/{cargo,rustup}`).

Each of those directories now carries a `HANDOFF-LAB-HOST.md` with its own specifics. This
file is the repo-side view: what changes for anyone building *this* tree.

## Retired local build surface

```
/tmp/work/cargo   /tmp/work/rustup   /tmp/work/.cargo   /tmp/work/.rustup   /tmp/work/src.orig
```

These are retired as build paths — no new run should depend on them.

**Toolchain state after the 2026-10-31 cleanup** (verified): the seven `/tmp/work` rustup
homes (`/tmp/work/rustup`, `/tmp/work/.rustup` and every `*/toolchain/rustup`) and the
`cargo/bin` rustup proxy directories that fronted them are **removed**. No `cargo`, `rustc` or
`rustup` binary remains under `/tmp/work`, so those paths can no longer build anything and
`mutants.sh` will not find a compiler through its defaults. The **Cargo caches are now gone
too**: `registry/` and `git/` were removed from `/tmp/work/cargo` and `/tmp/work/.cargo`,
which hold only Cargo home metadata now (`.global-cache`, `.package-cache`,
`.package-cache-mutate`, `env`, `env.ps1`; 120 KiB and 92 KiB). No warm cache remains in these
homes, so `mutants.sh:487` and `:515` — which run `cargo build --offline` — cannot work here any
the first lab-host build must repopulate dependencies over the network. Git dependency sources
were **not** verified recoverable before removal, so resolve them from their remotes and do not
assume they can be restored locally.

`/tmp/work` is scratch, never evidence: the durable record for each track is the report
directory named above.

`mutants.sh` is the one file in this repo that hard-codes the old paths as *defaults*
(`mutants.sh:18-20`):

```
export CARGO_HOME=${CARGO_HOME:-/tmp/work/.cargo}
export RUSTUP_HOME=${RUSTUP_HOME:-/tmp/work/.rustup}
export PATH=${CARGO_BIN:-/tmp/work/.cargo/bin}:$PATH
PRISTINE=${PRISTINE:-/tmp/work/src.orig}          # mutants.sh:22
```

All four are overridable from the environment, so the script can run unchanged on the lab
host — export `CARGO_HOME`, `RUSTUP_HOME`, `CARGO_BIN` and `PRISTINE` instead of editing it.
`mutants.sh:487` and `:515` also build `demo/codex-live/project` with `cargo build --offline`;
`--offline` is only sound when the registry cache is already warm. There is no warm local cache
any more (see "Retired local build surface"), so on the lab host these two calls need a network
fetch first — either populate `/root/.cargo` with a non-offline build or drop `--offline` for
that pair.

## Where builds go now: CT104

- Container **CT104** (`h1-runner`), `10.250.250.137`. **Direct SSH is refused** — the only
  route is `pct exec 104` on the Proxmox lab host `10.250.250.6`:

  ```
  ssh -i /mnt/vault/.private/ssh-keys/active/id_ed25519_proxmox root@10.250.250.6 \
    'pct exec 104 -- sh -c "<command>"'
  ```

- Toolchain: `PATH=/root/.cargo/bin:$PATH`, `CARGO_HOME=/root/.cargo`,
  `RUSTUP_HOME=/root/.rustup`, **1.99.1** (the version the CT104 baseline evidence
  records for both `cargo` and `rustc`, `docs/evidence/2026-10-31-ct104-baseline-7c28f19.md:36-37`),
  so test counts stay comparable.
- **No shared vault mount.** `/mnt/vault/workspaces/acp-rust` does not exist inside the
  container. Stage a tarball (no `target/`, no `.git` — both are in `.gitignore`) with
  `scp` to `10.250.250.6`, `pct push 104`, then extract into a container-local root. The
  `acp-oc2` sibling projects expect this tree as a sibling/pinned dependency, so stage it
  where that relationship can be rebuilt.
- **Dependencies re-fetch online.** A fresh container root has no warm registry, so a run
  needs network access to crates.io; `--offline` may only be used once the cache is proven
  warm there. `Cargo.lock` is 169 bytes — this crate is dependency-light, which makes a
  network fetch small but does not remove the requirement.

## Absolute local paths that do not survive

| local | on CT104 |
| --- | --- |
| `/tmp/work/{cargo,rustup,.cargo,.rustup}` | `/root/.cargo`, `/root/.rustup` |
| `/tmp/work/src.orig` (`mutants.sh:22`) | container-local pristine copy of the staged tree |
| `/tmp/work/acp-fidelity-a`, `/tmp/work/conc-iso-b71d`, `/tmp/work/kconf-3732412-a1*` | no counterpart; new container-local roots |
| `/mnt/vault/workspaces/acp-rust`, `/mnt/vault/workspaces/acp-oc2` | not mounted; stage as tarballs |
| `target/` (this checkout) | local only; never ship it |

## Targets and components — what is verified

Verified on CT104 (`rustup` installed list): `clippy`, `rustfmt`,
`rust-std-aarch64-apple-darwin`, `rust-std-x86_64-apple-darwin`.

`clippy`/`rustfmt` cover the lint and format steps. The two Apple stds allow
`cargo check --target aarch64-apple-darwin` / `x86_64-apple-darwin`, but there is **no macOS
SDK and no Apple linker** in the container, so Darwin binaries cannot be linked there. Any
statement that the macOS daemon builds on CT104 is unsupported.

## Rules for the next person

- Do not rewrite historical logs, `REPORT.md`/`README.md` figures, or `MUTATION-EVIDENCE.log`
  to match the new machine; a re-run produces new evidence in a new directory and states its
  own environment.
- Addition to this repo is documentation only — if this file is kept, it should be committed
  on its own so it does not ride along with a working-tree change to `src/`.
- No builds or tests in this note's scope.
