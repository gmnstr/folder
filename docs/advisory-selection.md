# Advisory selection beyond the oldest prefix

**Status:** Experimental / pre-1.0, verification-first; additive and still advisory. It
changes no kernel rule and no contract file. `src/policy.rs` was untouched by this slice, and
`next_fold` still means exactly what `docs/api.md` documents for it. Inside the advisory layer
this slice adds a policy field and a function — `SelectionPolicy::min_release` and `selection::select_with`
— which adds to a type the layer owns and changes no kernel contract.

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
let policy = SelectionPolicy { keep_recent: 2, min_covered: 2, min_release: 0 };        // the caller names every number
let sel  = selection::select(&kernel, &history, &view, &policy)?;
// or, with a size model of the host's own, and a floor to go with it:
let sel  = selection::select_with(&kernel, &history, &view, &policy, &MyEstimator)?;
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
| it releases at least `min_release` estimated **gross** tokens | a fold that frees almost nothing is not worth the summary it costs | — |

The first and fourth rules are the ones the older prefix advisor had to be taught:
`policy::next_fold` now refuses a prefix that is not a stretch of the history — two
visible messages with an omitted message between them — and a prefix whose group keeps
a member outside it, so a host that never leaves the prefix strategy still cannot be
handed a span the kernel would refuse.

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

A pin can sit in a run, which is worth saying because it explains what the retry is
actually for. Its block renders its summary once in the single leading zone, ahead of
all verbatim messages, not at the pin — so no summary slot ends the run behind the pin.
The pinned message itself still renders verbatim in the run after that zone, and windows
containing it are refused; the retry is what finds a window stepping around it. A covered
message that is not retained renders nothing verbatim. The block whose text came back
inline is the parallel case: it renders no summary slot, so it leaves one run standing and
refuses spans inside it. `material_between_two_refusals_is_still_proposed` is built on exactly
that: a restored block over messages one and two, a group across the recent tail, and messages two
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
not a duration; the cost was measured once during development.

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

## Cost: the estimator, the floor and the deficit

Three questions the selector answers separately, because conflating them is how a policy starts
claiming things it cannot know.

**What a span releases is measured by an estimator the caller names.** `budget::Estimator` is one
method — `fn tokens(&self, text: &str) -> u64` — and the default implementation,
`budget::CharsPerToken`, is the only place the four-characters-per-token rule is written:
`estimate_tokens(text)` is that call under the default rule, and `view_tokens(view, estimator)`,
`headroom(view, limit, estimator)` and `over_budget(view, limit, estimator)` each take the estimator
they should measure with, so no second copy of the rule can drift and no helper silently applies the
default to a caller who chose another
(`the_budget_helpers_measure_with_the_estimator_they_are_given` pins that). A host with a different
model passes its own estimator to `select_with` and to those helpers.
`selection::select_with(kernel, history, view, policy, estimator)`
takes `&dyn Estimator` as a parameter rather than a policy field, because a policy stays plain
data — cloneable, comparable, storable — while the size model is behaviour the host owns.
`select` is that same call with `CharsPerToken`; there is one selection algorithm, not two. The
estimator is advisory throughout: the kernel takes no cost, `ProposalDef` and `Op` carry no cost
field, and no kernel path reads a token count (see `docs/kernel-v2-contract.md`, decision D8:
"Budget, nudge and tier are policy, and the host states them").

**The figure reported is gross, and the floor is a floor on gross.** `SelectedSpan::estimated_release`
is the sum of `estimator.tokens` over the covered message contents and nothing else.
`the_callers_estimator_decides_the_release_and_so_the_floor` pins that an injected estimator
changes it, and so changes which spans clear the floor. Gross is not net: net savings subtract the
summary text the host is about to write and any residue the fold retains, and neither exists when
`select` runs — the summary is the host's to compose, and its length is unknowable at selection
time. A host that needs a net figure computes it after writing the summary.
`SelectionPolicy::min_release` (`0` when the caller writes it — `SelectionPolicy` has no
`Default` to supply it — which proposes exactly what the layer proposed before) refuses a
candidate whose *gross* release falls below the floor. Three consequences:

- The comparison is `estimated_release < min_release`, so a span at exactly the floor is
  proposed. `a_span_at_exactly_the_release_floor_is_proposed` pins that boundary.
- The refusal is silent and local, like every other refusal above: the next shorter window of the
  same run is tried, and a run with no window above the floor yields an empty selection — `Ok`,
  `is_empty`, `span: None`, and a proposal with no ops that the kernel accepts as a no-op — never
  an error. `a_span_below_the_release_floor_is_simply_not_proposed` pins it. A host reads the same
  "nothing to do" it reads when a structural rule refuses, and never has to tell "too small to
  bother" apart from "nothing foldable" to avoid failing a turn.
- It removes candidates; it never reorders them. The window order is unchanged, so when the first
  candidate already clears the floor the proposed span is identical field for field
  (`the_floor_removes_candidates_and_never_reorders_them`), and when two runs offer candidates of
  equal release the earlier run still wins (`a_tie_between_equal_release_windows_keeps_the_earlier_one`).

And it is a floor, not a guarantee: a span above the floor can still cost more than it saves, and
no floor can promise that the projection then fits a budget. That depends on a summary that does
not exist yet. "At least `min_release` estimated tokens come out" is the whole claim.

**Rounded per message, not on the join.** The release is summed per covered message, each rounded
up independently, while `source_text` is the newline join of the same contents. For four
nine-character messages the sum is 12 and the join measures 10 — the join is shorter because a
separator is not content. The per-message sum is the number that means "what leaves the
projection", so it is the one the floor compares and the one
`tests/policy.rs::the_policy_proposes_the_gap_between_a_summary_and_the_recent_tail` pins.

**The deficit saturates at zero.** `budget::headroom(view, limit, estimator)` is
`limit.saturating_sub(view_tokens(view, estimator))`: usage at or above the limit is zero headroom,
never a negative number and never a wrapped one. `budget::over_budget(view, limit, estimator)` is
strict — `view_tokens(view, estimator) > limit` — so at `usage == limit` the projection has exactly
no headroom and is not yet over. A host that wants the size of the overshoot computes
`view_tokens(&view, &estimator).saturating_sub(limit)` itself; the selector does not compute it,
because choosing a span is not a budget decision. `the_deficit_saturates_at_zero_and_never_wraps`
pins zero at every limit below usage (`0`, `used - 1`, `used`), pins the exact difference when the
limit is above usage, and pins `headroom(&view, u64::MAX - used, &CharsPerToken)` to
`u64::MAX - used - used`: near
the top of the range the subtraction is still a subtraction, not a wrap. The strictness of
`over_budget` is pinned on both sides of `usage == limit`, and the integration test
`a_budget_deficit_is_never_negative` repeats the same boundary through the selection-facing API,
including `!over_budget(&view, u64::MAX)`.

The deficit and the floor are still separate. A host that needs a fold big enough to carry the
projection back inside a budget passes that shortfall as `min_release` and gets a gross floor
on the release — which is all it asked for, and less than it may believe it got.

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
   (`the_kernel_accepts_what_the_advisory_selector_must_refuse`); the advisory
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
`the_kernel_accepts_what_the_advisory_selector_must_refuse`: it accepts it —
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
covering neither (`the_kernel_still_accepts_a_rollup_the_policy_would_refuse`). A summary
that stands for a stretch it does not own is exactly the shape this layer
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
- **A gross floor, not a budget predicate.** `min_release` compares gross release against a
  number the caller supplies. It subtracts no summary, retains no residue, and promises no
  budget fits; a host that wants budget-aware selection computes its shortfall and its net
  savings itself. There is still no candidate enumeration, no ranking of spans against each
  other, and no tie-break order beyond the first fit described above.
- **One span per call.** Multiple independent spans, pinning and refold eligibility are
  deferred.
- **No new kernel behaviour.** Multi-block plans and interior spans were already accepted
  by the kernel; this slice only makes them proposable without reimplementing the rules in
  every host.
