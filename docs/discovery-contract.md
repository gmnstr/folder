# Discovery contract — scopes, disclosure, identity, freshness

Status: Experimental / pre-1.0, verification-first. Normative for
`src/discovery.rs`. It defines the semantics *before* the code, and it is subordinate to
[`contract.md`](contract.md) (C1, C2, C3, C6) and to
[`kernel-v2-contract.md`](kernel-v2-contract.md).

## 1. What discovery is, and what it is not

Discovery answers "what does the current projection disclose about X, and what is
that thing?" It is a read: `search` and `recheck` take `&Kernel` and `&History`
and mutate nothing. It never accepts a proposal, never allocates a block, never
mints a commit, and never issues a view.

Discovery is **not** an observation surface over durable state, an index, a
ranking service, or a retrieval authority. It is a deterministic function of
(accepted state, history, query). There is no embedding model, no scoring, no
counter and no clock: two calls with the same inputs return equal results.

## 2. Disclosure scopes

Three scopes exist; two are implemented in this slice.

| Scope | Discloses | Status |
| --- | --- | --- |
| `Visible` | Exactly what `Kernel::render` produces: verbatim text of messages the projection shows, and the summary text of active blocks. | implemented |
| `BehindSummary(block)` | The material one tier beneath **one block the caller names explicitly**, and only while that block is active and currently disclosed. | implemented |
| `Retired` | Retired, invalidated and historical material. | **deferred — refused, never answered** |

`Scope::Retired` returns `Error::Unsupported`. It cannot be reached by widening a
query, changing a limit, or leaving a field empty. This is deliberate: historical
disclosure is optional under this contract, and
[`retrieval.rs`](../src/retrieval.rs) refuses a retired block because "a retired
block is provenance, not projection". Implementing a scope that resurrects
withdrawn text would be a disclosure decision, not a code decision, so the slice
refuses loudly and the operator decides later whether the scope should exist.

### Disclosure rules

- **DR1 — current means rendered.** `Visible` discloses the rendered projection,
  not the binding and not the block table. A message covered by an active block
  is not disclosed by `Visible`; the summary stands for it.
- **DR2 — summaries are disclosed as summaries.** A summary hit reports the
  summary text plus the block's provenance. The underlying text is not disclosed
  by `Visible`, even when the query matches it.
- **DR3 — one tier, on request.** Behind-summary disclosure requires the caller to
  name the block. Nested blocks stay folded: the material shows the direct
  sources verbatim and each nested block as one summary line — a block consumed by
  this one, or the block a `copy_of` frontier part stands on, which is retired into
  the rollup the decomposition replaced and so is never a *child* of the copy — which is
  `retrieval::Depth::OneTierUp`. `Depth::Full` remains a separate, explicit read
  and is not performed by `search`. Naming a block is necessary but not
  sufficient: the block must also *be* the summary the projection currently shows.
  An explicit `Disposition::retain` withdraws a message's coverage without
  retiring its block, so accepted state can hold an active block that the renderer
  no longer prints (`Kernel::check_accounting_state`: "a block that no disposition
  covers any more is inert"). Reading behind it would disclose material the
  projection does not stand for, so that request fails with
  `Error::NotDisclosed { block }` rather than answering.
- **DR4 — omission stays omitted.** An omitted message is not disclosed by any
  scope, and `Visible` does not disclose it as a gap either.
- **DR5 — appended-but-unfolded text is current.** A message the host appended
  after the last commit is rendered verbatim by the kernel, so it is disclosed by
  `Visible` as current material. The projection never drops an append.
- **DR6 — retired text is never current.** A retired block, and the messages it
  stood for, are not disclosed by `Visible` or by `BehindSummary`. The second
  fails with `Error::Unavailable`; the first simply does not produce a hit.
- **DR7 — a hit is a description, not a handle.** See §3.
- **DR8 — matching is literal.** Case-insensitive substring matching over the
  disclosed text. Ordering is projection order (messages and summaries as
  rendered). No scoring, no fuzzy matching, no ranking. An empty pattern is
  refused (`Error::EmptyQuery`) rather than matching everything.

## 3. Identity

Every result carries an `Address`:

```
Address { store, incarnation, epoch, history_rev, kernel_rev, target }
Target  = Message { id, seq } | Block { id, anchor, summary_version }
```

`Address` is descriptive: it says which store, which lifetime, which history
generation, which accepted revisions, and which message or block the hit was
taken from, in that store's own vocabulary. It has **no view field**, because a
view is the thing that turns identity into authorisation.

`MsgRef` and `BlockRef` are capabilities — "a capability over one message, bound
to … one presented view" (`MsgRef` in `src/kernel.rs`). A message ref's authority comes
from the view it names being recorded in accepted state. Discovery never issues a
view (`issue_view`, `issue_filtered_view`, `issue_render_view` all take `&mut self`
and write to `state.views` / `state.rendered`), so an `Address` assembled into a
`MsgRef` names a view that is not there, and `Kernel::validate_ref` refuses it
with `RefError::UnknownView`. Identity never authorises: C1 says so, and the test
`a_hit_does_not_validate_as_a_capability` pins it.

That guarantee is about messages, and it is a statement about what *asking* does —
not an access-control boundary. A `BlockRef` names no view: it names a block the
kernel would still describe, and `Kernel::block_ref` hands one to any holder of
`&Kernel` for any live block. A block hit's `Target::Block` carries exactly those
fields (store, lifetime, epoch, block id, anchor, summary version), so a caller can
assemble a `BlockRef` from it and `Kernel::validate_block_ref` accepts it while the
block is live — then refuses it with `RetiredBlock` once the block retires. Nothing
is disclosed there that the kernel had not already made available; what discovery
guarantees is that asking mints no capability and mutates no accepted state.
`a_block_hit_is_a_description_of_a_capability_not_a_sandbox` records that limit
rather than hiding it.

This is why a hit is not "a ref with the view stripped": the remaining fields are
a description of where the material was seen, and the caller must go back through
the kernel's proposal path — with a view it was legitimately given, or with a block
ref the kernel itself would hand out — to act. Discovery adds no authority to
either; it only reports where the material stands.

## 4. Freshness

`search` returns hits that are fresh at the instant they are returned. Freshness
is re-established later with `recheck(kernel, history, &found)`, which never
consults the revisions stored in the `Address` as a shortcut:

> An append advances `history_rev` and `kernel_rev`. It does not make older
> material stale. Comparing revision numbers would report a false stale for the
> most ordinary event in the protocol.

`recheck` re-derives the answer instead, in a fixed order that mirrors the
kernel's own check order (store → lifetime → epoch → identity → disclosure):

| Result | Meaning |
| --- | --- |
| `Fresh` | The target still exists with the same identity and order token, and the projection still discloses the same text at the same status. |
| `Foreign { witness, kernel }` | The hit belongs to another store or another host lifetime. It is not resolvable here at all (C1: an incarnation is not reused). |
| `Stale(StaleReason::Rewrite { expected, found })` | The history has a different epoch, so the witness's epoch no longer interprets. |
| `Stale(StaleReason::Reordered { .. })` / `ContentChanged(..)` | The same identity now carries different order or different bytes. |
| `Stale(StaleReason::SummaryReplaced { .. })` | A refold replaced the summary the hit quoted; the anchor did not move, so only the summary version exposes it. |
| `Stale(StaleReason::MaterialChanged { .. })` | The block no longer carries the same `at` or the same text. `at` is provenance metadata — the order token of the earliest message the block currently covers (`Rendered::Summary::at`) — not the summary's render position: summaries render in one leading append-ordered zone ahead of verbatim messages, ordered by `BlockId`, not by `at`. Withdrawing that earliest cover therefore changes the quoted `at` (the earliest covered message moves later): the block is still accepted, still `Shown`, but a hit quoting the earlier `at` is `Stale` rather than silently re-pointed. The block's provenance anchor (`first_seq`, the earliest token its material reaches transitively) is a different number and is not what a hit quotes. |
| `Invalidated(Invalidation::Retired { .. })` | The block is retired (unfolded, or consumed by a parent). Terminal. |
| `Invalidated(Invalidation::Absent { .. })` | The identity is absent from the current history, or the block is absent from accepted state (`search` names that case `Error::Unknown { block }`). Absence is reported, never resolved to a neighbour: no implicit snapping or ancestor substitution (contract §5). |
| `DisclosedDifferently(Disclosure)` | The material is intact but the projection now shows it differently: `Summarised(block)`, `Omitted(reason)`, `Shown`, or `Hidden` — a block whose coverage was withdrawn is accepted state but not current display, so nothing is disclosed behind it and `search` names that case `Error::NotDisclosed { block }`. This is not staleness — a message that became a summary is still the same message. |
| `Unverifiable(ProjectionError)` | The accepted projection does not render for this `(kernel, history)` pair, so neither "shown" nor "hidden" is established. A render failure is not evidence about disclosure and is never reported as `Hidden`: the failure stands on its own. This is reachable without corruption — an unreconciled rewrite whose epoch already matches the `Address` epoch fails `render` with `StaleEpoch`, even though it passes the epoch fence above. |
| `Unbound(BindError)` | The hit cannot be called current against this `(kernel, history)` pair: the host's history no longer binds to the kernel. A block hit quotes material the kernel recorded at fold time — the summary, or the sources `retrieval` replays — not bytes re-read from the history; a message hit quotes the history's bytes but reports a disclosure that comes from accepted state. Either way the pairing is what makes the answer current, so the reason is the binding failure (`PrefixDiverged`, `HistoryRegressed`, `EpochDiverged`, …), never that the disclosed text changed. For a block hit `ContentChanged` is deliberately unavailable — those bytes never came from the history — and for a message hit it is reached first, so a divergence at the hit's own identity is still `ContentChanged`. |

Two of those reasons are fail-closed guards rather than demonstrable states.
`Reordered` and `MaterialChanged` cannot be built through this crate's own history
API: `History::rewrite` opens a new epoch (so the epoch fence answers first),
`append` never moves an earlier order token, and a block's anchor, sources and
children are fixed at creation (a consumed child is retired, and a retired block
cannot be refolded). They remain because `Kernel::validate_ref` keeps the same two
fences (`RefError::OrderChanged`, `RefError::AnchorMoved`) for a host-supplied
history that disagrees with the one the kernel is bound to — discovery reports
that disagreement instead of guessing `Fresh`.

Unfolding is reversible, so `DisclosedDifferently(Summarised(b))` followed by an
unfold returns `Fresh` again for the same `Found`. That round trip is a test.

`recheck` answers about one hit, and both kinds ask the same two questions in a
fixed order: was this hit's own identity disturbed, and does the history still bind
to the kernel at all? A message hit first compares its own bytes and order token
against the history's entry — a divergence *there* is `ContentChanged` or
`Reordered` — and only then, with its own identity intact, runs
`Kernel::check_binding`, because the disclosure it reports (`Shown`,
`Summarised`, `Omitted`) is read from accepted state and is only current while that
state still describes the history in hand. A block hit never read those bytes: its
material is fold-time, so it runs `Kernel::check_binding` after the projection
renders and reports `Unbound` when the host's history has diverged anywhere. An
append leaves the prefix intact and therefore keeps every hit `Fresh` — the fence
separates "the history moved on" from "the history no longer says what the kernel
is bound to".

A precondition this contract relies on but does not enforce: the store's
freshness fence is only as strong as the rollback floor the host persists. A
store opened in fencing-only mode (`RecoveryPoint::fencing_only` in
`src/identity.rs`) carries no rollback floor, so the freshness check in
`identity::check` that would reject a stale incarnation is skipped there; and
the floor is advanced by an explicit host call to `DurableHost::persist_floor`
in `src/store/host.rs`, not automatically by
`accept`, so a host that never calls it leaves `recovery_point` reporting the
live commit revision rather than a durable floor. Discovery answers are bound to
the `(kernel, history)` pair in hand; recovery fencing is the store layer's
contract (`docs/recovery-contract-spec.md`) and is only incidentally exercised
here.

## 5. Inspection surface

A hit carries, without a second call:

- **scope** (`Scope`) and **status** (`Current`, `Summarised`, `Source`);
- **identity** (`Address`: store, lifetime, epoch, revisions, target token) — for a
  block hit the anchor is `Rendered::Summary::at`: the order token of the
  earliest message the block currently covers. `at` is provenance metadata,
  not a render position — summaries render in one leading append-ordered zone
  ahead of verbatim messages, ordered by `BlockId`, not by `at` — and not the
  block's provenance order. So a hit and `recheck` read the same number from
  the same place. `Rendered::Summary` also carries `first_seq`, the smallest
  token in the block's transitive provenance; that answers "what does this
  summary stand for" and is deliberately a different question from which
  message the block currently covers first, so it never becomes an `Address`
  token. A hit therefore quotes the `at` token above, and no
  lookup failure can be mistaken for a block that does not exist: a block the
  projection does not show is `Error::NotDisclosed { block }`, never
  `Error::Unknown`;
- **provenance** for block hits (`Provenance { tier, covers, children, depths }`)
  — the tier rung, every message the block transitively stands for, the child
  blocks it consumed, and the retrieval depths that remain available for it;
- **disclosed text** — exactly the bytes the hit stands for, which is also what
  `recheck` compares against.

Compressible regions relative to a policy, and budget estimates, are not part of
this slice: `policy::next_fold` answers the first and `budget::estimate_tokens`
the second, both already published and neither touched here.

## 6. Source validity limits (explicit non-claims)

- Behind-summary text is the block's **recorded** source material, as committed at
  fold time. Discovery proves it is disclosed under a block that is active in the
  current epoch and bound to the current history; it does not re-read the message
  bytes from history and compare them. A message hit reports `ContentChanged` when
  history and the hit disagree; a block hit reports `Unbound` when the history no
  longer binds, because its bytes never came from there.
- Behind-summary text is the material **one tier up**. It does not prove
  completeness of deeper material, and nested blocks appear as summaries by
  design.
- A hit does not prove the material is still true, useful, or safe to send to a
  model. It records what the accepted projection disclosed and what that stood
  for — nothing about the world. This is contract §6's "a hit is not authority to
  mutate a block nor proof source content remains valid in the current binding".
- A hit confers no authority that the kernel had not already given. It carries no
  view id, so a `MsgRef` fabricated from a message hit fails
  `Kernel::validate_ref` (`UnknownView` for an id never minted, `NotInView` for a
  recorded view the message was folded out of). A block hit is different in kind: a
  `BlockRef` names no view, and the hit's `Target::Block` repeats exactly the fields
  `Kernel::block_ref` already gives to any holder of `&Kernel`, so assembling one
  from a hit validates while the block is live and dies with it. Discovery is not a
  sandbox; what it guarantees is that asking a question mints no capability and
  mutates no state.
- `Visible` runs `check_binding` first and refuses (`Error::Unbound`) when the
  host's history diverged. A refused search discloses nothing.

## 7. Block inspection

`search` answers "what matches this pattern". Inspection answers the complementary
question: "what is this block?" — its structural status, its tier, what it
stands for, what remains readable from it — without disclosing text the projection
does not stand for.

```
inspect(kernel, history, block: BlockId) -> Result<Inspection, Error>
```

`block` is the id a block hit carries in `Target::Block { id, .. }`; a message hit
names no block.

### Outcome order

Inspection applies the same fences, in the same order, that `recheck` applies to an
existing hit, so the first failing fence names the reason:

1. the block is absent from accepted state → `Error::Unknown { block }`;
2. the block is retired → `Error::Unavailable { block, retirement }` (§2 DR6). The
   retirement is the block's terminal status — `Unfolded`, or `Consumed(parent)` —
   and no tier, coverage, child list or summary text is returned with it;
3. the projection does not render → `Error::Unrenderable(ProjectionError)`; an
   unreconciled rewrite fails here with `StaleEpoch`, the same state `recheck`
   answers with `Unverifiable`;
4. the host's history no longer binds → `Error::Unbound(BindError)`;
5. the block has no anchor to name → `Error::Unanchored { block }`. This is an
   invariant break, not a disclosure verdict: a fold with neither sources nor
   children is refused as `Defect::EmptySources` and `State::check_recoverable`
   re-checks accepted state, so every accepted block stands somewhere. The case is
   named so inspection cannot substitute a token no block stands at;
6. the projection shows no summary slot for the block → `Ok`, disclosed as
   `Hidden`;
7. otherwise → `Ok`, disclosed as `Shown`.

Only 6 and 7 return an `Inspection`. Every refusal discloses nothing, and 1–5 run
before any field is read out.

### What an inspection carries

| field | meaning |
| --- | --- |
| `address` | the same descriptive `Address` a hit carries, with `Target::Block { id, anchor, summary_version }` and no view field (§3). When the summary is shown the anchor is `Rendered::Summary::at` (the earliest message the block currently covers — provenance metadata, not the summary's position in the leading zone); when it is not shown there is no such `at`, so the block's provenance anchor (its first transitive source, the number `Kernel::block_ref` would report) stands in — a fallback token, not a position. There is no default token at all: a block with neither is `Error::Unanchored { block }`. |
| `disclosure` | `Shown` when the render plan emits a summary slot for this block, `Hidden` when it does not. A block is never `Omitted`: omission is about messages (§2 DR4). |
| `tier` | the block's tier rung (`Block::tier`). |
| `covers` | every message the block transitively stands for — the same set `Provenance::covers` reports, from `Kernel::transitive_sources`. |
| `children` | the blocks it consumed, as recorded in `Block::children`. A `copy_of` frontier part consumes nothing: its provenance sits in `Block::copied`, it is absent here, and its material still appears in `covers` and in the one-tier read. |
| `depths` | the retrieval depths the *current projection* makes available for this block: `[OneTierUp, Full]` when `Shown`, empty when `Hidden`. A hidden block is refused by `Scope::BehindSummary` with `Error::NotDisclosed` (§2 DR3), so naming a depth would advertise a read the disclosure rules refuse. Capability reported, never performed. |
| `hit` | `Some(Found)` exactly when `disclosure` is `Shown` — a summary hit (`Scope::Visible`, `Status::Summarised`) quoting the block's recorded summary. `None` when `Hidden`. |

**DR9 — inspection reports structure, never undisclosed text.** Inspection names a
block explicitly, which is DR3's precondition, but naming is not sufficient there
either: when an explicit `Disposition::retain` has withdrawn the block's coverage,
the block is accepted state while the projection prints its messages verbatim and no
summary slot stands for it. Inspection still reports the structure — tier, covered
identities, children — because those are identities, not bytes, and they are the same
fields `Kernel::block_ref` and `Kernel::transitive_sources` already give any holder of
`&Kernel`. It does not report the summary: `hit` is `None`, so there is no `Found` to
read text from. For the same reason `depths` is empty rather than a promise: the
search path refuses `BehindSummary` for a block the projection does not show, so no
depth is currently reachable and none is advertised.

### Freshness

`inspect` is a read taken at one instant and is fresh when returned, exactly like a
search hit. An inspection does not age: age its material by rechecking the hit it
carries — `recheck(kernel, history, inspection.hit.expect(..))` applies §4 unchanged,
including the retired → `SummaryReplaced` → `Unverifiable` → `Unbound` → `Hidden` →
anchor → text order. A `Hidden` inspection carries no hit, so there is nothing to
recheck; inspect again and compare `disclosure`, `tier`, `covers` and `children`.

### Parent relation

A block records its children; it never records its parent. The parent relation is
the child's terminal status, `Retirement::Consumed(parent)`, reported by
`Error::Unavailable`. An active block therefore has no parent — consumption retires
the child, so "active and consumed by someone" is not a state accepted state can
hold — and inspection does not synthesize a `parents` field from a reverse scan,
because that would report a relation the kernel does not record.

### Non-claims

Inspection proves what the accepted projection and the block table say. It does not
re-read the bytes the block stands for, does not perform `Depth::Full`, does not
prove the summary is faithful to its sources (summaries are untrusted data), and
confers no authority beyond §3 and §6: asking mints no view, no commit and no
capability.

## 8. Structural status

`status(kernel, history) -> Result<StructuralStatus, Error>` describes the shape of
the current projection and the block table in one read. It answers "what shape is
the context in", never "what does it say": it quotes no block's text and discloses
nothing a hit would not.

### Outcome order

1. the accepted state does not render → `Error::Unrenderable(ProjectionError)` — an
   unreconciled rewrite fails here with `StaleEpoch`, the state `recheck` calls
   `Unverifiable`;
2. the host's history does not bind → `Error::Unbound(BindError)`;
3. otherwise → `Ok(StructuralStatus)`.

Rendering comes first for the same reason it does in `inspect` and `recheck`: the
projection is what a status counts, so a projection that cannot be produced has no
counts to report. `Unbound` is the different case where the projection rendered but
the pairing is broken.

`search` fences in the opposite order — `check_binding` before `render` (§2) — and
that is deliberate rather than an inconsistency: a query against a history that no
longer binds has nothing current to search, and `render` only refuses a stale epoch,
so a prefix that changed without advancing the epoch would otherwise be searched
before it was refused. A status has no query to answer, so it counts first and
fences second.

### What a status carries

| field | meaning |
| --- | --- |
| `address` | `store`, `incarnation`, `epoch`, `history_rev`, `kernel_rev` — the same identity context a hit carries (§3), taken from accepted state and carrying no target and no view |
| `projection_slots` | how many slots `Kernel::render` produces for the current projection: messages printed verbatim plus summaries |
| `blocks` | accepted blocks by disclosure — `shown` when the projection emits a summary slot for the block, `hidden` when the block is accepted and no slot stands for it (§7), plus `retired_unfolded` and `retired_consumed` for the two terminal retirements |
| `tiers` | accepted (non-retired) blocks per tier rung, ascending — the compression structure that exists now. A rung with no block is absent rather than reported as zero |

**Retired blocks are counted, never described.** The counts name no summary, no
cover set and no child list, so DR6 holds: historical material stays undisclosed. A
count is not disclosure in the §3 sense either — it is a property of accepted state
that any `&Kernel` holder derives from `state().blocks`.

### Freshness

A status is a read taken at one instant and is fresh when returned. It carries no
hit, so there is nothing to `recheck`: take a new status and compare, or recheck the
individual blocks through `inspect`/`recheck` (§4, §7).

### Non-claims

No compressible-region policy (`policy::next_fold`) and no budget or token estimate
(`budget::estimate_tokens`) is reported: both are deferred beyond this contract, and
a token figure here would be the named-estimator question this contract does not
answer.
No ranking, no index, no per-message enumeration, no view or ref minted, and no
authority beyond §3 and §6.

## 9. Acceptance mapping

| requirement | where |
| --- | --- |
| scopes and disclosure rules defined before code | this document, §2 |
| results identify scope, status, typed identity, provenance | `Found`, §5 |
| distinguish current from historical/invalidated | §2, §4 (historical: refused) |
| results do not confer mutation capability | §3 |
| results do not mutate accepted state | §1; `discovery_is_a_read` |
| resolve through the hierarchy | `BehindSummary` + `Provenance.covers/children` |
| stale/unavailable references fail explicitly | §4, `Error::Unavailable`, `Error::NotDisclosed` |
| deterministic lexical search, no index | §2 DR8 |
| inspect provenance, tier, coverage, relationships, status, depths | §7 `Inspection` |
| inspection discloses no material the projection does not show | §7 DR9; `a_block_the_projection_does_not_show_is_inspected_without_its_summary` |
| inspection is a pure read that mints no view or ref | §7; `inspection_is_a_read_that_mints_nothing` |
| status for compression structure and existing blocks | §8 `StructuralStatus` |
| structural status is a pure read | §8; `status_is_a_read_that_mints_nothing` |
| no policy or budget exposure (deferred) | §8 non-claims |
| tests: empty, stale, invalidated, disclosure boundaries | `src/discovery.rs` test module |
