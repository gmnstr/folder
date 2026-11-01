//! Advisory selection beyond the oldest contiguous prefix.
//!
//! [`crate::policy::next_fold`] answers one question: which *prefix* may be
//! replaced by a summary. This module answers the wider one — which span of a
//! projection is worth replacing — while keeping the properties that make a
//! proposal safe. It is additive: `policy` is unchanged, and the oldest-prefix
//! strategy still exists exactly as it was.
//!
//! **A plan is advisory.** [`select`] reads a kernel, a history and a frozen
//! [`RenderView`], and returns an inert [`Selection`]. Nothing is prepared,
//! committed or reserved, and holding a `Selection` grants no authority. The
//! kernel still decides: [`Kernel::prepare`](crate::kernel::Kernel::prepare)
//! validates the range, the group boundaries and the tier, and
//! [`Kernel::accept`](crate::kernel::Kernel::accept) revalidates the whole plan
//! against the revisions it claims. A host or a model that prefers a different
//! span can always express it as a `ProposalDef` of its own; nothing here is
//! mandatory.
//!
//! **A plan is bound to a view and a revision, and the caller must check the
//! binding.** A `Selection` records the render view it was planned from, that
//! view's epoch and history revision, and the messages the plan reasons about.
//! [`Selection::staleness`] reports the first of those that moved. The kernel
//! never sees the render view — `ProposalDef::base_view` names a
//! [`View`](crate::kernel::View), and a render-view id is rejected there with
//! `Defect::UnknownBaseView` — so this binding is advice to the caller, not a
//! fence the kernel enforces. A plan is deliberately *not* bound to a kernel
//! revision: an independent commit that lands between planning and `prepare`
//! leaves the span intact, and refusing it would forbid exactly the
//! independent-block work this layer exists to allow. What the kernel does
//! enforce is independent and stronger: a `ProposalDef` assembled from a stale
//! selection fails `prepare`/`accept` through the ordinary path (`StaleHistory`,
//! `UnknownBaseView`, or a range/coverage rejection), because `prepare` stamps
//! the revision that exists now.
//!
//! **Selection is not summarisation.** A span carries the text it replaces
//! ([`SelectedSpan::source_text`]) and an estimate derived from the named
//! estimator in [`crate::budget`]. The release figure stays an estimate until a
//! host supplies a summary; [`Selection::proposal`] takes that summary and refuses
//! the two shapes the kernel would refuse anyway (blank, or identical to the
//! source text).
//!
//! ## What `select` will and will not propose
//!
//! One span at a time, left to right. The candidate must satisfy every rule
//! below; one failure refuses it, and refusal is silent — the selection simply
//! carries no span, the same posture as `next_fold` returning `None`.
//!
//! - **It ends before the recent tail.** The last `keep_recent` *slots* are never
//!   proposed, counted in slots because a summary slot is one thing the model saw.
//! - **It spans a run of the history, not a run of slots.** The span is defined by
//!   its endpoints' order tokens and covers *every* message between them. The run
//!   of slots only nominates it: if the history between those tokens holds a
//!   message the projection did not show, the run is refused rather than proposed
//!   with a hole the kernel would reject as `RangeError::NotContiguous`.
//! - **It never crosses a summary slot.** A span cannot carry a block, and
//!   declaring one would need the rollup this layer does not produce yet. A
//!   summary slot therefore ends a run.
//! - **It never carries part of a group.** Every member of every group it touches
//!   must lie inside it, at both edges — the same rule the kernel applies to the
//!   range endpoints as `RangeError::BoundarySplitsGroup`.
//! - **It never swallows committed coverage.** A message an accepted block already
//!   covers would be covered twice (`RangeError::OverlapsCommitted`). That includes
//!   covered-but-retained (pinned) material, which the projection still shows: the
//!   policy refuses it rather than restating a pin as a plain cover. Restating a
//!   pin as a pinned cover is deferred. A message that is merely retained without
//!   any cover is indistinguishable from a never-bound message and is ordinary
//!   material to summarise.
//! - **It replaces at least `min_covered` messages**, because a one-message
//!   summary saves nothing — the same minimum `next_fold` applies.
//!
//! No snapping, no widening, no neighbour expansion: a refused span is refused.
//!
//! ## Tiers
//!
//! A span over messages proposes [`crate::tiers::SUMMARY`]. Hierarchical selection —
//! children, rollups, tier progression — is deliberately not produced here; the
//! kernel already validates a declared child list and enforces non-descent for
//! proposals that supply one. The span records no children, and the proposal this
//! module emits declares none.
//!
//! ## Dispositions
//!
//! [`Selection::dispositions`] restates the whole binding: every message inside the
//! span is covered, and every other message is carried. Carrying is what preserves
//! earlier structure — a message an earlier block still covers outside the span
//! keeps that coverage instead of being restated by this proposal.

use crate::budget;
use crate::history::{History, Message};
use crate::kernel::{
    Disposition, FoldRange, Kernel, MsgRef, Op, ProposalDef, RangePoint, RenderSlot, RenderView, State,
};
use crate::tiers;
use crate::{Epoch, HistoryRev, MsgId, ProposalId, ViewId};

/// What to protect. Both fields are preferences: the kernel has no opinion about
/// either, and a host that wants a different span does not need this module.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectionPolicy {
    /// Projection slots at the end that are never proposed. They are the context
    /// the model is still working with, so summarising them would replace the
    /// material itself. Counted in slots, not messages.
    pub keep_recent: usize,
    /// Messages a span must replace to be worth a summary. A one-message span
    /// saves nothing, and a two-message span is the smallest that can. Counted in
    /// messages, which is what the span covers and what the summary replaces.
    pub min_covered: usize,
}

impl Default for SelectionPolicy {
    fn default() -> SelectionPolicy {
        SelectionPolicy { keep_recent: 2, min_covered: 2 }
    }
}

/// One span the policy recommends replacing. It is a proposal, not a reservation:
/// the refs inside it are the ones the render view showed, and they stop being
/// valid the moment the history or kernel moves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectedSpan {
    /// First message of the span, as the projection named it.
    pub start: RangePoint,
    /// Last message of the span, as the projection named it.
    pub end: RangePoint,
    /// Messages the span covers, oldest first. Derived from the history between
    /// the endpoints, so it is complete by construction.
    pub covered: Vec<MsgId>,
    /// The tier the policy selects for this span.
    pub tier: u8,
    /// The text the span replaces: every covered message's content, in order.
    /// The host needs it to write a summary, and the kernel's own check compares
    /// a summary to it.
    pub source_text: String,
    /// Estimated tokens the projection stops counting if this span is accepted,
    /// using the estimator named in [`crate::budget`]. An estimate, never a
    /// provider-accurate token count.
    pub estimated_release: u64,
}

/// What a policy recommends, bound to the state it was planned against.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selection {
    /// The render view the span was read from.
    pub view: ViewId,
    /// Epoch of that view and of the history it described.
    pub epoch: Epoch,
    /// History revision that view rendered.
    pub history_rev: HistoryRev,
    /// Every message in the binding at planning time, oldest first. Dispositions
    /// are built from this snapshot, so appending afterwards makes the plan
    /// incomplete on purpose rather than silently complete.
    pub order: Vec<MsgId>,
    /// The recommended span, if any survived every rule.
    pub span: Option<SelectedSpan>,
}

impl Selection {
    pub fn is_empty(&self) -> bool {
        self.span.is_none()
    }

    /// Whether the state a `Selection` was planned against is still the state in
    /// front of the caller. The kernel does not check this; the caller must.
    ///
    /// A kernel revision that moved is *not* staleness: an independent commit may
    /// land between planning and `prepare` without touching the span. Only a moved
    /// epoch or a moved history revision — or a view the kernel no longer holds —
    /// invalidates the span itself.
    pub fn staleness(&self, kernel: &Kernel, history: &History) -> SelectionStaleness {
        if kernel.render_view(self.view).is_none() {
            return SelectionStaleness::ViewDropped(self.view);
        }
        if history.epoch() != self.epoch {
            return SelectionStaleness::EpochMoved { planned: self.epoch, found: history.epoch() };
        }
        if history.rev() != self.history_rev {
            return SelectionStaleness::HistoryMoved { planned: self.history_rev, found: history.rev() };
        }
        SelectionStaleness::Fresh
    }

    /// One disposition per message in [`Selection::order`], in the same order.
    /// Messages inside the span are covered; every other message is carried, which
    /// keeps whatever an earlier commit decided about it.
    pub fn dispositions(&self) -> Vec<Disposition> {
        let covered: Vec<MsgId> = self.span.as_ref().map(|span| span.covered.clone()).unwrap_or_default();
        self.order
            .iter()
            .map(|id| if covered.contains(id) { Disposition::cover(*id, 0) } else { Disposition::carry(*id) })
            .collect()
    }

    /// Turn the recommendation into a `ProposalDef`. `base_view` must be a `View`
    /// the kernel issued, **not** the render view this selection was planned from:
    /// `prepare` looks the base view up among `View`s only and rejects a
    /// render-view id with `UnknownBaseView`.
    ///
    /// The summary is checked for the two shapes the kernel refuses anyway, so a
    /// host learns about a blank summary locally instead of through a failed
    /// acceptance. An empty selection becomes an empty proposal: it commits
    /// nothing and is the caller's signal that no span was worth proposing.
    pub fn proposal(&self, id: ProposalId, base_view: ViewId, summary: &str) -> Result<ProposalDef, SelectionError> {
        let mut ops = Vec::new();
        if let Some(span) = &self.span {
            let trimmed = summary.trim();
            if trimmed.is_empty() {
                return Err(SelectionError::EmptySummary);
            }
            if trimmed == span.source_text.trim() {
                return Err(SelectionError::SummaryIsSourceText);
            }
            ops.push(Op::FoldRange {
                range: FoldRange { start: span.start.clone(), end: span.end.clone() },
                children: Vec::new(),
                summary: summary.to_string(),
                tier: span.tier,
            });
        }
        Ok(ProposalDef { id, base_view, ops, dispositions: self.dispositions() })
    }
}

/// How the state moved underneath a `Selection`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SelectionStaleness {
    /// The render view is gone — a reconcile swept it when a rewrite opened an
    /// epoch, or the host never saw this view.
    ViewDropped(ViewId),
    EpochMoved { planned: Epoch, found: Epoch },
    HistoryMoved { planned: HistoryRev, found: HistoryRev },
    Fresh,
}

impl SelectionStaleness {
    pub fn is_fresh(&self) -> bool {
        matches!(self, SelectionStaleness::Fresh)
    }
}

/// Why a selection cannot be planned or turned into a proposal. Each variant names
/// one rule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SelectionError {
    /// The render view and the history disagree about their epoch.
    StaleView { view: Epoch, history: Epoch },
    /// The render view rendered an earlier revision than the history holds.
    StaleRevision { view: HistoryRev, history: HistoryRev },
    /// The summary is blank after trimming.
    EmptySummary,
    /// The summary is the text it was meant to replace.
    SummaryIsSourceText,
}

impl std::fmt::Display for SelectionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SelectionError::StaleView { view, history } => {
                write!(f, "render view is from epoch {} but the history is at epoch {}", view.0, history.0)
            }
            SelectionError::StaleRevision { view, history } => {
                write!(f, "render view rendered revision {} but the history is at revision {}", view.0, history.0)
            }
            SelectionError::EmptySummary => write!(f, "summary is empty"),
            SelectionError::SummaryIsSourceText => write!(f, "summary is identical to its source text"),
        }
    }
}

/// Select the advisory span from a frozen projection.
///
/// The kernel is read — for the accepted accounting and for the views it still
/// holds — and never mutated. `view` must describe the same epoch *and* revision
/// as `history`; anything else is refused as stale rather than planned against.
pub fn select(
    kernel: &Kernel,
    history: &History,
    view: &RenderView,
    policy: &SelectionPolicy,
) -> Result<Selection, SelectionError> {
    if view.epoch != history.epoch() {
        return Err(SelectionError::StaleView { view: view.epoch, history: history.epoch() });
    }
    if view.history_rev != history.rev() {
        return Err(SelectionError::StaleRevision { view: view.history_rev, history: history.rev() });
    }
    let ctx = Ctx { history, state: kernel.state(), policy };
    let end = view.slots.len().saturating_sub(policy.keep_recent);
    let mut run: Vec<&RenderSlot> = Vec::new();
    let mut span: Option<SelectedSpan> = None;
    for slot in view.slots.iter().take(end) {
        match slot {
            RenderSlot::Message { .. } => run.push(slot),
            // A summary slot ends the run: a span may not carry a block, and the
            // next run starts on the far side of it.
            RenderSlot::Summary { .. } => {
                span = candidate(&ctx, &run);
                run.clear();
                if span.is_some() {
                    break;
                }
            }
        }
    }
    if span.is_none() {
        span = candidate(&ctx, &run);
    }
    Ok(Selection {
        view: view.id,
        epoch: view.epoch,
        history_rev: view.history_rev,
        order: history.items().iter().map(|m| m.id).collect(),
        span,
    })
}

struct Ctx<'a> {
    history: &'a History,
    state: &'a State,
    policy: &'a SelectionPolicy,
}

/// Turn a run of message slots into a span when every rule holds, or into nothing.
fn candidate(ctx: &Ctx<'_>, run: &[&RenderSlot]) -> Option<SelectedSpan> {
    let first = run.first()?;
    let last = run.last()?;
    let (RenderSlot::Message { msg: start_ref }, RenderSlot::Message { msg: end_ref }) = (first, last) else {
        return None;
    };

    // The span is a stretch of the history, so derive it from the history: every
    // message between the endpoints, in order.
    let span_of: Vec<&Message> =
        ctx.history.items().iter().filter(|m| m.seq.0 >= start_ref.seq.0 && m.seq.0 <= end_ref.seq.0).collect();
    if span_of.len() != run.len() {
        // The projection hid or added a message inside the endpoints, so the run
        // is not the span. The kernel would call the gap `NotContiguous`.
        return None;
    }
    if !run.iter().zip(span_of.iter()).all(|(slot, m)| matches!(slot, RenderSlot::Message { msg } if msg.id == m.id)) {
        return None;
    }
    if span_of.len() < ctx.policy.min_covered {
        return None;
    }
    if !whole_groups(ctx.history, &span_of) {
        return None;
    }
    // Coverage already spent is not restated. A pinned message is covered *and*
    // retained, so its bytes still reach the model; restating it as a plain cover
    // would drop them, and restating it as a pinned cover needs the pin support
    // this layer does not carry yet.
    if span_of.iter().any(|m| matches!(ctx.state.accounting.get(&m.id), Some(a) if a.cover.is_some())) {
        return None;
    }

    let source_text = span_of.iter().map(|m| m.content.as_str()).collect::<Vec<_>>().join("\n");
    let estimated_release = span_of.iter().map(|m| budget::estimate_tokens(&m.content)).sum();
    Some(SelectedSpan {
        start: RangePoint::Msg(MsgRef::clone(start_ref)),
        end: RangePoint::Msg(MsgRef::clone(end_ref)),
        covered: span_of.iter().map(|m| m.id).collect(),
        tier: tiers::SUMMARY,
        source_text,
        estimated_release,
    })
}

/// A span may not carry part of a group: every member of every group it touches
/// must be inside it, at both edges. The kernel checks the same rule on the range
/// endpoints (`RangeError::BoundarySplitsGroup`); checking it here means the policy
/// never proposes a span the host would have to widen.
fn whole_groups(history: &History, span: &[&Message]) -> bool {
    let mut groups = std::collections::BTreeSet::new();
    for message in span {
        if let Some(group) = message.group {
            groups.insert(group);
        }
    }
    let lo = span.first().map(|m| m.seq.0).unwrap_or(0);
    let hi = span.last().map(|m| m.seq.0).unwrap_or(0);
    groups.into_iter().all(|group| {
        history.members(group).iter().all(|m| m.seq.0 >= lo && m.seq.0 <= hi)
    })
}
