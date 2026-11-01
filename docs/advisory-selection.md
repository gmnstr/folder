# Advisory selection beyond the oldest prefix

**Status:** Phase 3 slice, additive. It changes no kernel rule, no contract file and no
committed API. `src/policy.rs` is untouched, and `next_fold` still means exactly what
`docs/compression-slice.md` says it means.

## What this slice is for

`policy::next_fold` answers one question: may the *oldest contiguous run* of the
projection be replaced by a summary? That is a useful default and a poor ceiling. A
projection that already starts with an accepted block, or that carries pinned material
near the front, has older foldable material further in, and a host that wants to release
that material had to reimplement the safety rules itself.

`src/selection.rs` answers the wider question — *which span of this projection is worth
replacing* — and returns it as advice. It is deliberately not a second policy engine, and
it does not replace `next_fold`: a host that wants the prefix strategy keeps calling
`next_fold`, and nothing in this module is mandatory.

## The shape of the answer

```rust
let view = kernel.issue_render_view(&history)?;                 // what the model saw
let sel  = selection::select(&kernel, &history, &view, &SelectionPolicy::default())?;
if sel.staleness(&kernel, &history).is_fresh() {
    let base = kernel.issue_view(&history)?;                     // a View, not a RenderView
    let def  = sel.proposal(ProposalId::next(), base, "summary text")?;
    let p    = kernel.prepare(&history, def)?;
    kernel.accept(&history, &p)?;                                // the kernel still decides
}
```

`Selection` is inert. `select` reads a kernel, a history and a frozen `RenderView` and
returns a value; it prepares nothing, reserves nothing, mutates nothing (pinned by
`tests/policy.rs::the_policy_never_touches_the_kernel`). `SelectedSpan` carries the text
the span replaces, an estimated release, and the refs the projection showed, so a host can
write a summary without recomputing the span and disagreeing with itself.

## Rules `select` applies

One span at a time, left to right. Each rule below refuses the candidate silently — the
selection simply carries no span, matching `next_fold` returning `None`. There is no
snapping, widening or neighbour expansion.

| rule | why | kernel counterpart it avoids |
| --- | --- | --- |
| the last `keep_recent` **slots** are never proposed | they are the context the model is still working with | — |
| the span is a stretch of the **history**, not a run of slots | endpoints are order tokens, and every message between them belongs to the span | `RangeError::NotContiguous` |
| a summary slot ends a run | a span cannot carry a block, and rollups are not produced here | `RangeError::UnnamedBlockInSpan` |
| every member of every group it touches lies inside it, at both edges | a group is indivisible | `RangeError::BoundarySplitsGroup` |
| no message in the span already carries an accepted cover | coverage would be spent twice | `RangeError::OverlapsCommitted` |
| at least `min_covered` messages | a one-message summary saves nothing | — |

The pinned case is the one worth naming. A covered-but-retained message still reaches the
model, so restating it as a plain cover would drop material the host asked to keep.
`select` refuses such a span instead, and `tests/policy.rs::a_pinned_message_is_refused_and_still_renders`
proves the message survives the refusal and that a span stepping around it is still legal.
Restating a pin as a *pinned* cover is deferred; a message retained without any cover is
indistinguishable from never-bound material and is ordinary to summarise.

## Binding, and whose job the check is

A `Selection` records the render view it was planned from, that view's epoch and history
revision, and every message in the binding at planning time. `Selection::staleness`
reports the first of those that moved.

Three things are true at once here, and they are easy to conflate:

1. **The kernel does not check the projection binding.** `ProposalDef::base_view` names a
   `View`; a render-view id is rejected with `Defect::UnknownBaseView`
   (`tests/policy.rs::a_render_view_is_not_a_base_view`). So the binding is advice the
   caller must act on, and this document does not claim more.
2. **The kernel fences what it does own.** `prepare` stamps the revision that exists
   *now*, and `accept` revalidates the whole plan against it — `StaleHistory`,
   `UnknownBaseView`, or a range/coverage rejection. A plan assembled from a stale
   selection therefore fails through the ordinary path; it does not need this module.
3. **A kernel revision alone is not staleness.** An independent commit may land between
   planning and `prepare` without touching the span, and refusing that case would forbid
   exactly the independent-block work this layer exists to allow. `Selection` therefore
   carries no `kernel_rev`; only a moved epoch, a moved history revision, or a view the
   kernel no longer holds invalidates the span
   (`a_selection_reports_the_movement_it_cannot_prevent`).

`select` refuses an already-stale projection up front — `SelectionError::StaleView` on an
epoch mismatch, `SelectionError::StaleRevision` on a revision mismatch — so a plan is
never produced from material the history has left behind.

## Tiers and children

A span over messages proposes `tiers::SUMMARY`. Hierarchical selection — children,
rollups, tier progression — is not produced here. The kernel already validates a declared
child list and enforces tier non-descent for proposals that supply one; this module simply
declares no children. `SelectionPolicy` and `SelectedSpan` stay open to a children field
in a later slice without changing `select`'s contract.

## Non-claims

- **No acceptance authority.** Nothing here is enforced; a host or model that prefers a
  different span expresses it as its own `ProposalDef`. `select` choosing a span is not a
  kernel decision.
- **No summarisation.** The summary is the host's. `estimated_release` is produced by the
  named estimator in `src/budget.rs` — a threshold signal, never a provider-accurate token
  count, and never a claim about what a summary will cost.
- **No minimum-benefit ranking and no budget-aware selection.** Both need a summary and an
  identified estimator, so both belong to a later slice.
- **One span per call.** Multiple independent spans, pinning and refold eligibility are
  deferred.
- **No new kernel behaviour.** Multi-block plans and interior spans were already accepted
  by the kernel; this slice only makes them proposable without reimplementing the rules in
  every host.
