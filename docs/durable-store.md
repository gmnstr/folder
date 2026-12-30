# Durable store: file-backed journal, state codec and rollback floor

Status: implemented in `src/store/` (`crc`, `codec`, `frame`, `stream`, `file`, `floor`, `host`).
It extends, and does not replace, the in-memory model in `src/journal.rs`: `Host`/`Log` stay the
reference semantics (payload → commit pairs, commit gate, recovery that never yields a hybrid), and
`store` is the same protocol over real files with framing, checksums, `fsync` ordering, a streaming
recovery scan and an on-disk rollback floor.

This document is deliberately split into **what the tests establish on a real filesystem**, **what
they establish only through injected faults**, and **what is argued from the code and not proven
here**. The boundary between those three is the point of the document.

## 1. Layers

| Layer | Type | Role |
| --- | --- | --- |
| in-memory model | `journal::Host` + `journal::Log` | reference semantics; crash injection by truncation/tearing; used by the existing test suites |
| file-backed store | `store::DurableHost` + `store::Journal` | same commit protocol over a real file; the durable authority |
| codec | `store::codec` | deterministic, versioned `State` encoding |
| framing | `store::frame` | preamble, record frames, checksum, tail/prefix damage classification |
| streaming scan | `store::stream` | one pass over the file in file order, handing records to a sink; bounded memory |
| floor | `store::floor` | optional monotone `RollbackSeq` record, atomically replaced |
| identity | `identity` (unchanged) | store/incarnation fencing, rollback check, recovery-without-writing contract |

`DurableHost` is not a wrapper around `Host`: it holds `{ journal, kernel, history }` and drives
`Kernel::accept`/`Kernel::reconcile` against a staged clone, exactly like `Host` does, but the log is
the file rather than a `Vec<Record>`. A `Host` and a `DurableHost` fed the same operations produce
equal `State`s at every step (`durable_host_matches_the_in_memory_host_commit_for_commit`).

## 2. Wire format

All integers little-endian and fixed width. No varints, no compression, no platform-dependent
layout.

The magic tags `ACPTXNLG` (journal preamble, §2.1), `ACPF` (record frame, §2.2) and
`ACPTXNFL` (rollback-floor record, §2.3) — `PREAMBLE_MAGIC`, `FRAME_MAGIC` and
`FLOOR_MAGIC` in `src/store/frame.rs` — are **frozen wire-format compatibility
tags**. They are retained byte-for-byte so journals and floors written by earlier
builds keep decoding on this one; they are historical format identifiers, not
active product names. Renaming any of them would be a breaking format change,
not a rename.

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
| 8 | 1 | kind (`1` payload, `2` commit, `3` payload in the current encoding) |
| 9 | 3 | reserved, must be zero |
| 12 | 4 | CRC-32/IEEE over header bytes 0..12 followed by the body |
| 16 | n | body |

* `kind = 1` (payload): body is the encoded `State` — the encoding every journal
  written before frontier decomposition used. It is still decoded, byte for byte,
  by `codec::decode_state_v1`; a block read this way has no `copied` field and
  gets an empty one.
* `kind = 3` (payload): body is the encoded `State` in the current encoding, which
  can carry `Block.copied`, `Retirement::Decomposed` and `Retirement::Invalidated`.
  A writer picks it exactly when the state needs it; see the rule below.
* `kind = 2` (commit): body is the 8-byte `commit_rev`.

**The writer chooses the encoding from the state.** `store::frame::payload_frame`
writes kind 1 when no block carries a `copied` edge and no block is retired by
decomposition or invalidation, and kind 3 otherwise. The choice is per frame, so one
file can hold both, and recovery classifies each frame by its own kind. Either body
ends with the binding's next message identity, a tagged field (§3). A journal written
before that field existed is read as it is; a reader from that time refuses a body that
has it.

One exception is worth stating because it is not visible from the word "copy": a
state holding only `Retirement::Invalidated` tombstones is written in kind 3 even
though it has no copy edge and no decomposition. `Invalidated` is tag 3 of the
retirement encoding, and that tag did not exist when kind 1 was the only body — an
older reader would refuse the frame with `CodecError::InvalidTag`. A kind tag is a
promise the body is readable by that reader, so invalidation alone forces the current
encoding.

The envelope format does **not** move: it stays 1.0. A frame names its own body
encoding, so persisting new content needs no preamble rewrite — and a preamble
rewrite would mean mutating a live store, which nothing here does. Three
consequences, all intended:

* an existing journal keeps decoding exactly as before;
* a mixed journal (old frames, then the new kind) is unambiguous, because the kind
  travels with each frame rather than with the file;
* an older binary meeting kind 3 refuses it as `CorruptFrame { defect:
  UnknownKind }` instead of misparsing it as a shorter `State`.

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
`Truncated { at, need, have }` and never a panic, with one exception: a body cut exactly before its last
field, the next message identity, is the body an earlier writer produced, and reads as one. The codec carries no checksum of its own; integrity
belongs to the frame (§2.2), so a state body is only ever decoded from a frame whose CRC matched.

States without structural-exclusion obligations retain the original encoding. A state with
obligations appends a tagged, ascending nonempty identity set; accepted `Exclude` operations are
also recorded in the proposal ledger. Decoding and recovery require the two ledgers to agree.
An older reader cannot decode the new operation or the appended field: a checksum-valid unknown
payload is a semantic frame error, not a discardable tail. Thus it refuses the journal rather than
silently treating an acknowledged exclusion as absent. Older binaries cannot use such a journal;
retain a rollback floor to detect restoration of an older, otherwise valid journal.

Every state a kernel writes ends with a second tagged field (`0xe2`): the first message identity the
bound history had not given out. The identities of dropped messages show nowhere else, so recovery
could not otherwise refuse a history that would give one of them out again
(`BindError::IdentityDiverged`). A record without the field decodes with `Binding::next_id` = `None`.
Its binding check covers everything else, and that the messages appended since took the last
identities in order. The first commit after recovery records the field.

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

The gate also refuses a state recovery would reject: before appending, both recorders —
`DurableHost::durably_record` here and `Host::durably_record` over the in-memory log — call the
same `journal::check_candidate`, which runs `State::check_recoverable` and returns
`DurabilityError::InvalidState(Fault::..)` when the state is one `Kernel::from_state` would refuse.
`State::check_recoverable` is one predicate composed of two parts, so neither path can run
half of it: `State::validate_provenance` for the block graph
(`check_block_shape`, `check_retirement_status`, `check_acyclic`) and the projection invariants
acceptance applies (`UnboundAccounting`, `Contradictory`, `Unaccounted`, `OmittedWithoutReason`,
`DanglingCover`, `CoverOnRetiredBlock`, `CoverNotInBlock`, `DuplicateBlockPosition`). The last one is
the earliest-cover marker's uniqueness rule rather than a coverage rule by itself: `at` is
provenance metadata naming the earliest message a block currently covers, so two blocks may not
claim the same earliest-covered order token. Summaries themselves render in the leading zone, in
`BlockId` order ahead of unfolded verbatim messages, not at `at`. It says nothing about the
provenance anchor (`first_seq`) — two blocks may share a provenance anchor, since that number
answers "what does this summary stand for", not "where it renders" (`docs/kernel-v2-contract.md`
D12). Because `at` is re-derived from current coverage on every render, withdrawing a cover changes
`at` — the earliest-cover provenance metadata — rather than moving a summary to a different render
slot, so that case is legal by construction.
The case that remains is exclusion: a commit that excludes an identity a standing block still holds
in its provenance is refused after publication. `Kernel::accept` therefore applies the whole
predicate after it publishes and restores the clone it took before, so a state the renderer would
refuse never becomes the in-memory truth — the rule holds for the commit that never leaves this
process, not only for the one that is written to a journal.
`an_exclusion_that_would_strand_a_block_is_refused_and_publishes_nothing` pins the rollback — the
refused commit leaves no exclusion, no revision and no block behind. `check_candidate` adds one rule
of its own that recovery deliberately does not share: a candidate may not retain more presentations
than `kernel::MAX_RETAINED_VIEWS` (`DurabilityError::OversizedPresentation { retained, cap }`). Every
payload carries the whole retained set, so the write side must not let a caller-supplied state widen
it; the read side instead trims an oversized legacy payload on adoption, because refusing it would
brick a store this build can still read (`docs/kernel-v2-contract.md` §9). An empty accounting map stays legal —
after an invalidating rewrite the projection is a declared gap, and a re-projection is what fills
it. Recovery validates every state it reads back, and the journal is the only copy that survives a
process, so a state refused on the way in must be refused on the way out — otherwise the host
records a journal it can never open again. One function serves both paths so a second recorder
cannot drift from the first. This is deliberately fail-closed rather than a repair: the gate
reports the candidate it was handed and writes nothing rather than guessing which blocks to drop.

Bootstrap is the one write that does not pass the gate, and it does not need to: the state it
records is constructed by the kernel from a fresh history rather than handed in by a caller, so the
only states that can reach a log unchecked are the ones the kernel itself built. Everything a caller
supplies — accepted, reconciled, or recorded directly — goes through `check_candidate`.

Consequences, by construction:

* a commit frame can never exist on disk without its payload frame, because the payload write and
  sync complete first;
* a crash between 3 and 4 leaves an uncommitted payload, which recovery discards (§5), so the
  durable position is the previous commit;
* a crash during 3 leaves a short payload frame, which is a damaged tail, likewise discarded.

The floor is advanced by `DurableHost::persist_floor` and never by `accept`. The required order — a
commit is durable *before* the floor names it — is the caller's composition, and the store enforces
the direction by keeping `advance` monotone and by refusing to lower a floor (`Regression`).

### 4.1 Checkpoint replacement (compaction)

`Journal::compact(tip)` — `DurableHost::compact()` passes its own committed state — replaces the
journal with a single committed pair holding the tip state. It is the only write in the store that
removes history, so it is also the only one whose failure can destroy an acknowledged commit:

1. refuse if the journal is poisoned (`WriteRefused`), if `tip.store` is another store (`MixedStore`),
   or if `tip.commit_rev` is not `last_commit_rev` (`NotTheTip { durable, candidate }`); a candidate
   carrying the durable revision but a different encoded state — one the journal never held, an extra
   spent lifetime for instance — is refused as well (`TipMismatch { commit_rev }`), because the
   revision is not the identity of a state and checkpointing a different one would replace
   acknowledged commits with bytes the journal never wrote;
2. remove a stale `<path>.compact.tmp` left by a dead process — never adopt it;
3. write `preamble + payload(tip) + commit(tip.commit_rev)` to `<path>.compact.tmp` and `sync_all` it;
4. **read the temporary file back** and require it to scan as exactly one committed pair whose state
   encodes to the same bytes as `tip` (`CompactionUnverified` otherwise) — a torn temporary file is
   never renamed over a good journal;
5. `rename` over the journal path;
6. reopen the journal file and refresh `valid_len`, `last_commit_rev`, `records` — the pre-rename
   handle points at the unlinked inode, and appending through it would write into a file no reader
   can see;
7. `sync` the parent directory. If that sync fails the error is returned and the replacement stays
   *pending* on the handle: every later append completes the sync before it writes anything, so no
   commit is ever acknowledged into a name a crash can still erase.

Every interruption is state-preserving. Before step 5 the journal is untouched and the temporary
file is inert, so recovery returns the tip (or the previous commit, if the interruption happened
during the commit that produced `tip`). After step 5 the journal *is* the checkpoint, and recovery
returns the same tip; the old inode is unlinked but its bytes recover to that same state as well, so
even an interruption between the rename and the directory sync cannot produce a state that differs
from the one the caller was told was committed. A failed directory sync is reported
(`FaultPoint::CompactDirSync`) but does not poison the journal: the file on disk is already the
checkpoint, and the error says only that the *name* may not survive a power loss.

Compaction cannot revive a stale capability: the checkpoint is the exact tip `State`, so the
incarnation, the accepted ledger and the spent lifetime ledger cross the replacement unchanged. It
cannot lose an acknowledged commit for the same reason the store has no other writer — the `&mut self`
API excludes a concurrent `accept` in-process, and the tip is the revision the caller was told was
durable. What it does not do is make the write path cheaper: after a checkpoint the next commit is
again a full state, so the journal grows by one state per commit until the next checkpoint runs. The
difference is that the history before the checkpoint is gone, so the cost is bounded by the time
since the last checkpoint instead of by the age of the store.

## 5. Recovery

`Journal::read` opens the file read-only and classifies it. It holds no writable handle and performs
no write syscall: recovery on a read-only medium works, and `recovery_writes_nothing` asserts the
file is byte-identical before and after.

Scanning is a single streaming pass (`store/stream.rs`) over the file: it reads one frame header and
one frame body at a time and hands each decoded record to a sink. Nothing accumulates the file. The
three consumers differ only in what their sink keeps:

* `Journal::read` → `RecordsSink`: every record, for the in-memory `Log` (the reading API and the
  differential tests). Memory is proportional to the file, by construction of what it returns.
* `Journal::read_latest` (used by `DurableHost::recover`) → `LatestSink`: the last committed state
  and the pairing chain, discarding every payload a later commit replaced. Peak memory is a constant
  multiple of one decoded state — measured 5.52–5.58× from two records to a thousand, because the
  pass holds the encoded body, the state being decoded and the state it replaces, plus the decoder's
  own scratch; at 250 commits the read pass peaks at 19,552,141 bytes (5.52× the 3,540,248-byte
  state) and the host that adopts its result adds 55,757 bytes, 0.02× — and it does not grow with the
  number of records in the file.
* `Journal::open_for_append` → `PositionsSink`: only the two offsets and whether the last record is a
  dangling payload.

The sink enforces the pairing rules the in-memory `Log::recover` enforces — no orphan commit, no two
payloads before one commit, contiguous revisions (`CommittedChain`) — so the streaming reader and the
record reader refuse exactly the same sequences; `the_streamed_scan_agrees_with_the_log_at_every_truncation`
compares them at every byte offset of a real journal.

The look-ahead described below is the one place the streaming scan must go back: to answer "does a
frame follow this damage" it seeks to `damage + 1` and walks candidate offsets byte by byte, folding
a candidate body into the running checksum 64 KiB at a time and materialising it only once the
checksum matches. Its memory is fixed and its wall time is one seek-and-read per candidate offset,
proportional to the bytes after the damage — a damaged header cannot choose either the allocation
(by declaring a large body) or the bound (by being the last thing in the file).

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


The state is then handed to the identity protocol unchanged: `identity::recover_state` →
`identity::check` (store, spent lifetime, floor) → `identity::adopt` (fresh lifetime, spent ledger
extended) → `check_binding(history)`. The record-reading path reconstructs the same state through the
in-memory protocol — `Log { records }` → `Log::recover` (payload/commit pairing, contiguous
revisions, no orphan commit, no payload/commit revision mismatch, `Kernel::from_state`), which shares
`CommittedChain` with the streaming sink — and then applies the identical identity steps. Store,
incarnation and revision errors therefore have exactly the meanings they have in
`docs/recovery-contract-spec.md`; the file layer adds no second opinion about identity.

A journal that was created but never committed is `RecoverError::Empty`, not "recover at commit 0":
an interrupted bootstrap is visible as an empty store and must be re-bootstrapped deliberately.
`Journal::create` uses `create_new`, so that restart is not silent: it refuses a path that already
exists, and the operator decides whether the preamble-only file is discarded or kept as evidence.

## 6. Evidence: what is established where

The test suite separates three evidence classes. Do not read a claim out of one class as if it came
from another. Test and mutant counts are deliberately not stated in this document, because they
change with the suite: run `cargo test` for the suites named below, `./verify.sh` for the full
verification entry point, and `./mutants.sh` for §§6.4–6.5. The Lean 4 formal model covers abstract
block/frontier/reconciliation transitions; it does not cover `prepare`, views, epochs, or the
disk store described here, so no claim in this document rests on it.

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
| a checkpoint replaces the journal with the tip state | `compaction_replaces_the_journal_with_the_committed_state` |
| only the committed tip may be checkpointed | `a_checkpoint_of_any_state_but_the_tip_is_refused` |
| an interrupted checkpoint leaves the journal byte-identical and recoverable | `an_interrupted_compaction_leaves_the_journal_recoverable` |
| a failed directory sync after replacement is reported, and the journal still recovers | `a_replacement_whose_directory_sync_failed_is_reported_and_still_valid` |
| an append after a checkpoint lands in the replaced file | `an_append_after_compaction_lands_in_the_replaced_file` |
| the spent ledger and the floor survive a checkpoint | `compaction_keeps_the_spent_ledger_and_the_floor` |
| recovery after a checkpoint still writes nothing | `recovery_after_compaction_writes_nothing` |
| a stale checkpoint temporary file is removed before the next checkpoint | `a_stale_checkpoint_temporary_file_is_removed_before_the_write` |
| a candidate at the durable revision but in a different state is refused | `a_checkpoint_of_a_different_state_at_the_same_revision_is_refused` |
| an append after a failed directory sync completes it before it writes | `an_append_after_a_failed_directory_sync_completes_it_before_writing` |
| a reopened journal completes a pending directory sync before it acknowledges | `a_reopened_journal_discharges_the_directory_sync_before_it_acknowledges` |
| a floor record with trailing bytes is refused before it is read | `a_floor_record_with_trailing_bytes_is_refused_before_it_is_read` |
| the streaming reader and the record reader agree at every truncation | `the_streamed_scan_agrees_with_the_log_at_every_truncation` |
| the streaming reader refuses the same sequences as the log | `the_streamed_scan_refuses_the_same_sequences_as_the_log` |
| a checkpoint is verified only when it is exactly the tip | `a_checkpoint_is_only_verified_when_it_is_exactly_the_tip` |
| a damaged tail cannot make recovery allocate the length its header declares | `a_damaged_tail_cannot_make_recovery_allocate_its_declared_length` |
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

Cost is not a claim in this section. The suite establishes behaviour; the figures below were produced by `examples/store_scale.rs` in that run against the same workload on both
builds — peak bytes held during recovery, recovery latency, checkpoint duration and shrink ratio, this
build against the commit before it. In short: recovery peak fell from 699.91× the decoded state and
5.56× the file at 250 commits to 5.54× the state and 0.04× the file on a byte-identical journal, and a
checkpoint replaced that journal (445,964,182 bytes, 502 frames) with a tip that occupies 3,540,324
bytes on disk — the 36-byte preamble, the 16-byte payload header and its 3,540,248-byte body, and the
16-byte commit header and its 8-byte body, the same state this section elsewhere calls the
3,540,248-byte state — in 117.8 ms; at 500 commits the same build recovers a 3,156,839,057-byte journal at 5.52× its
12,578,248-byte state (0.02× the file), so the ratio is flat while the file grows. The same run
separates the multiple: `Journal::read_latest` alone peaks at 19,552,141 bytes (5.52×) and
`DurableHost::recover`, which adopts its result, at 19,607,898 bytes (5.54×), while the checkpoint
itself peaks at 27,976,878 bytes (7.90×). The exact-tip comparison added in round 4 reads the
committed payload once, in 64 KiB pieces, and is measured at 109.2 ms against 101.4 ms without it
at 250 commits, with the same peak. Those numbers are a
property of that build and workload in that run, not guarantees of the format; the bound they
illustrate is structural — a constant multiple of one decoded state, independent of file length.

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
| a checkpoint that cannot be written, synced or renamed leaves the journal untouched | `an_interrupted_compaction_leaves_the_journal_recoverable` |

### 6.3 Argued from the code, not proven by execution

These are guarantees that follow from the write and sync order, but this repository has no way to
take the page cache away: no `dm-flakey`, no device removal, no privileged namespace available
to the test run (`unshare` returns `EPERM`). They must not be cited as measured.

* **Structural exclusion across process death.** Exclusion is covered by recovery,
  compaction and truncation tests, but the real-process abort tests do not exercise
  an exclusion transaction. Crash survival of that transaction is not separately
  established by those tests.
* **Power-loss ordering.** Payload write + `sync_data` precede commit write + `sync_data`, so a
  power loss can only ever lose the tail (the newest commit or an uncommitted payload). Losing a
  commit while keeping its payload is the only degradation, and recovery discards it. This is an
  argument about the order of the calls, not an observation of a power failure.
* **File creation durability.** `Journal::create` syncs the file and its parent directory, so the
  name is durable on filesystems whose directory `fsync` has its POSIX meaning (ext4, XFS, btrfs).
  An ext4 mount is the target; a filesystem that ignores directory `fsync` would weaken
  this and is out of scope.
* **Frame atomicity.** A single `write` of a frame is *not* assumed atomic. A partial frame is
  handled as a damaged tail; what is assumed is that the CRC and length fields let a torn frame be
  recognised as torn rather than as a shorter valid frame. A one-in-2^32 checksum collision would
  break that, which is why the checksum is integrity and not authentication.
* **Cross-process exclusion.** The file store takes an exclusive, non-blocking `flock` on a
  `.lock` file beside the journal and holds it for the life of the handle. A second writer is
  refused with `StoreError::WriterBusy`. The lock is advisory: it stops writers that go through
  this crate, not another program that writes the file directly, and its behaviour on network
  filesystems has not been tested.
* **Acceptance moves the commit revision.** The durable host reports "nothing new became durable"
  when an accept left `commit_rev` where it was, and it checks that with `debug_assert!` — absent in
  a release build. The premise, that a commit reaching history always advanced the revision, is
  held by `every_accepted_commit_advances_the_commit_revision` in `tests/conformance.rs` rather than
  by a runtime branch: the branch would be unreachable by construction and therefore unkillable,
  which would make the mutant record claim more than the code does.

### 6.4 Established by removing a guard

A test that passes proves only that the code agreed with it. `mutants.sh` therefore disables one
guard at a time and requires the store suites to fail: the store mutants (`S1`–`S45`, `S49`, `S50`, `S52`)
cover the codec's canonicality rules, the preamble and frame checks, the append protocol and its
rollback, the recovery classification, the checkpoint replacement, the one-pass sink's pairing rules,
the floor and the recovery-compatible validity gate both recorders share — provenance and the
projection invariants as well (`S45`). `S49` disables the directory
sync a reopened journal still owes, `S50` lets the floor be decoded at whatever length the file has,
and `S52` removes the durable recorder's *call* to the shared gate, which the gate's own body mutant
`S43` cannot show: the gate can be intact while nobody asks it. The catching test for each is listed
in `docs/verification.md`; whether each is killed is decided by running `./mutants.sh`, not by a
count stated here.

The kernel-side mutants in the same round are: `S46` (two blocks may claim one order token),
`S48` (covered messages rebuild their block on every check, caught by `tests/projection_cost.rs`),
`S51` (the renderer rebuilds a block on every message,
caught by the two rendering bounds in the same file) and `S53` (loading a state skips the
projection gate, the recovery side of the same rule); `M60` (a refusal keeps the state it published
before it checked — `Kernel::accept` drops the rollback, caught by the conformance withdrawal test
driving the kernel directly, since the durable host stages a clone and cannot show it). The
duplicate-position rule lives at the gate as well as in the renderer: a state that would trip
`render_plan`'s duplicate-position check is already refused by `Kernel::from_state`, by the
recorders' gate and by `Kernel::accept`, and the rule stays pinned by `S46` and by
`recovery_refuses_two_blocks_that_claim_one_position`. The old anchor mutants `M36` and `S47`
are retired: there is no anchor rule to disable, because provenance order is not a render
position and two blocks may share a provenance anchor and still render (`docs/kernel-v2-contract.md`
D12; `docs/verification.md`). `render_plan` in `src/kernel/fold.rs` has only the
duplicate-position check; provenance/anchor order is explicitly not checked there. That
renderer check has no mutant of its own, for the same reason: no test can reach it with a
state the gate admits, so the omission is stated here rather than left to look like an
oversight.

What a kill does *not* prove: that the test failed for the reason the guard exists. Two mutants
worth naming are the ordering ones. `S16` removes the payload sync and `S17` the commit sync; both
are caught by the injected-fault tests that assert the specific `Injected` fault and the unchanged
kernel. `S30` writes the commit frame before the payload is durable — a mutation the read-back
tests catch twice over, because inverting the pair also changes the bytes on disk. The order of the
*calls* is therefore pinned by `a_payload_sync_failure_never_leaves_a_commit_behind`, which arms the
payload sync and the commit write together and asserts which of the two the pair reaches first; the
file contents alone cannot show that, because a rollback truncates the very prefix a dead process
would have left.

### 6.5 Bounded work, not bounded latency

Validating a covered message is a per-message check inside a per-block walk. Done naively it walks
the block's transitive sources once per covered message, so a single wide block makes the pass
quadratic in its own width — the kind of defect a functional test cannot see, because every such
test passes, only later. `tests/projection_cost.rs` measures allocations rather than time (a timing
bound is flaky under load, and the property is structural): a counting global allocator
brackets `Kernel::projection()` and `Kernel::render()` on a kernel holding one range-folded block,
and the tests assert a **growth ratio** between two widths, not an absolute count. The counter is
per thread, because the harness runs these tests in parallel and a process-wide counter let one
test charge another.

Caching each block's source set and walking it once gives, for projection, 35 allocations at width
64, 117 at 256 and 447 at 1024; the per-message walk gives 867, 11,637 and 178,623, roughly 174 per
message at the widest point. Rendering has the same shape and its own numbers: 101 at width 64, 331
at 256, 1,251 at 1024, against 920, 11,806 and 179,253 when the walk is rebuilt per message. `Kernel::projection` and
`Kernel::render` share nothing but the question, so each has its own cache and its own test:
rebuilding a block's source set per message is quadratic in `projection` and in rendering alike.
The bounds are deliberately loose (`wide < 6 × narrow` and `count < 32 × width`) so they
pin the shape of the algorithm, not the allocator's exact behaviour. `S48` re-introduces the
per-message walk in the validation pass, `S51` in the renderer, and both are killed.

What this does not prove: anything about wall-clock time or throughput — only that neither pass
multiplies by the width of the block it walks.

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
* **Compaction is manual.** Nothing decides when to checkpoint: `DurableHost::compact()` is the only
  trigger, and until it is called the journal is append-only and every commit is a full state. A
  store that never compacts has the growth profile of the pre-checkpoint rounds.
* **A checkpoint is a snapshot, not a segment rotation.** Compaction rewrites the journal as one
  payload/commit pair; there is no multi-segment log, no redo from an older checkpoint, and no
  history before the tip. Recovery can therefore only ever return the tip state (or the previous
  commit, for a torn commit); it cannot replay forward from an older snapshot.
* **Compaction holds more than one state in memory.** It encodes `tip`, writes it, then reads the
  temporary file back through `verify_checkpoint`, which holds the re-read bytes, decodes them to a
  `State` and materialises the records `scan()` returns. Measured at 250 commits, peak compaction
  memory is 27,976,878 bytes — 7.90× the 3,540,248-byte state, for a journal it replaces in about
  101–109 ms depending on whether the exact-tip comparison is part of the build.
  It bounds the *file*, not the state: a state that does not fit in memory is out of scope.
* **Recovery memory is a multiple of one state, not one frame.** The streaming scan keeps one frame
  body and one adopted state; the adopted state is the full decoded `State`, because the kernel needs
  it. Peak recovery memory is therefore a constant multiple of one decoded state — 5.52–5.58×
  measured from two records to a thousand, 5.52× for the read pass alone and 5.54× once the host
  adopts its result — independent of the number of commits the file holds. It is no longer
  proportional to file size, but it is not constant in store size either.
* **A lock, but no lease and no fencing token.** One live host owns a store through the writer lock,
  and a second is refused. Nothing takes the lock from a host that hangs while holding it.
  Compaction refuses to run for any state that is not the tip *this handle* sees, which is only
  meaningful for a single writer.
* **The floor is only as fresh as the host writes it.** A host that never calls `persist_floor`
  cannot detect a rollback; a host that calls it after every commit narrows the window to one commit.
  Losing the floor file means losing rollback detection, which is why a damaged floor is an error and
  not "absent".
* **fsync failure semantics of the device are assumed.** `sync_data` returning `Ok` is taken to mean
  the bytes are on stable storage; drives that lie about flush are outside the model.
