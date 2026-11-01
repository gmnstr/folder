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
let base = kernel.issue_view(&history)?;                         // a View, not a RenderView
let def  = sel.proposal(&kernel, &history, ProposalId::next(), base, "summary text")?;
let p    = kernel.prepare(&history, def)?;
kernel.accept(&history, &p)?;                                    // the kernel still decides
```

`proposal` refuses a selection whose span no longer describes the projection in front of it
(`SelectionError::Stale`), so there is no plan to submit in that case — the check is on the
way out, not an optional step a caller can forget.

`Selection` is inert. `select` reads a kernel, a history and a frozen `RenderView` and
returns a value; it prepares nothing, reserves nothing, mutates nothing (pinned by
`tests/policy.rs::the_policy_never_touches_the_kernel`). `SelectedSpan` carries the text
the span replaces, an estimated release, and the refs the projection showed, so a host can
write a summary without recomputing the span and disagreeing with itself.

The source is carried twice, deliberately. `source_text` is the newline join of the covered
contents — exactly what the kernel compares a summary against, so it must stay that — and
`sources` is one `SourceMessage` per covered message with its identity, sequence, group and
content. The join is not a boundary record: a message containing a newline is indistinguishable
there from two messages, which `a_newline_inside_a_message_is_not_a_message_boundary` pins by
building two histories whose spans join to `"alpha\nbeta\ngamma"` and differ only in `sources`.
`a_span_keeps_each_message_identity_and_group` pins the structured form against the history's
own ids, seqs and groups.

## Rules `select` applies

One span at a time, left to right. Each rule below refuses the candidate — the selection
carries no span for it, matching `next_fold` returning `None` — and the run is then retried
shorter: every contiguous window of the run, longest first and leftmost first within a
length. A refusal is local, and it need not sit at an edge: refused material at the head of a
run does not take the foldable material behind it with it, a group that crosses the recent
tail does not take the material in front of it, and material refused at both ends is still
reachable through the window between them. Nothing is ever snapped or widened to absorb a
refusal — every retry drops messages, none adds them.

| rule | why | kernel counterpart it avoids |
| --- | --- | --- |
| the last `keep_recent` **slots** are never proposed | they are the context the model is still working with | — |
| the span is a stretch of the **history**, not a run of slots | endpoints are order tokens, and every message between them belongs to the span | `RangeError::NotContiguous` |
| a summary slot ends a run | a span cannot carry a block (`rollup()`, below, is the separate path that folds blocks) | `RangeError::UnnamedBlockInSpan` |
| every member of every group it touches lies inside it, at both edges | a group is indivisible | `RangeError::BoundarySplitsGroup` |
| no message in the span already carries an accepted cover | coverage would be spent twice | `RangeError::OverlapsCommitted` |
| no live block lies wholly inside the span | a restored block still stands even though no accounting entry points at it | `RangeError::UnnamedBlockInSpan` |
| at least `min_covered` messages | a one-message summary saves nothing | — |

The pinned case is the one worth naming. A covered-but-retained message still reaches the
model, so restating it as a plain cover would drop material the host asked to keep.
`select` refuses such a span instead, and `tests/policy.rs::a_pinned_message_is_refused_and_still_renders`
proves the message survives the refusal and that a span stepping around it is still legal —
which is also what the retry provides: `a_pinned_message_at_the_head_of_a_run_does_not_starve_the_rest_of_it`
shows the intact group behind the pin being proposed and committed. Restating a pin as a
*pinned* cover is deferred; a message retained without any cover is indistinguishable from
never-bound material and is ordinary to summarise. The retry is what keeps that local in both
directions: `a_group_cut_by_the_recent_tail_does_not_starve_the_prefix` shows the material in
front of a group that crosses the recent tail being proposed and committed on its own.

A pin never sits *inside* a run, which is worth saying because it explains what the retry is
actually for. A block renders a summary slot at the position it stands for, and a summary
slot ends a run — so the run a pin is in ends immediately behind it, and a covered message
that is not retained does not render at all. The block whose text came back inline is the
opposite case: it renders no summary slot, so it leaves one run standing and refuses spans
inside it. `material_between_two_refusals_is_still_proposed` is built on exactly that: a
restored block over messages one and two, a group across the recent tail, and messages two
through five legal in between — no prefix and no suffix survives both refusals, but the
window does, and shrinking from the ends alone would have proposed nothing.

Trying every window is quadratic in the run — that is the price of a local refusal, and it is
paid deliberately. What is *not* paid per window is the history: the run is indexed once, before
the first window is tried, into the history position of each slot, the extent of each group, and
a running count of how many slots were located at all, so "are these slots contiguous in the
history?" is a constant-time question with no history scan behind it. Two things have to hold,
not one: every slot of the window has to be a message the history holds, and the first and last
have to be exactly `len - 1` apart. The first is not implied by the second — a slot the history
does not hold shifts neither end — and `a_window_is_not_proved_by_its_endpoints_alone` pins it
with a projection that names a message the history does not contain. A window that passes both
questions is then read once for its own messages — groups, coverage, the summary — and once more
against the live blocks, so the worst case is cubic in the run rather than cubic in the run *and*
the history, and it is reached only by a run whose every window is examined to the end. Deciding
that a run of a thousand slots with every other message dropped has no span is the cheap case:
those windows are refused by the contiguity question alone.
`a_sparse_projection_has_no_span` is the behavioural guard at that size — it asserts the answer,
not a duration; the cost was measured once, in
`docs/evidence/2026-11-01-ct104-selection-index.md`.

The restored-block rule is the mirror image: the block's text is back inline, the accounting
points at nothing, and the message-level cover check therefore cannot see it — but the kernel
still refuses a span containing the block, so the span is refused here on the block's own
extent instead. A span that overlaps only *part* of such a block is left to the kernel, which
allows it (`check_span_blocks` refuses only a block that lies wholly inside the span);
`a_restored_block_is_never_inside_the_proposed_span` pins both halves of that.

This is the one rule freshness does not cover, and it is worth being exact about. `MaterialMoved`
compares the accepted disposition of each *covered message*; a block standing inside the span
without any of its messages in it changes none of those entries, so `select` was right when it
looked, the selection stays `Fresh`, and `proposal` — which asks only freshness — returns a plan
the kernel then refuses with `RangeError::UnnamedBlockInSpan`. Freshness is about the material,
not about what stands on top of it. The refusal is the kernel's job and it happens at `prepare`,
before anything is committed.

## Binding, and whose job the check is

A `Selection` records the render view it was planned from, that view's epoch and history
revision, and the accepted disposition of every message in the span it proposes — not of every
message in the binding. `Selection::staleness` reports the first of those that moved, and
`Selection::proposal` runs the same check before it builds a plan.

Four things are true at once here, and they are easy to conflate:

1. **The kernel does not check the projection binding.** `ProposalDef::base_view` names a
   `View`; a render-view id is rejected with `Defect::UnknownBaseView`
   (`tests/policy.rs::a_render_view_is_not_a_base_view`). The binding is advice to the kernel.
2. **The kernel fences what it does own.** `prepare` stamps the revision that exists *now*,
   and `accept` revalidates the whole plan against it — `StaleHistory`, `UnknownBaseView`, or
   a range/coverage rejection. A plan assembled from a stale selection therefore fails through
   the ordinary path; it does not need this module.
3. **The kernel cannot see a dropped message.** A newer commit that omits material inside the
   span leaves no cover behind, so `RangeError::OverlapsCommitted` does not fire and `prepare`
   accepts a plan that quietly stands the omitted message again. This is the gap the
   accounting binding closes: the span records what each message was accounted when it was
   planned, and a message whose accounting changed is `SelectionStaleness::MaterialMoved` —
   named with the message, its planned disposition and the one found now
   (`a_commit_that_omitted_selected_material_is_refused_before_planning`). A pinned message is
   named the same way rather than discovered at `prepare`
   (`a_commit_that_pinned_selected_material_is_named_before_the_kernel_is_asked`).

   The guarantee is `proposal`, not `prepare`. A caller that builds a plan by hand — or
   skips `Selection::proposal` and goes straight to `prepare` — can commit the resurrection
   of an omitted message, because the omission moves no fence: the epoch stays, the history
   revision stays, and a plain cover over dropped material is not an overlap. Nothing below
   the policy refuses it
   (`the_kernel_still_accepts_a_plan_that_stands_an_omitted_message_again`); the advisory
   API's promise is that it never hands out such a plan, not that the kernel would refuse
   one.
4. **A kernel revision alone is not staleness.** An independent commit may land between
   `select` and `prepare` without touching the span, and refusing that case would forbid
   exactly the independent-block work this layer exists to allow. `Selection` therefore
   carries no `kernel_rev`; only a moved epoch, a moved history revision, a view the kernel no
   longer holds, or a moved entry *inside* the span invalidates it
   (`a_selection_reports_the_movement_it_cannot_prevent`,
   `an_independent_commit_leaves_the_selection_usable`). The freedom is bounded on both sides:
   it is about commits that restate nothing the span covers, it applies to the window between
   `select` and `prepare` only, and a commit landing between `prepare` and `accept` is fenced by
   the kernel's own `StaleKernel`.

`select` refuses an already-stale projection up front — `SelectionError::StaleView` on an
epoch mismatch, `SelectionError::StaleRevision` on a revision mismatch — so a plan is
never produced from material the history has left behind. A moved entry after `select` is
`SelectionError::Stale(SelectionStaleness::MaterialMoved { .. })`.

The view is a claim about a projection, and a projection can move without the history moving,
so `select` also asks the accounting about every message it is about to include: a message the
kernel would no longer render is not material, however plainly the view still lists it. A view
issued before a commit that omitted one of its messages is exactly that case — the omission
leaves the history revision alone, so nothing older notices, and freshness cannot see it either,
because the selection snapshots the accounting *now* and finds the omission already recorded
there. `a_view_issued_before_an_omission_does_not_still_hold_it` pins the refusal and stops
there, because that is the selector's job. What the kernel does with the plan the refusal
prevents is characterised separately, in
`the_kernel_still_accepts_a_plan_that_stands_an_omitted_message_again`: today it accepts it —
an omission leaves no cover, so a plain cover over it is not an overlap — which is exactly why
the refusal has to happen in `select`. That second test records current kernel behaviour, not a
target for it; if the kernel ever refuses such a plan, that is the test that changes and the
selector test keeps passing.

The cost of putting the check on the construction path is that `proposal` needs the kernel and
the history, so a `Selection` can no longer be turned into a plan from a serialised copy of
itself alone. That is deliberate: a plan is only meaningful against a live kernel, `prepare`
would have rejected an offline-built plan for other reasons anyway, and an advisory API that
can be misused by forgetting one call is not worth the ergonomics it buys.

The one rule the selector and the kernel genuinely share is the summary check, so it is
implemented once: `kernel::fold::summary_refusal` answers "empty?" and "the summary *is* the
source text?", `fold::check_summary` turns that answer into the kernel's `RangeError`, and
`select` turns the same answer into `SelectionError::EmptySummary` /
`SelectionError::SummaryIsSourceText`. The selector decides *when* to ask, never *what* the
answer is. The other guards are deliberately local instead: choosing a span needs a predicate
the retry loop can evaluate, and duplicating a rule that the kernel also enforces is cheaper
than a selection that proposes spans the kernel then refuses — the kernel stays the acceptance
authority in every case.

## Tiers, children and rollups

A span over messages proposes `tiers::SUMMARY`. A `Rollup` proposes one level above its
deepest child. The two are different jobs: the span is *selection* — it reads the projection,
decides what is worth summarising next, and declares no children; the rollup is *hierarchy* —
it consumes blocks that already exist, declares them as children and no new material.

`rollup(&kernel, &history, &RollupPolicy { max_children })` answers with one candidate or
`None`. It walks the live blocks once in history order, groups the ones whose material is
adjacent, stops a group at `max_children`, and asks `tiers::for_children_checked` for the
level above the deepest child. `Rollup::proposal` re-checks the candidate against the kernel
it is about to be prepared against — every child still active, still in this epoch, still
covering the stretch the rollup saw — then emits one `Op::Fold { sources: vec![], children,
summary, tier }` with `Disposition::carry` for every message. The tier is never taken from the
`Rollup`: it is recomputed from the children, and a group already at `u8::MAX` is
`SelectionError::TierExhausted` rather than a tie (`a_rollup_at_the_top_of_the_scale_is_refused`).
Carrying is enough because consuming a child moves its coverage up to the parent — the plan
restates no message at all.

Children must be **adjacent in the history**, with no loose message between one child's stretch
and the next. The kernel does not require that: a rollup over messages one–two and five–six
commits, and the block it makes renders a span containing messages three and four while
covering neither (`the_kernel_still_accepts_a_rollup_the_policy_would_refuse`, measured on CT
104). A summary that stands for a stretch it does not own is exactly the shape this layer
exists to avoid, so the policy refuses to build one (`a_rollup_over_non_adjacent_blocks_is_refused`)
and leaves such a plan to a caller who writes it by hand.

Two children are the smallest a rollup can be, so `max_children` below two means no rollup
selection at all — zero and one are both the off switch, and `rollup` says so before it scans
(`a_rollup_policy_below_two_children_is_off`). A cap of zero used to read as "no cap" further
down the scan, which is the kind of switch that is off only half the time.

A block already at `u8::MAX` is a **barrier**, not a candidate and not the end of the scan.
Nothing can sit above it, so it can never be a child; its material still separates the groups on
either side of it, and the pair behind it is still a pair
(`a_top_of_scale_block_does_not_starve_later_pairs`). Treating the first group that cannot be
raised as the end of the state would hide every rollup behind one exhausted block.

`proposal` re-checks more than identity. A refolded child keeps its block, its epoch and its
material, and only its summary changes, so nothing else in the candidate moves — `Rollup` carries
each child's `refolds` count in `versions`, and a child whose count moved is refused with
`SelectionError::RollupSummaryMoved { block }` rather than planned against. The remedy is its own:
read the child again and rewrite the parent summary
(`a_refolded_child_refuses_the_stale_rollup`).

One call, one level. Deeper rollups are the host's: commit this block, call `rollup` again, and
the new block is a child the next call can see (`a_rollup_asks_for_the_level_its_children_justify`).
There is no tree planner here, and the window search above is not reused — a rollup reads the
accounting, not the projection.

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
