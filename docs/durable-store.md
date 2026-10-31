# Durable store: file-backed journal, state codec and rollback floor

Status: implemented in `src/store/` (`crc`, `codec`, `frame`, `file`, `floor`, `host`).
It extends, and does not replace, the in-memory model in `src/journal.rs`: `Host`/`Log` stay the
reference semantics (payload → commit pairs, commit gate, recovery that never yields a hybrid), and
`store` is the same protocol over real files with framing, checksums, `fsync` ordering and an
on-disk rollback floor.

This document is deliberately split into **what the tests establish on a real filesystem**, **what
they establish only through injected faults**, and **what is argued from the code and not proven
here**. The boundary between those three is the point of the document.

## 1. Layers

| Layer | Type | Role |
| --- | --- | --- |
| in-memory model | `journal::Host` + `journal::Log` | reference semantics; crash injection by truncation/tearing; used by the existing 142-test suite |
| file-backed store | `store::DurableHost` + `store::Journal` | same commit protocol over a real file; the durable authority |
| codec | `store::codec` | deterministic, versioned `State` encoding |
| framing | `store::frame` | preamble, record frames, checksum, tail/prefix damage classification |
| floor | `store::floor` | optional monotone `RollbackSeq` record, atomically replaced |
| identity | `identity` (unchanged) | store/incarnation fencing, rollback check, recovery-without-writing contract |

`DurableHost` is not a wrapper around `Host`: it holds `{ journal, kernel, history }` and drives
`Kernel::accept`/`Kernel::reconcile` against a staged clone, exactly like `Host` does, but the log is
the file rather than a `Vec<Record>`. A `Host` and a `DurableHost` fed the same operations produce
equal `State`s at every step (`durable_host_matches_the_in_memory_host_commit_for_commit`).

## 2. Wire format

All integers little-endian and fixed width. No varints, no compression, no platform-dependent
layout.

### 2.1 Journal preamble (36 bytes)

| offset | size | field |
| --- | --- | --- |
| 0 | 8 | magic `ACPTXNLG` |
| 8 | 2 | format major (`1`) |
| 10 | 2 | format minor (`0`) |
| 12 | 4 | flags (must be `0`) |
| 16 | 16 | `StoreId` |
| 32 | 4 | CRC-32/IEEE over bytes 0..32 |

A file whose magic does not match is not this format (`BadPreamble`); a magic that matches with an
unknown major/minor is a version this build cannot read (`UnsupportedFormat`), reported as such
rather than as corruption. Non-zero flags are `UnsupportedFlags`. The store id is checked against
the caller's expected namespace before any record is interpreted: a journal belonging to another
store is `ForeignStore`.

### 2.2 Record frame (16-byte header + body)

| offset | size | field |
| --- | --- | --- |
| 0 | 4 | magic `ACPF` |
| 4 | 4 | body length |
| 8 | 1 | kind (`1` payload, `2` commit) |
| 9 | 3 | reserved, must be zero |
| 12 | 4 | CRC-32/IEEE over header bytes 0..12 followed by the body |
| 16 | n | body |

* `kind = 1` (payload): body is the encoded `State` (§3).
* `kind = 2` (commit): body is the 8-byte `commit_rev`.

The commit frame is the commit point. There is no other commit marker, no in-band length trailer and
no dependency on the file's size being consistent with its contents.

### 2.3 Floor record (40 bytes)

| offset | size | field |
| --- | --- | --- |
| 0 | 8 | magic `ACPTXNFL` |
| 8 | 2 | format major |
| 10 | 2 | format minor |
| 12 | 16 | `StoreId` |
| 28 | 8 | `RollbackSeq` |
| 36 | 4 | CRC-32/IEEE over bytes 0..36 |

The floor is a separate file because it must be replaced atomically and updated *after* a commit, at
a different time from the journal append. It is optional: a host that only wants identity fencing
passes `RecoveryPoint::fencing_only` and never writes one.

## 3. State codec

`encode_state(&State) -> Vec<u8>` / `decode_state(&[u8]) -> Result<State, CodecError>`.

Deterministic by construction:

* fixed field order, fixed widths, no optional/skipped fields, no padding;
* strings are `u32` length + UTF-8 bytes;
* `Vec` and `BTreeSet` encode in their semantics order (sets are ordered by construction);
* `BTreeMap` encodes keys then values in **strictly ascending key order**, and the decoder rejects
  out-of-order or duplicate keys (`NonCanonicalOrder`). Every encoding the decoder accepts is
  therefore byte-identical to the encoding the encoder would produce — there is exactly one encoding
  per state, which is what makes a stored state comparable and a round trip byte-stable.
* enums are one-byte tags; an unknown tag is `InvalidTag`, never a default;
* `bools` are one byte, only `0` and `1` accepted;
* `Option` carries an explicit `0`/`1` tag, so "absent" and "zero" can never be confused;
* trailing bytes after a complete value are `TrailingBytes`, not ignored.

The decoder treats every length field as untrusted: a length larger than the remaining buffer is
`LengthOverflow`, and no allocation is made from it. Truncation at *any* byte offset is
`Truncated { at, need, have }` and never a panic. The codec carries no checksum of its own; integrity
belongs to the frame (§2.2), so a state body is only ever decoded from a frame whose CRC matched.

Decoding does not by itself establish that a `State` is coherent. That is `Kernel::from_state`, which
re-validates provenance, block shape, retirement chains and accounting; recovery always runs it.

## 4. Commit protocol

`Journal::append(state)`:

1. refuse if the journal is poisoned (a previous write could not be rolled back) — `WriteRefused`;
2. if the file carries an uncommitted or damaged tail from an earlier crash, `set_len(committed_len)`
   and `sync_data` to discard it, so new frames append behind the last complete commit;
3. write the payload frame, then `sync_data` — **the payload is durable before the commit exists**;
4. write the commit frame, then `sync_data` — the commit is now durable;
5. advance `valid_len` and `last_commit_rev`.

`DurableHost::accept` / `reconcile` stage a kernel clone, run the kernel method, and publish the
clone only after the append returned `Ok`. A rejection (a fault, `NotARewrite`, a duplicate receipt)
writes nothing. A gate failure (`DurabilityError::NotNextCommit`) writes nothing and leaves the
in-memory kernel at the previous state.

Consequences, by construction:

* a commit frame can never exist on disk without its payload frame, because the payload write and
  sync complete first;
* a crash between 3 and 4 leaves an uncommitted payload, which recovery discards (§5), so the
  durable position is the previous commit;
* a crash during 3 leaves a short payload frame, which is a damaged tail, likewise discarded.

The floor is advanced by `DurableHost::persist_floor` and never by `accept`. The required order — a
commit is durable *before* the floor names it — is the caller's composition, and the store enforces
the direction by keeping `advance` monotone and by refusing to lower a floor (`Regression`).

## 5. Recovery

`Journal::read` opens the file read-only, reads it, and classifies it. It holds no writable handle
and performs no write syscall: recovery on a read-only medium works, and `recovery_writes_nothing`
asserts the file is byte-identical before and after.

Classification of a frame sequence:

* **complete frame**: header and body present, CRC matches, reserved bytes zero;
* **physical damage**: short header, short body, bad magic, CRC mismatch — the bytes of a
  record that did not land;
* **semantic damage**: a CRC-valid frame whose kind this build does not know, whose body
  is not decodable, whose commit body is not 8 bytes, or whose reserved bytes are
  non-zero.

Recovery then applies one rule:

> Physical damage is tolerated only if **no valid frame follows it**. If a valid frame exists at any
> later offset, the damage is inside a committed prefix and recovery fails closed
> (`DamagedPrefix`). Semantic damage always fails closed, whether or not anything follows.

The look-ahead that decides "does a frame follow this damage" is deliberately
kind-agnostic: a checksum-valid frame with the frame magic and zeroed reserved bytes counts
as *a frame follows*, whatever its kind. Otherwise physical damage would silently swallow
a record written by a newer format, which is the one case the format is supposed to
report rather than discard. Interpretation happens only after the scan — that is where an
unknown kind becomes `CorruptFrame { defect: UnknownKind }` — so detection is
kind-agnostic and interpretation is not.


The look-ahead only ever turns a recoverable tail into a refusal, never the reverse, so it cannot
manufacture a hybrid state. A tail that is discarded is reported (`JournalScan::tail`,
`Journal::tail`) rather than silently dropped.

Two lengths are reported, and the difference matters:

* `valid_len` — the end of the last *complete* frame (header, body and checksum all landed);
* `committed_len` — the end of the last complete **payload + commit** pair.

A complete payload frame with no commit is a valid frame and is *not* damage: recovery discards it,
recovers the previous commit, and reports it as an uncommitted tail
(`TailKind::UncommittedPayload`), distinct from a damaged tail (`TailKind::Damaged`). Appending
resumes at `committed_len`, never at `valid_len`: appending a new payload behind a dangling payload
would leave two payloads before one commit, which `Log::recover` must reject as `PayloadMismatch`.
So the uncommitted tail is truncated (with a sync) before the next append even though it was never
corrupt.


The frames are then handed to the in-memory protocol unchanged: `Log { records }` →
`Log::recover` (payload/commit pairing, contiguous revisions, no orphan commit, no payload/commit
revision mismatch, `Kernel::from_state`) → `identity::check` (store, spent lifetime, floor) →
`identity::adopt` (fresh lifetime, spent ledger extended) → `check_binding(history)`. Store,
incarnation and revision errors therefore have exactly the meanings they have in
`docs/recovery-contract-spec.md`; the file layer adds no second opinion about identity.

A journal that was created but never committed is `RecoverError::Empty`, not "recover at commit 0":
an interrupted bootstrap is visible as an empty store and must be re-bootstrapped deliberately.
`Journal::create` uses `create_new`, so that restart is not silent: it refuses a path that already
exists, and the operator decides whether the preamble-only file is discarded or kept as evidence.

## 6. Evidence: what is established where

The test suite separates three evidence classes. Do not read a claim out of one class as if it came
from another.

### 6.1 Established on a real filesystem (bytes written, truncated, re-read)

| Claim | Test |
| --- | --- |
| a fresh journal recovers its bootstrap state | `bootstrap_then_read_recovers_the_bootstrap_state` |
| a commit is visible to an independent reader once `accept` returns | `accept_is_visible_to_an_independent_reader_after_it_returns` |
| recovery performs no write (file bytes unchanged) | `recovery_writes_nothing` |
| truncation at every byte of the file yields one of the committed states, never a hybrid | `truncation_at_every_frame_boundary_recovers_one_of_the_committed_states` |
| a torn tail is discarded before the next append and does not accumulate | `torn_tail_is_discarded_before_the_next_append` |
| corruption before a later valid frame fails closed | `damage_inside_the_committed_prefix_fails_closed` |
| a payload without its commit recovers the previous commit | `a_payload_without_its_commit_recovers_the_previous_commit` |
| a commit without a payload fails closed | `a_commit_without_a_payload_fails_closed` |
| an interrupted bootstrap fails closed as empty | `a_preamble_only_journal_fails_closed_as_empty` |
| an unsupported format version is refused explicitly | `an_unsupported_major_version_is_refused_explicitly` |
| every incompatible preamble or frame shape is refused by name | `every_incompatible_format_is_refused_by_name` |
| an unknown frame kind with a valid checksum is refused explicitly | `an_unknown_frame_kind_with_a_valid_checksum_is_refused_explicitly` |
| a foreign store is refused, at the preamble and inside a payload | `a_preamble_for_another_store_is_refused_and_so_is_a_foreign_payload` |
| an unknown record behind damage is not swallowed as a tail | `an_unknown_kind_frame_after_damage_fails_closed` |
| a duplicated commit pair (a replayed revision) is refused | `a_duplicated_commit_pair_is_refused` |
| an append behind an uncommitted payload resumes at the last commit boundary | `an_append_after_an_uncommitted_payload_truncates_to_the_last_commit_boundary` |
| the durable host and the in-memory host agree commit for commit | `durable_host_matches_the_in_memory_host_commit_for_commit` |
| a revision that is not the next one is refused before it reaches the file | `the_durability_gate_refuses_a_revision_that_is_not_the_next_one` |
| a journal with no committed state cannot take a write | `a_journal_without_a_committed_state_cannot_take_a_write` |
| a floor written for another store is refused | `a_floor_for_another_store_is_refused_by_the_journal` |
| a spent incarnation is refused and the journal is unchanged | `recovered_host_refuses_the_spent_incarnation` |
| a fresh lifetime is adopted and the spent ledger survives a restart | `a_fresh_lifetime_is_adopted_and_the_spent_ledger_is_durable` |
| a floor is written atomically, monotonically, and a stale temp file is ignored | `floor_write_is_atomic_and_monotone` |
| a floor ahead of the journal is a rollback | `a_floor_ahead_of_the_journal_is_a_rollback` |
| a damaged floor fails closed instead of reading as absent | `a_damaged_floor_fails_closed_instead_of_reading_as_absent` |
| an absent floor means fencing only | `an_absent_floor_means_fencing_only` |
| a process that aborts after a durable accept leaves recoverable state | `a_process_that_aborts_after_a_durable_accept_leaves_recoverable_state` |
| a process aborted during a burst leaves one committed prefix, never a hybrid | `a_process_aborted_during_a_burst_never_leaves_a_hybrid_state` |

"Real filesystem" here means: the bytes exist in a file on the host's filesystem, the readers are
separate file descriptors (and, for the abort tests, separate processes), and the damage is produced
by truncating or rewriting real bytes. It does **not** mean the page cache was dropped or the machine
lost power.

### 6.2 Established only through injected (simulated) faults

Injected faults make a chosen write or sync return an error, or write a half frame. They are
simulations: the operating system still holds every byte the program wrote, so they test the
*program's* failure handling, not the medium's.

| Claim | Test |
| --- | --- |
| a failed payload sync commits nothing and leaves both layers at the previous commit | `injected_payload_sync_failure_commits_nothing` |
| a failed commit write leaves at most an uncommitted payload, and recovery discards it | `injected_commit_write_failure_leaves_only_an_uncommitted_candidate` |
| a failed commit sync reports and never publishes | `injected_commit_sync_failure_reports_and_never_publishes` |
| the pair reaches the payload sync before the commit write | `a_payload_sync_failure_never_leaves_a_commit_behind` |
| a journal that cannot roll back refuses further writes | `a_journal_that_cannot_roll_back_refuses_all_further_writes` |
| a failed floor replacement keeps the previous floor | `an_interrupted_floor_update_keeps_the_previous_floor` |
| a failed commit never advances the floor | `the_floor_is_advanced_only_after_the_commit_is_durable` |

### 6.3 Argued from the code, not proven by execution

These are guarantees that follow from the write and sync order, but this repository has no way to
take the page cache away: no `dm-flakey`, no device removal, no privileged namespace (`unshare` is
EPERM on the vault host). They must not be cited as measured.

* **Power-loss ordering.** Payload write + `sync_data` precede commit write + `sync_data`, so a
  power loss can only ever lose the tail (the newest commit or an uncommitted payload). Losing a
  commit while keeping its payload is the only degradation, and recovery discards it. This is an
  argument about the order of the calls, not an observation of a power failure.
* **File creation durability.** `Journal::create` syncs the file and its parent directory, so the
  name is durable on filesystems whose directory `fsync` has its POSIX meaning (ext4, XFS, btrfs).
  The vault's ext4 mount is the target; a filesystem that ignores directory `fsync` would weaken
  this and is out of scope.
* **Frame atomicity.** A single `write` of a frame is *not* assumed atomic. A partial frame is
  handled as a damaged tail; what is assumed is that the CRC and length fields let a torn frame be
  recognised as torn rather than as a shorter valid frame. A one-in-2^32 checksum collision would
  break that, which is why the checksum is integrity and not authentication.
* **Cross-process exclusion.** Nothing prevents two processes from opening the same journal; the
  store assumes one writer per store. Two writers would each append frames with the same revision
  and recovery would fail closed (`PayloadMismatch`) rather than merge them, but the last writer's
  `valid_len` view could truncate a concurrent tail. This is a documented single-writer assumption,
  not an enforced lock.

### 6.4 Established by removing a guard

A test that passes proves only that the code agreed with it. `mutants.sh` therefore disables one
guard at a time and requires the store suites to fail: 30 mutants (`S1`–`S30`) cover the codec's
canonicality rules, the preamble and frame checks, the append protocol and its rollback, the
recovery classification and the floor. The catching test for each is listed in `README.md` and
recorded with the tree digest in `MUTATION-EVIDENCE.log`; all 30 are killed.

What a kill does *not* prove: that the test failed for the reason the guard exists. Two mutants
worth naming are the ordering ones. `S16` removes the payload sync and `S17` the commit sync; both
are caught by the injected-fault tests that assert the specific `Injected` fault and the unchanged
kernel. `S30` writes the commit frame before the payload is durable — a mutation the read-back
tests catch twice over, because inverting the pair also changes the bytes on disk. The order of the
*calls* is therefore pinned by `a_payload_sync_failure_never_leaves_a_commit_behind`, which arms the
payload sync and the commit write together and asserts which of the two the pair reaches first; the
file contents alone cannot show that, because a rollback truncates the very prefix a dead process
would have left.

## 7. Residual limitations

* **No authentication.** CRC-32 detects accidental corruption and torn writes; it does not stop a
  writer who can modify the file from producing a self-consistent but forged history. A forged
  journal is still subject to `Kernel::from_state` and the identity checks, but those are structural,
  not cryptographic.
* **The trusted-assembler surface is unchanged.** `State`'s fields are public, `Kernel::from_state`
  adopts a caller-supplied state, `Host`'s fields are public, and `Log`'s mutators exist. The file
  layer fences the *store's* routes (`DurableHost::recover`, `DurableHost::accept`), not a caller who
  deliberately constructs a kernel. See `docs/kernel-v2-contract.md` §5.12.
* **One history lineage.** The binding is stored inside the state, so recovery proves the prefix it
  can see; an external history that diverges is caught by `check_binding`, not by the codec.
* **No compaction.** The journal is append-only: every commit stores a full state. File size grows
  monotonically with the number of commits, and a payload is as large as the state (binding included).
  There is no checkpoint/segment rotation in this round.
* **Recovery holds the file in memory.** `Journal::read` and `Journal::open_for_append` read the whole
  journal into one buffer and scan it, so peak memory during recovery is proportional to file size.
  Combined with the missing compaction, that puts a ceiling on how many commits a store can hold on a
  small host; the format's per-record lengths and checksums would allow a streaming scan, but this
  round does not implement one.
* **No lock, no lease, no fencing token.** Two live hosts cannot share a store safely; the identity
  contract assumes the dead host is dead.
* **The floor is only as fresh as the host writes it.** A host that never calls `persist_floor`
  cannot detect a rollback; a host that calls it after every commit narrows the window to one commit.
  Losing the floor file means losing rollback detection, which is why a damaged floor is an error and
  not "absent".
* **fsync failure semantics of the device are assumed.** `sync_data` returning `Ok` is taken to mean
  the bytes are on stable storage; drives that lie about flush are outside the model.
