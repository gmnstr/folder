# Discovery contract — scopes, disclosure, identity, freshness

Status: Phase 2 slice 1 (row 2 of [`roadmap.md`](roadmap.md:15-21)). Normative for
`src/discovery.rs`. It defines the semantics *before* the code, as
[`roadmap.md`](roadmap.md:55-80) requires, and it is subordinate to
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
query, changing a limit, or leaving a field empty. This is deliberate: the
roadmap makes historical disclosure optional, and
[`retrieval.rs`](../src/retrieval.rs) refuses a retired block because "a retired
block is provenance, not projection". Implementing a scope that resurrects
withdrawn text would be a disclosure decision, not a code decision, so the slice
refuses loudly and the operator decides later whether the scope should exist.

### Disclosure rules

- **D1 — current means rendered.** `Visible` discloses the rendered projection,
  not the binding and not the block table. A message covered by an active block
  is not disclosed by `Visible`; the summary stands for it.
- **D2 — summaries are disclosed as summaries.** A summary hit reports the
  summary text plus the block's provenance. The underlying text is not disclosed
  by `Visible`, even when the query matches it.
- **D3 — one tier, on request.** Behind-summary disclosure requires the caller to
  name the block. Nested blocks stay folded: the material shows the direct
  sources verbatim and each nested block as one summary line, which is
  `retrieval::Depth::OneTierUp`. `Depth::Full` remains a separate, explicit read
  and is not performed by `search`. Naming a block is necessary but not
  sufficient: the block must also *be* the summary the projection currently shows.
  An explicit `Disposition::retain` withdraws a message's coverage without
  retiring its block, so accepted state can hold an active block that the renderer
  no longer prints (`Kernel::check_accounting_state`: "a block that no disposition
  covers any more is inert"). Reading behind it would disclose material the
  projection does not stand for, so that request fails with
  `Error::NotDisclosed { block }` rather than answering.
- **D4 — omission stays omitted.** An omitted message is not disclosed by any
  scope, and `Visible` does not disclose it as a gap either.
- **D5 — appended-but-unfolded text is current.** A message the host appended
  after the last commit is rendered verbatim by the kernel, so it is disclosed by
  `Visible` as current material. The projection never drops an append.
- **D6 — retired text is never current.** A retired block, and the messages it
  stood for, are not disclosed by `Visible` or by `BehindSummary`. The second
  fails with `Error::Unavailable`; the first simply does not produce a hit.
- **D7 — a hit is a description, not a handle.** See §3.
- **D8 — matching is literal.** Case-insensitive substring matching over the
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
to … one presented view" (`src/kernel.rs:79-91`). A message ref's authority comes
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
| `Stale(StaleReason::MaterialChanged { .. })` | The block no longer stands at the same position or for the same text. "Position" is the token the projection emits for the summary, which the kernel derives from the block's first transitive source (`Kernel::block_anchor`) — so withdrawing one cover does *not* move it: the retained message prints verbatim, the summary still names the same token, and earlier hits stay `Fresh`. |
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

## 5. Inspection surface

A hit carries, without a second call:

- **scope** (`Scope`) and **status** (`Current`, `Summarised`, `Source`);
- **identity** (`Address`: store, lifetime, epoch, revisions, target token) — for a
  block hit the anchor is the order token the **render plan itself emitted** for
  that summary (`Rendered::Summary::first_seq`), not a second derivation. The kernel
  derives that token from the block's first transitive source, so a hit and
  `recheck` read the same number from the same place. A hit therefore quotes the
  position the model saw, and no lookup failure can be mistaken for a block that
  does not exist: a block the projection does not show is
  `Error::NotDisclosed { block }`, never `Error::Unknown`;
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

## 7. Acceptance mapping

| roadmap requirement | where |
| --- | --- |
| scopes and disclosure rules defined before code | this document, §2 |
| results identify scope, status, typed identity, provenance | `Found`, §5 |
| distinguish current from historical/invalidated | §2, §4 (historical: refused) |
| results do not confer mutation capability | §3 |
| results do not mutate accepted state | §1; `discovery_is_a_read` |
| resolve through the hierarchy | `BehindSummary` + `Provenance.covers/children` |
| stale/unavailable references fail explicitly | §4, `Error::Unavailable`, `Error::NotDisclosed` |
| deterministic lexical search, no index | §2 D8 |
| tests: empty, stale, invalidated, disclosure boundaries | `src/discovery.rs` test module |
