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
//! **A plan is bound to a view, a revision and the accounting it read, and the
//! binding is checked on the way out.** A `Selection` records the render view it
//! was planned from, that view's epoch and history revision, every message the
//! plan reasons about, and the accepted disposition of every message it proposes.
//! [`Selection::staleness`] reports the first of those that moved, including a
//! message whose accounting changed underneath the span
//! ([`SelectionStaleness::MaterialMoved`]), and [`Selection::proposal`] runs the
//! same check before it builds anything — a host cannot reach a plan without it.
//! The kernel never sees the render view — `ProposalDef::base_view` names a
//! [`View`](crate::kernel::View), and a render-view id is rejected there with
//! `Defect::UnknownBaseView` — so the view binding is advice to the kernel rather
//! than a fence it enforces. The accounting binding is the part that closes the
//! gap `prepare` leaves open: `prepare` revalidates every structural rule, but it
//! cannot notice that a newer commit took a message out of the projection, because
//! a plain cover over dropped material is not an overlap — it would quietly stand
//! that message again. Refusing it is the whole point of the check.
//!
//! A plan is deliberately *not* bound to a kernel revision: an independent commit
//! that lands between planning and `prepare` and touches nothing inside the span
//! leaves the plan usable, and refusing it would forbid exactly the
//! independent-block work this layer exists to allow. What the kernel enforces on
//! its own is complementary: a `ProposalDef` assembled from a stale selection
//! fails `prepare`/`accept` through the ordinary path (`StaleHistory`,
//! `UnknownBaseView`, or a range/coverage rejection), because `prepare` stamps
//! the revision that exists now.
//!
//! **Selection is not summarisation.** A span carries the text it replaces
//! ([`SelectedSpan::source_text`]) and an estimate derived from the estimator the
//! caller supplied ([`crate::budget::Estimator`]). The release figure stays an
//! estimate until a host supplies a summary; [`Selection::proposal`] takes that
//! summary and refuses the two shapes the kernel would refuse anyway (blank, or
//! identical to the source text).
//!
//! **The release figure is gross, and the floor is a floor on gross.** A span's
//! `estimated_release` is the sum of its covered messages' contents as the estimator
//! measures them: what the projection stops rendering. It is not net savings, which
//! would subtract the summary text the host has yet to write and any material the
//! fold retains — neither exists at selection time, so neither can be subtracted.
//! `min_release` therefore refuses a span whose *gross* release is too small; it
//! cannot promise that accepting the span brings the projection inside a budget,
//! because the net figure is unknown until the summary is written. A span at exactly
//! the floor is proposed; the comparison is `<`, not `<=`.
//!
//! **The source is structured, not just joined.** `source_text` is the newline join
//! the kernel compares a summary against, and it is not a boundary record: a message
//! whose content contains a newline is indistinguishable there from two messages.
//! [`SelectedSpan::sources`] carries each message's identity, sequence, group and
//! content instead, so a host can rebuild the span without re-reading the history and
//! cannot invent or lose a boundary.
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
//!   material to summarise. Coverage is not the only claim a block makes either: a
//!   block whose text was restored still stands, and the kernel refuses any span
//!   that contains it (`RangeError::UnnamedBlockInSpan`). Nothing in the accounting
//!   points at such a block, so the span is refused here on the block's own extent
//!   instead.
//! - **It replaces at least `min_covered` messages**, because a one-message
//!   summary saves nothing — the same minimum `next_fold` applies.
//! - **It releases at least `min_release` estimated tokens**, gross, as the caller's
//!   estimator measures them. A refusal here is a refusal like any other: the next
//!   shorter window is tried, and a run with no window above the floor yields an
//!   empty selection rather than an error.
//!
//! No snapping and no widening: a refused candidate is never repaired by pulling
//! the refused material back in. It is retried shorter, though, so a run that opens
//! with a pinned message does not swallow the foldable material behind it, and a run
//! that ends in a group crossing the recent tail does not swallow the material in
//! front of it — the span simply starts after the first refusal and ends before the
//! second.
//!
//! ## Tiers
//!
//! A span over messages proposes [`crate::tiers::SUMMARY`]; a [`Rollup`] proposes
//! one level above its deepest child. Two different jobs, deliberately separate:
//!
//! * the span is *selection* — it reads the projection, decides which stretch is
//!   worth summarising next, and declares no children;
//! * the rollup is *hierarchy* — it consumes blocks that already exist, declares
//!   them as children and no new material, and asks for nothing but the level the
//!   children justify.
//!
//! [`rollup`] plans the first level the state allows and stops there. Deeper levels
//! are the host's, one commit later: the block this one makes becomes a child the
//! next call can see. There is no tree planner here and no attempt to fit a whole
//! hierarchy into one pass.
//!
//! ## Dispositions
//!
//! [`Selection::dispositions`] restates the whole binding: every message inside the
//! span is covered, and every other message is carried. Carrying is what preserves
//! earlier structure — a message an earlier block still covers outside the span
//! keeps that coverage instead of being restated by this proposal.

use std::collections::BTreeMap;

use crate::budget::{self, Estimator};
use crate::history::{History, Message};
use crate::kernel::fold::{self, SummaryRefusal};
use crate::kernel::{
    Accounted, Disposition, FoldRange, Kernel, MsgRef, Op, ProposalDef, RangePoint, RenderSlot, RenderView, State,
};
use crate::settings::{Ratio, TierThresholds};
use crate::tiers;
use crate::{BlockId, Epoch, GroupId, HistoryRev, MsgId, ProposalId, Seq, StoreId, ViewId};

/// What to protect. Every field is a preference: the kernel has no opinion about any
/// of them, and a host that wants a different span does not need this module.
/// The crate supplies no default for this policy, so a caller names every field.
///
/// ```compile_fail,E0599
/// let _ = folder_core::selection::SelectionPolicy::default();
/// ```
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
    /// Estimated **gross** tokens a span must release to be proposed. Zero proposes
    /// every span that passes the structural rules, which is what this layer did
    /// before the floor existed.
    ///
    /// The figure compared against it is [`SelectedSpan::estimated_release`]: every
    /// covered message's content as the caller's estimator measures it. Nothing is
    /// subtracted for the summary the host has not written yet or for material the
    /// fold retains, so the floor is a floor on gross release, not a promise that the
    /// projection will fit a budget afterwards. A candidate below the floor is refused
    /// the same way every other refusal here works — silently, by not being a span —
    /// and a run where nothing reaches it yields an empty selection, never an error.
    pub min_release: u64,
}

/// One message the span replaces, as the history holds it: its identity, its
/// position, its group and its content.
///
/// [`SelectedSpan::source_text`] joins the same contents with newlines, which is
/// exactly what the kernel's `SummaryIsSourceText` check compares and is enough to
/// write a summary from — but it is not a boundary record. A message that contains
/// a newline is indistinguishable there from two messages. This is the form a host
/// can rebuild the source from without re-reading the history.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceMessage {
    /// The message's own identity.
    pub msg: MsgId,
    /// Its position in the history the span was read from.
    pub seq: Seq,
    /// The group it belongs to, if any. A span never carries part of a group, so
    /// every member of a group named here is also in the span.
    pub group: Option<GroupId>,
    /// Exactly the content the render slot carried.
    pub content: String,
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
    /// The same messages, in the same order, with the content and group membership
    /// the history holds for each. Structured so a boundary inside a message cannot
    /// be mistaken for a boundary between messages.
    pub sources: Vec<SourceMessage>,
    /// Accepted disposition of each covered message, in `covered` order, as the
    /// kernel recorded it when the span was planned. Structured rather than a
    /// digest so a moved entry can be named: which message, what it was, what it
    /// is. A message the kernel had no disposition for is recorded as retained —
    /// the pristine default — so a commit that merely restates a retain does not
    /// invalidate the span.
    pub accounted: Vec<Accounted>,
    /// The tier the policy selects for this span.
    pub tier: u8,
    /// The text the span replaces: every covered message's content, in order, joined
    /// by newlines. This is what a summary is written from and what the kernel's
    /// `SummaryIsSourceText` check compares, so it must stay exactly this. It is not
    /// a boundary record — [`Self::sources`] is.
    pub source_text: String,
    /// Estimated tokens the projection stops counting if this span is accepted,
    /// measured **grossly**: the sum of the covered messages' contents as the
    /// estimator the caller supplied measures them.
    ///
    /// Gross is not net. A summary the host writes costs something, and a fold that
    /// retains material leaves it in the projection, so the true saving is this figure
    /// minus both — neither of which exists when the span is selected. Treat it as the
    /// upper bound a [`SelectionPolicy::min_release`] floor is compared against, and
    /// not as a prediction of the next `budget::view_tokens`. An estimate, never a
    /// provider-accurate token count.
    pub estimated_release: u64,
}

/// What a policy recommends, bound to the state it was planned against.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selection {
    /// The store the span was read from. Capture refuses a selection against any
    /// other store, even one that holds the same messages.
    pub store: StoreId,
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
    /// front of the caller. [`Selection::proposal`] runs this before it builds a
    /// plan, so the check is not something a caller can forget.
    ///
    /// A kernel revision that moved is *not* staleness: an independent commit may
    /// land between planning and `prepare` without touching the span. What does
    /// invalidate the span is a moved epoch, a moved history revision, a view the
    /// kernel no longer holds, or a message inside the span whose accepted
    /// disposition is no longer the one the plan restates — a newer commit that
    /// covered, pinned, dropped or omitted it. Outside the span, nothing is
    /// compared.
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
        if let Some(span) = &self.span {
            for (msg, planned) in span.covered.iter().zip(&span.accounted) {
                let found = kernel.accepted(*msg);
                if found != *planned {
                    return SelectionStaleness::MaterialMoved { msg: *msg, planned: *planned, found };
                }
            }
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
    /// The selection is re-checked against `kernel` and `history` first, so a plan
    /// can only be built from a span that still describes the projection in front
    /// of the caller ([`Selection::staleness`]); anything else is
    /// [`SelectionError::Stale`] and no plan exists to submit. That check is the
    /// reason this method needs the kernel: a newer commit that drops a selected
    /// message is invisible to `prepare`, and only this comparison catches it.
    ///
    /// The summary is checked for the two shapes the kernel refuses anyway, so a
    /// host learns about a blank summary locally instead of through a failed
    /// acceptance. An empty selection becomes an empty proposal: it commits
    /// nothing and is the caller's signal that no span was worth proposing.
    pub fn proposal(
        &self,
        kernel: &Kernel,
        history: &History,
        id: ProposalId,
        base_view: ViewId,
        summary: &str,
    ) -> Result<ProposalDef, SelectionError> {
        same_store(self.store, kernel)?;
        let staleness = self.staleness(kernel, history);
        if !staleness.is_fresh() {
            return Err(SelectionError::Stale(staleness));
        }
        let mut ops = Vec::new();
        if let Some(span) = &self.span {
            // One rule, one implementation: the kernel decides what a summary is, and
            // this asks it. Restating "empty after trimming" and "not the source text"
            // here would be a second spelling free to drift from the first; the only
            // thing the selector adds is *when* the answer is asked for.
            match fold::summary_refusal(summary, &span.source_text) {
                None => {}
                Some(SummaryRefusal::Empty) => return Err(SelectionError::EmptySummary),
                Some(SummaryRefusal::IsSourceText) => return Err(SelectionError::SummaryIsSourceText),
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
    /// epoch, the kernel evicted it to keep its retained presentations bounded, or
    /// the host never saw this view. A selection planned against it cannot be
    /// replanned or restated: the span would have to be re-read from a projection
    /// the caller no longer holds.
    ViewDropped(ViewId),
    EpochMoved { planned: Epoch, found: Epoch },
    HistoryMoved { planned: HistoryRev, found: HistoryRev },
    /// A message inside the span is no longer accounted for the way the plan
    /// restates it: a newer commit covered it, pinned it, dropped it or omitted it.
    /// `planned` is what the selection recorded, `found` what the kernel accepts
    /// now.
    MaterialMoved { msg: MsgId, planned: Accounted, found: Accounted },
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
    /// The plan was cut from another store. Ids and revisions of two stores can agree by chance.
    WrongStore { expected: StoreId, found: StoreId },
    /// The render view and the history disagree about their epoch.
    StaleView { view: Epoch, history: Epoch },
    /// The render view rendered an earlier revision than the history holds.
    StaleRevision { view: HistoryRev, history: HistoryRev },
    /// The selection no longer describes the kernel and history it was handed —
    /// see [`SelectionStaleness`] for which part moved.
    Stale(SelectionStaleness),
    /// The summary is blank after trimming.
    EmptySummary,
    /// The summary is the text it was meant to replace.
    SummaryIsSourceText,
    /// A rollup named fewer than two blocks. One block is not a level.
    RollupTooSmall,
    /// A block the rollup named is gone: retired, carried into another epoch, or
    /// covering different material than when the rollup was picked.
    RollupMoved { block: BlockId },
    /// A child's summary was rewritten since the rollup was picked. The block is
    /// still there and still covers the same material; only its text is newer than
    /// the level above it would describe.
    RollupSummaryMoved { block: BlockId },
    /// The children do not cover one unbroken stretch of the history.
    RollupNotContiguous { block: BlockId },
    /// Strict ascent has run out: the deepest child already sits at the top of the
    /// scale, so no level above it exists. The kernel would accept a tie here; the
    /// policy does not make one.
    TierExhausted,
}

/// Refuse a plan the kernel's own store did not produce.
fn same_store(expected: StoreId, kernel: &Kernel) -> Result<(), SelectionError> {
    let (found, _) = kernel.identity();
    if expected == found {
        Ok(())
    } else {
        Err(SelectionError::WrongStore { expected, found })
    }
}

impl std::fmt::Display for SelectionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SelectionError::WrongStore { expected, found } => {
                write!(f, "plan was cut from store {:032x}, not {:032x}", expected.0, found.0)
            }
            SelectionError::StaleView { view, history } => {
                write!(f, "render view is from epoch {} but the history is at epoch {}", view.0, history.0)
            }
            SelectionError::StaleRevision { view, history } => {
                write!(f, "render view rendered revision {} but the history is at revision {}", view.0, history.0)
            }
            SelectionError::EmptySummary => write!(f, "summary is empty"),
            SelectionError::SummaryIsSourceText => write!(f, "summary is identical to its source text"),
            SelectionError::RollupTooSmall => write!(f, "a rollup needs at least two children"),
            SelectionError::RollupMoved { block } => {
                write!(f, "block {} is not the block this rollup was picked from", block.0)
            }
            SelectionError::RollupSummaryMoved { block } => write!(
                f,
                "block {} had its summary replaced since the rollup was picked; read it again and rewrite the parent",
                block.0
            ),
            SelectionError::RollupNotContiguous { block } => {
                write!(f, "block {} does not continue the stretch the rollup covers", block.0)
            }
            SelectionError::TierExhausted => {
                write!(f, "the children are already at the top of the tier scale")
            }
            SelectionError::Stale(why) => match why {
                SelectionStaleness::ViewDropped(view) => write!(f, "render view {} is gone", view.0),
                SelectionStaleness::EpochMoved { planned, found } => {
                    write!(f, "the history moved from epoch {} to epoch {} since the selection", planned.0, found.0)
                }
                SelectionStaleness::HistoryMoved { planned, found } => write!(
                    f,
                    "the history moved from revision {} to revision {} since the selection",
                    planned.0, found.0
                ),
                SelectionStaleness::MaterialMoved { msg, planned, found } => write!(
                    f,
                    "message {} was accounted {:?} when selected and is accounted {:?} now",
                    msg.0, planned, found
                ),
                SelectionStaleness::Fresh => write!(f, "the selection is fresh"),
            },
        }
    }
}

/// Select the advisory span from a frozen projection.
///
/// The kernel is read — for the accepted accounting and for the views it still
/// holds — and never mutated. `view` must describe the same epoch *and* revision
/// as `history`; anything else is refused as stale rather than planned against.
///
/// The release of every candidate is measured with the default
/// [`budget::CharsPerToken`] estimator. A host with a different size model calls
/// [`select_with`], which is the same selection with the estimator threaded through;
/// this function is that call with the default, so there is one selection algorithm
/// and not two.
pub fn select(
    kernel: &Kernel,
    history: &History,
    view: &RenderView,
    policy: &SelectionPolicy,
) -> Result<Selection, SelectionError> {
    select_with(kernel, history, view, policy, &budget::CharsPerToken)
}

/// [`select`], with the estimator the caller uses to measure a span's release.
///
/// The estimator is advisory and reaches no kernel call: it feeds
/// [`SelectedSpan::estimated_release`], which exists to be compared against
/// [`SelectionPolicy::min_release`] and to be shown to a host that wants a number.
/// It is a parameter rather than a policy field so that a policy stays plain data —
/// cloneable, comparable and storable — while the size model stays a piece of
/// behaviour the host owns.
pub fn select_with(
    kernel: &Kernel,
    history: &History,
    view: &RenderView,
    policy: &SelectionPolicy,
    estimator: &dyn Estimator,
) -> Result<Selection, SelectionError> {
    if view.epoch != history.epoch() {
        return Err(SelectionError::StaleView { view: view.epoch, history: history.epoch() });
    }
    if view.history_rev != history.rev() {
        return Err(SelectionError::StaleRevision { view: view.history_rev, history: history.rev() });
    }
    let ctx = Ctx { kernel, history, state: kernel.state(), policy, estimator };
    let end = view.slots.len().saturating_sub(policy.keep_recent);
    let mut run: Vec<&RenderSlot> = Vec::new();
    let mut span: Option<SelectedSpan> = None;
    for slot in view.slots.iter().take(end) {
        match slot {
            RenderSlot::Message { .. } => run.push(slot),
            // A summary slot ends the run: a span may not carry a block, and the
            // next run starts on the far side of it.
            RenderSlot::Summary { .. } => {
                span = run_candidate(&ctx, &run);
                run.clear();
                if span.is_some() {
                    break;
                }
            }
        }
    }
    if span.is_none() {
        span = run_candidate(&ctx, &run);
    }
    Ok(Selection {
        store: kernel.identity().0,
        view: view.id,
        epoch: view.epoch,
        history_rev: view.history_rev,
        order: history.items().iter().map(|m| m.id).collect(),
        span,
    })
}

struct Ctx<'a> {
    kernel: &'a Kernel,
    history: &'a History,
    state: &'a State,
    policy: &'a SelectionPolicy,
    /// The size model every candidate is measured with. Threaded from the caller
    /// rather than constructed here: a character-per-token rule restated in this
    /// module would be a second spelling of `budget`'s, free to drift from the one a
    /// host believes it is using.
    estimator: &'a dyn Estimator,
}

/// Try the run as a span, and if it is refused, try shorter spans inside it.
///
/// A refusal is local: a pinned message at the start of a run says nothing about
/// the material behind it, a group that crosses the recent tail says nothing about
/// the material in front of it, and a refusal at both ends says nothing about what
/// sits between them. Shrinking from one end only would starve the material behind
/// a refusal at the head, and shrinking from both ends one drop at a time would
/// still miss a segment that is bounded by obstacles on both sides — the run
/// `[pinned, a, b, c, cut-group]` has no legal prefix and no legal suffix, but
/// `[a, b, c]` is a perfectly good span.
///
/// So every contiguous window is tried, longest first and then leftmost first. The
/// first one that holds is the answer; nothing else about the run changes.
/// Dropping is the only repair. A span is never widened to absorb a refusal: the
/// refused material stays where it is, outside the span, and the kernel restates it
/// as it stands.
///
/// The run is located in the history once, before any window is tried, so trying a
/// window costs the window and not the history. The window count is quadratic in the
/// run either way; what the index removes is the history behind each of them. A
/// window that survives the contiguity check is then read once — its own messages for
/// groups, coverage and the summary, plus a scan of the live blocks — so a run that
/// yields no span and whose every window passes that check is cubic in its length and
/// pays one scan of the blocks per window. That is the price of a local refusal, paid
/// deliberately: the alternative is a rule that snaps.
fn run_candidate(ctx: &Ctx<'_>, run: &[&RenderSlot]) -> Option<SelectedSpan> {
    let shortest = ctx.policy.min_covered.max(1);
    if run.len() < shortest {
        return None;
    }
    let index = RunIndex::new(ctx.history, run);
    for len in (shortest..=run.len()).rev() {
        for start in 0..=run.len() - len {
            if let Some(span) = candidate(ctx, &index, run, start, len) {
                return Some(span);
            }
        }
    }
    None
}

/// Where every slot of a run sits in the history.
///
/// A run is a subsequence of the history, not a slice of it: whenever a commit
/// omitted a message the projection stops rendering it, so two slots that are
/// neighbours in the run can be far apart in the history. Locating the run once
/// turns "what does this window cover?" into two lookups instead of a scan, which
/// is what keeps the window search from being quadratic in the history as well as
/// in the run.
struct RunIndex<'a> {
    /// Every message of the history, in order.
    items: &'a [Message],
    /// For each slot of the run, its position in `items`. `None` when the history
    /// does not hold that message: the projection cannot invent one, and this is
    /// the cheap way to find out rather than trusting it.
    pos: Vec<Option<usize>>,
    /// How many of the first `i` slots were located, for every `i` up to the run's
    /// length. `located[i + 1] - located[i]` is one when slot `i` was found, so a
    /// window's slot count can be compared with its located count in constant time.
    /// Endpoints alone are not enough: a slot the history does not hold sits between
    /// two contiguous ones without moving either.
    located: Vec<usize>,
    /// First and last position of every group in the history. A group is whole or
    /// absent, so a span that holds one of its members has to hold this extent.
    groups: std::collections::HashMap<GroupId, (usize, usize)>,
}

impl<'a> RunIndex<'a> {
    fn new(history: &'a History, run: &[&RenderSlot]) -> RunIndex<'a> {
        let items = history.items();
        let mut groups: std::collections::HashMap<GroupId, (usize, usize)> = std::collections::HashMap::new();
        for (at, message) in items.iter().enumerate() {
            if let Some(group) = message.group {
                groups.entry(group).and_modify(|bounds| bounds.1 = at).or_insert((at, at));
            }
        }
        let mut pos = Vec::with_capacity(run.len());
        let mut at = 0;
        for slot in run {
            let RenderSlot::Message { msg } = slot else {
                pos.push(None);
                continue;
            };
            while at < items.len() && items[at].seq.0 < msg.seq.0 {
                at += 1;
            }
            if at < items.len() && items[at].id == msg.id {
                pos.push(Some(at));
                at += 1;
            } else {
                pos.push(None);
            }
        }
        let mut located = Vec::with_capacity(pos.len() + 1);
        located.push(0);
        for found in &pos {
            let seen = located.last().copied().unwrap_or(0) + usize::from(found.is_some());
            located.push(seen);
        }
        RunIndex { items, pos, located, groups }
    }

    /// The stretch of the history a window covers, when it covers a contiguous one
    /// at all.
    ///
    /// Two questions, both constant time. First every slot of the window has to be a
    /// message the history holds — a window whose ends are contiguous proves nothing
    /// about a slot between them that was never located, so the located count has to
    /// equal the window length. Then the ends have to be contiguous: the slots were
    /// located in order, so when the last position is exactly `len - 1` past the
    /// first, the window covers every message between its endpoints and nothing else.
    /// A larger gap is a message the projection hid, which the kernel calls
    /// `RangeError::NotContiguous`.
    fn window(&self, start: usize, len: usize) -> Option<(usize, usize)> {
        let end = start + len.checked_sub(1)?;
        if self.located.get(end + 1)? - self.located.get(start)? != len {
            return None;
        }
        let first = self.pos.get(start).copied().flatten()?;
        let last = self.pos.get(end).copied().flatten()?;
        if last + 1 - first == len {
            Some((first, last))
        } else {
            None
        }
    }
}

/// Turn a run of message slots into a span when every rule holds, or into nothing.
fn candidate(ctx: &Ctx<'_>, index: &RunIndex<'_>, run: &[&RenderSlot], start: usize, len: usize) -> Option<SelectedSpan> {
    let slots = run.get(start..start + len)?;
    let (RenderSlot::Message { msg: start_ref }, RenderSlot::Message { msg: end_ref }) =
        (slots.first()?, slots.last()?)
    else {
        return None;
    };

    // The span is a stretch of the history, so derive it from the history: every
    // message between the endpoints, in order. A window that skips one is not a
    // span and is refused here, before anything else is asked about it.
    let (first, last) = index.window(start, len)?;
    let span_of = &index.items[first..=last];
    if span_of.len() < ctx.policy.min_covered {
        return None;
    }
    if !whole_groups(index, span_of, first, last) {
        return None;
    }
    // Coverage already spent is not restated. A pinned message is covered *and*
    // retained, so its bytes still reach the model; restating it as a plain cover
    // would drop them, and restating it as a pinned cover needs the pin support
    // this layer does not carry yet.
    if span_of.iter().any(|m| matches!(ctx.state.accounting.get(&m.id), Some(a) if a.cover.is_some())) {
        return None;
    }
    // Dropped material is not material, whatever the view still shows. A view issued
    // before a commit that omitted one of its messages keeps listing it: the history
    // did not move, so nothing older notices, and the accounting now says the kernel
    // would not render it. Standing it again is the resurrection the kernel cannot
    // see — a plain cover over omitted material is not an overlap — so the question
    // is asked of the accounting here, per message, and not of the view.
    if span_of
        .iter()
        .any(|m| matches!(ctx.state.accounting.get(&m.id), Some(a) if !a.retain && a.cover.is_none()))
    {
        return None;
    }
    // A block that still stands inside the endpoints makes the span unacceptable
    // even when no disposition points at it: a restored block renders inline and
    // carries no cover, so the accounting cannot see it, and the kernel refuses
    // such a span as `RangeError::UnnamedBlockInSpan`. The block's own extent
    // answers the same question here.
    let lo = span_of.first()?.seq;
    let hi = span_of.last()?.seq;
    let stands_inside = ctx.kernel.state().blocks.iter().any(|(id, block)| {
        block.is_active()
            && matches!(ctx.kernel.block_span(*id), Some((blo, bhi)) if blo.0 >= lo.0 && bhi.0 <= hi.0)
    });
    if stands_inside {
        return None;
    }

    // Gross release, as the caller's estimator measures it. Nothing is subtracted for
    // the summary the host will write or for material the fold retains — neither
    // exists yet — so this is an upper bound on the saving, and the floor it is
    // compared against is a floor on gross release only. The comparison is strict:
    // a span at exactly `min_release` is proposed. A shortfall refuses this window
    // the same way a structural rule does, and the search moves on.
    // The estimator is the caller's, so nothing bounds what a single message reads: the
    // sum is the first place two large readings meet. A sum that panicked or wrapped
    // would make a span a candidate — or a crash — on the strength of a number that
    // cannot be represented, and neither reading is a release. An overflow therefore
    // refuses this window exactly like a shortfall: the release is not knowable here,
    // so it is not claimed.
    let Some(estimated_release) =
        span_of.iter().try_fold(0u64, |sum, m| sum.checked_add(ctx.estimator.tokens(&m.content)))
    else {
        return None;
    };
    if estimated_release < ctx.policy.min_release {
        return None;
    }

    let source_text = span_of.iter().map(|m| m.content.as_str()).collect::<Vec<_>>().join("\n");
    Some(SelectedSpan {
        start: RangePoint::Msg(MsgRef::clone(start_ref)),
        end: RangePoint::Msg(MsgRef::clone(end_ref)),
        covered: span_of.iter().map(|m| m.id).collect(),
        sources: span_of
            .iter()
            .map(|m| SourceMessage { msg: m.id, seq: m.seq, group: m.group, content: m.content.clone() })
            .collect(),
        accounted: span_of.iter().map(|m| ctx.kernel.accepted(m.id)).collect(),
        tier: tiers::SUMMARY,
        source_text,
        estimated_release,
    })
}

/// A span may not carry part of a group: every member of every group it touches
/// must be inside it, at both edges. The kernel checks the same rule on the range
/// endpoints (`RangeError::BoundarySplitsGroup`); checking it here means the policy
/// never proposes a span the host would have to widen.
///
/// `first` and `last` are the span's positions in the history, which is what the
/// group extents in [`RunIndex`] are measured against.
fn whole_groups(index: &RunIndex<'_>, span: &[Message], first: usize, last: usize) -> bool {
    span.iter().all(|message| match message.group {
        None => true,
        Some(group) => matches!(index.groups.get(&group), Some(&(glo, ghi)) if glo >= first && ghi <= last),
    })
}

// ---------------------------------------------------------------------------
// rollups: one block over blocks that already exist
// ---------------------------------------------------------------------------

/// How much a rollup may consume at once.
///
/// One field, because the host knows its own budget and this module does not. Any
/// value below two can never make a rollup — two children are the smallest that
/// can — so a cap of zero and a cap of one both mean "no rollup selection at all".
/// That is a legitimate way to switch the policy off, and it is the only one.
/// The crate supplies no default for this policy, so a caller names its fan-in.
///
/// ```compile_fail,E0599
/// let _ = folder_core::selection::RollupPolicy::default();
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RollupPolicy {
    /// Blocks a single rollup may consume. The scan stops at the cap and leaves
    /// the rest for the next call, so a host that wants a wider fan-in raises it
    /// rather than waiting for the policy to grow one on its own.
    pub max_children: usize,
}

/// One level up: a block that consumes blocks instead of messages.
///
/// The children are named in history order and their material is contiguous, so
/// the block this describes replaces one unbroken stretch of the history. The
/// covered messages are only a record of what the children already hold; the
/// kernel moves their coverage up when the children are consumed, so the plan
/// carries them and restates nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rollup {
    /// The store the children belong to. Capture refuses the rollup against any other store.
    pub store: StoreId,
    /// The blocks to consume, in history order.
    pub children: Vec<BlockId>,
    /// The messages those blocks cover, in history order.
    pub covered: Vec<MsgId>,
    /// Each child's `refolds` count when the rollup was picked, in the same order
    /// as `children`.
    ///
    /// A child whose summary is rewritten stays active, keeps its epoch and keeps
    /// its material, so nothing else here moves. The count is what moves, and it is
    /// the only trace that the text this rollup would stand on top of is gone.
    pub versions: Vec<u32>,
    /// Each child's summary text when the rollup was picked, in the same order as
    /// `children`. Two stores can hold the same blocks, versions and messages with
    /// different summaries, so capture compares this text as well.
    pub summaries: Vec<String>,
    /// One tier above the deepest child, as `tiers::for_children_checked` says.
    pub tier: u8,
}

impl Rollup {
    /// Turn the rollup into the one-op proposal that consumes its children.
    ///
    /// The kernel is the authority; what this checks is that the rollup still
    /// describes the state it was picked from. What a `Rollup` records is exactly
    /// `children`, `covered` and `versions` — the blocks, the messages they covered
    /// and their refold counts. It does not record the epoch, the history revision
    /// or the kernel revision it was picked in, so none of those is among the things
    /// this can tell apart.
    ///
    /// Every recorded field is re-checked against the live kernel and history: a
    /// child that was consumed, folded away, retired or invalidated is refused, as
    /// is one that no longer covers the recorded messages (or no longer covers them
    /// contiguously) — the kernel would refuse most of those too, but it cannot see
    /// that a child now covers *different* material when the proposal carries
    /// instead of restating. A child whose summary was rewritten is the same story
    /// from the other side: the block, its epoch and its material are all unchanged,
    /// so only [`Rollup::versions`] can tell.
    ///
    /// A reconciliation that re-stamps a surviving child into a new epoch is not by
    /// itself a reason to refuse: the child, its material and its summary are all
    /// unchanged, and the epoch is not part of what the rollup describes. The epoch
    /// clause below can only fire for a block that is active while stamped with an
    /// epoch other than the state's, which no kernel transition produces —
    /// `Kernel::reconcile` either re-stamps a survivor into the new epoch or retires
    /// it. A rollup carried across a rewrite is therefore accepted when its children
    /// survived it whole. To bind a plan to one accepted state, pass that state's
    /// `base_view`: `prepare` refuses a view from another epoch.
    ///
    /// The tier is recomputed from the live children and never taken from
    /// `self.tier`: a hand-built `Rollup` cannot skip a level, and running out of
    /// scale is [`SelectionError::TierExhausted`] rather than a legal `u8::MAX` tie.
    pub fn proposal(
        &self,
        kernel: &Kernel,
        history: &History,
        id: ProposalId,
        base_view: ViewId,
        summary: &str,
    ) -> Result<ProposalDef, SelectionError> {
        same_store(self.store, kernel)?;
        if self.children.len() < 2 {
            return Err(SelectionError::RollupTooSmall);
        }
        // One count per child, or the vector says nothing about this rollup. A short
        // one cannot be matched to the children it was supposed to describe and a long
        // one records counts for children this rollup does not name, so neither is the
        // "a child's summary moved" case — it is a rollup picked from other children,
        // and the remedy is to pick again, not to re-read a child. Reported against the
        // first child because the vector does not say which child it disagrees with.
        if self.versions.len() != self.children.len() {
            return Err(SelectionError::RollupMoved {
                block: self.children[0],
            });
        }
        let mut tiers_of_children = Vec::with_capacity(self.children.len());
        let mut expected = 0usize;
        let mut previous: Option<usize> = None;
        for (at, child) in self.children.iter().enumerate() {
            let Some(block) = kernel.state().blocks.get(child) else {
                return Err(SelectionError::RollupMoved { block: *child });
            };
            if !block.is_active() || block.epoch != kernel.state().epoch {
                return Err(SelectionError::RollupMoved { block: *child });
            }
            // Activity and epoch say the child is still the block that was picked;
            // they say nothing about its text. A refold keeps the block, the epoch
            // and the material and replaces the summary, so the count is the only
            // thing that moves — and the remedy is its own: read the child again and
            // rewrite the parent, rather than pick a different child.
            if self.versions[at] != block.refolds {
                return Err(SelectionError::RollupSummaryMoved { block: *child });
            }
            let (first, last) = covered_extent(kernel, history, *child)
                .ok_or(SelectionError::RollupMoved { block: *child })?;
            if let Some(previous) = previous {
                if first != previous + 1 {
                    return Err(SelectionError::RollupNotContiguous { block: *child });
                }
            }
            previous = Some(last);
            tiers_of_children.push(block.tier);
            // The material moved up when the child was made; the record has to
            // match it, or this rollup describes a state that is not here.
            for message in &history.items()[first..=last] {
                match self.covered.get(expected) {
                    Some(msg) if *msg == message.id => expected += 1,
                    _ => return Err(SelectionError::RollupMoved { block: *child }),
                }
            }
        }
        if expected != self.covered.len() {
            let block = self.children.first().copied().ok_or(SelectionError::RollupTooSmall)?;
            return Err(SelectionError::RollupMoved { block });
        }
        let tier = tiers::for_children_checked(&tiers_of_children).ok_or(SelectionError::TierExhausted)?;
        let joined = self
            .covered
            .iter()
            .filter_map(|id| history.items().iter().find(|m| m.id == *id))
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        match fold::summary_refusal(summary, &joined) {
            None => {}
            Some(SummaryRefusal::Empty) => return Err(SelectionError::EmptySummary),
            Some(SummaryRefusal::IsSourceText) => return Err(SelectionError::SummaryIsSourceText),
        }
        let dispositions = history.items().iter().map(|m| Disposition::carry(m.id)).collect();
        Ok(ProposalDef {
            id,
            base_view,
            ops: vec![Op::Fold {
                sources: Vec::new(),
                children: self.children.clone(),
                summary: summary.to_string(),
                tier,
            }],
            dispositions,
        })
    }
}

/// When a rollup is worth making, on top of the policy that says what it may consume.
///
/// Both numbers are the host's: the kernel and this module name the tier scale, not
/// the sizes that trigger a merge. So there is no default, and a gate that was never
/// chosen is not a gate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RollupGate {
    /// Absolute pending mass per tier, in estimated tokens. A tier this does not name
    /// is never due.
    pub thresholds: TierThresholds,
    /// The least share of the view's tokens the children's tier must hold. Checked
    /// with [`Ratio::at_least`], so a window of zero tokens is never due.
    pub tier_mass_share: Ratio,
    /// The tier this host stores its first summaries at. That tier is judged by `t1`,
    /// the next one by `t2`, and so on. [`tiers::SUMMARY`] for a host that uses this
    /// crate's scale; a host that stores its leaves at tier 0 says 0 here.
    pub leaf_tier: u8,
}

/// What [`rollup_when_due`] found. Every refusal carries the numbers it compared, so a
/// host can log why a merge was held back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RollupDue {
    /// The first candidate group that passes the gate.
    Due(Rollup),
    /// No two adjacent live blocks to roll up, or the policy is switched off.
    NoCandidate,
    /// The children's tier is named, but its active mass is short of the threshold.
    BelowThreshold { tier: u8, mass: u64, threshold: u64 },
    /// The threshold is met, but the tier holds less than the share of the view.
    BelowShare { tier: u8, mass: u64, view_tokens: u64, share: Ratio },
    /// The children's tier has no threshold in the gate, so it is never due.
    UnnamedTier { tier: u8 },
}

/// The first rollup the state allows, if any.
///
/// One ordered pass over the live blocks: each is measured by the messages it
/// still covers, the pass groups blocks whose material is adjacent, and the first
/// group of two or more becomes the rollup. Nothing is planned deeper than one
/// level — the host calls this again after the commit, so a second level sees the
/// block this one made.
///
/// Adjacency is required, although the kernel accepts non-adjacent children. It
/// accepts them because it cannot know better: a rollup of messages one to two and
/// five to six commits with covers `[1, 2, 5, 6]` and renders one summary whose
/// span still holds the loose messages three and four. Such a block claims a
/// stretch it does not own, so the policy does not make one.
///
/// A block already at the top of the tier scale is not a candidate: nothing can
/// sit above it, so it is a barrier. Its material still separates the groups on
/// either side of it, and the scan continues past it to the next group rather than
/// stopping at the first one that cannot be raised.
pub fn rollup(kernel: &Kernel, history: &History, policy: &RollupPolicy) -> Option<Rollup> {
    // Two children are the smallest a rollup can be, so any cap below two means
    // none at all. Said once, here: a cap of zero used to read as "no cap" further
    // down, and a policy that is off should not scan first to discover it.
    if policy.max_children < 2 {
        return None;
    }
    scan_groups(kernel, history, policy, false, |group| Some(build_rollup(kernel, history, group))).flatten()
}

/// The first rollup the state allows that the gate also finds due.
///
/// The groups are found as in [`rollup`], in the same order, with one more cut: a group
/// ends where the tier changes, so a merge only ever joins summaries of one tier. An
/// older, higher block therefore never holds back the leaves behind it. A group is due
/// when the active summaries in its tier add up to at least the tier's absolute
/// threshold and to at least `gate.tier_mass_share` of `view_tokens`. Both comparisons
/// are inclusive. A group that is not due does not end the scan; the next group is
/// tried, so a large window can still merge a later stretch.
///
/// The rollup's own tier is one above its children, as [`Rollup::tier`] records.
///
/// `view_tokens` must come from the same `estimator` ([`budget::view_tokens`]), or the
/// share is compared across two different measures. When no group is due, the
/// refusal reported is the first candidate group's, so the numbers describe the
/// group the scan would have taken first.
pub fn rollup_when_due(
    kernel: &Kernel,
    history: &History,
    policy: &RollupPolicy,
    gate: &RollupGate,
    view_tokens: u64,
    estimator: &dyn Estimator,
) -> RollupDue {
    // The same switch as `rollup`: a cap below two means no rollup selection at all.
    if policy.max_children < 2 {
        return RollupDue::NoCandidate;
    }
    let mass = active_mass_by_tier(kernel, estimator);
    let mut first_refusal: Option<RollupDue> = None;
    let due = scan_groups(kernel, history, policy, true, |group| {
        let tier = group.first()?.1;
        // The rung this crate names for the host's stored tier. A tier below the host's own
        // leaves has no rung.
        let rung = tier.checked_sub(gate.leaf_tier).and_then(|up| up.checked_add(tiers::SUMMARY));
        let Some(threshold) = rung.and_then(|rung| gate.thresholds.for_tier(rung)) else {
            first_refusal.get_or_insert(RollupDue::UnnamedTier { tier });
            return None;
        };
        let tier_mass = mass.get(&tier).copied().unwrap_or(0);
        if tier_mass < threshold {
            first_refusal.get_or_insert(RollupDue::BelowThreshold { tier, mass: tier_mass, threshold });
            return None;
        }
        if !gate.tier_mass_share.at_least(tier_mass, view_tokens) {
            first_refusal.get_or_insert(RollupDue::BelowShare {
                tier,
                mass: tier_mass,
                view_tokens,
                share: gate.tier_mass_share,
            });
            return None;
        }
        // `build_rollup` fails only at the top of the tier scale, which no named
        // threshold reaches, so a due group is always built.
        build_rollup(kernel, history, group).map(RollupDue::Due)
    });
    match due {
        Some(outcome) => outcome,
        None => first_refusal.unwrap_or(RollupDue::NoCandidate),
    }
}

/// A candidate block: its id, tier, first and last covered message index, and refold count.
type Row = (BlockId, u8, usize, usize, u32);

/// Walks the candidate groups in history order and returns the first answer `visit`
/// gives for a group.
///
/// A group is a run of adjacent live blocks, cut when the fan-in cap is reached. `visit`
/// sees only groups of two or more. Returning `None` moves the scan on to the next group.
/// With `one_tier`, a group also ends where the tier changes.
fn scan_groups<T>(
    kernel: &Kernel,
    history: &History,
    policy: &RollupPolicy,
    one_tier: bool,
    mut visit: impl FnMut(&[Row]) -> Option<T>,
) -> Option<T> {
    let mut rows: Vec<Row> = Vec::new();
    for (id, block) in &kernel.state().blocks {
        if !block.is_active() {
            continue;
        }
        // A block at the top of the scale can never be nested — no level exists
        // above it — so it is a barrier rather than a child. It is skipped, not
        // passed over: it still covers material, so it leaves a positional gap that
        // adjacency cannot bridge, and the material on the other side starts a new
        // group. Its presence must not end the scan either; there is usually
        // another group behind it.
        if block.tier == u8::MAX {
            continue;
        }
        // A block whose material is not one unbroken stretch cannot be grouped
        // honestly, and a restored block covers nothing at all.
        if let Some((first, last)) = covered_extent(kernel, history, *id) {
            rows.push((*id, block.tier, first, last, block.refolds));
        }
    }
    rows.sort_by_key(|row| (row.2, row.0.0));

    let mut group: Vec<Row> = Vec::new();
    for row in rows {
        let adjacent = group.last().is_some_and(|last| row.2 == last.3 + 1 && (!one_tier || row.1 == last.1));
        if !group.is_empty() && (!adjacent || group.len() == policy.max_children) {
            if group.len() >= 2 {
                if let Some(found) = visit(&group) {
                    return Some(found);
                }
            }
            group.clear();
        }
        group.push(row);
    }
    if group.len() >= 2 {
        visit(&group)
    } else {
        None
    }
}

/// Total estimated tokens of the active summaries, keyed by tier. One pass, so the
/// scan does not re-read every summary for every group it tries.
fn active_mass_by_tier(kernel: &Kernel, estimator: &dyn Estimator) -> BTreeMap<u8, u64> {
    let mut mass: BTreeMap<u8, u64> = BTreeMap::new();
    for block in kernel.state().blocks.values().filter(|block| block.is_active()) {
        let entry = mass.entry(block.tier).or_insert(0);
        *entry = entry.saturating_add(estimator.tokens(&block.summary));
    }
    mass
}

fn build_rollup(kernel: &Kernel, history: &History, group: &[Row]) -> Option<Rollup> {
    let tiers_of_children: Vec<u8> = group.iter().map(|row| row.1).collect();
    let tier = tiers::for_children_checked(&tiers_of_children)?;
    let children = group.iter().map(|row| row.0).collect();
    let versions = group.iter().map(|row| row.4).collect();
    let summaries = group
        .iter()
        .map(|row| kernel.state().blocks.get(&row.0).map(|block| block.summary.clone()))
        .collect::<Option<Vec<String>>>()?;
    let mut covered = Vec::new();
    for row in group {
        covered.extend(history.items()[row.2..=row.3].iter().map(|m| m.id));
    }
    Some(Rollup { store: kernel.identity().0, children, covered, versions, summaries, tier })
}

/// Where a block's material starts and ends in the history, when it covers one
/// unbroken stretch of it.
///
/// Read from the accounting, not from the block's declared sources: after a rollup
/// the coverage moved up and the child's own source list no longer describes what
/// it stands for. `None` means the block covers nothing — a restored block, or one
/// whose material has already moved — or covers a stretch with holes in it, which
/// nothing may group.
fn covered_extent(kernel: &Kernel, history: &History, block: BlockId) -> Option<(usize, usize)> {
    let mut first = None;
    let mut last = None;
    let mut covered = 0usize;
    for (at, message) in history.items().iter().enumerate() {
        if matches!(kernel.state().accounting.get(&message.id), Some(a) if a.cover == Some(block)) {
            first.get_or_insert(at);
            last = Some(at);
            covered += 1;
        }
    }
    let (first, last) = (first?, last?);
    if covered == last - first + 1 {
        Some((first, last))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::budget::Estimator;

    /// An estimator whose per-message reading is already at the top of `u64`:
    /// any span of two messages overflows the release sum.
    struct Astronomical;

    impl Estimator for Astronomical {
        fn tokens(&self, _text: &str) -> u64 {
            u64::MAX
        }
    }

    #[test]
    fn an_estimate_that_overflows_the_sum_is_not_a_release() {
        let mut history = History::new();
        history.append("one");
        history.append("two");
        history.append("three");
        let mut kernel = Kernel::new(&history);
        let view = kernel.issue_render_view(&history).expect("a projection is issued");
        let policy = SelectionPolicy { keep_recent: 1, min_covered: 2, min_release: 0 };

        let selection = select_with(&kernel, &history, &view, &policy, &Astronomical)
            .expect("an unrepresentable estimate is a refusal, not an error");

        assert!(
            selection.span.is_none(),
            "a release sum that overflowed is not a release: the window must not be proposed \
             on the strength of a number that cannot be represented"
        );
    }

    /// Fold one contiguous stretch of the history into a block, the way a host would:
    /// a view of the whole projection, the refs for the span, and `cover` for the
    /// messages inside it, `carry` for everything else.
    fn fold_span(
        kernel: &mut Kernel,
        history: &History,
        id: u64,
        span: (usize, usize),
        summary: &str,
    ) -> BlockId {
        let view = kernel.issue_view(history).expect("a projection is issued");
        let sources: Vec<MsgRef> = (span.0..=span.1)
            .map(|at| {
                kernel
                    .view(view)
                    .expect("the view is live")
                    .msg_ref_at(at)
                    .expect("the span is inside the projection")
            })
            .collect();
        let dispositions = history
            .items()
            .iter()
            .enumerate()
            .map(|(at, message)| {
                if at >= span.0 && at <= span.1 {
                    Disposition::cover(message.id, 0)
                } else {
                    Disposition::carry(message.id)
                }
            })
            .collect();
        let def = ProposalDef {
            id: ProposalId(id),
            base_view: view,
            ops: vec![Op::Fold {
                sources,
                children: Vec::new(),
                summary: summary.to_string(),
                tier: 1,
            }],
            dispositions,
        };
        let prepared = kernel.prepare(history, def).expect("the fold is plannable");
        match kernel.accept(history, &prepared).expect("the fold commits") {
            crate::kernel::AcceptOutcome::Committed { blocks, .. } => blocks[0],
            other => panic!("a fold commits: {other:?}"),
        }
    }

    #[test]
    fn a_rollup_does_not_record_the_epoch_it_was_picked_in() {
        let mut history = History::new();
        for text in ["alpha", "beta", "gamma", "delta"] {
            history.append(text);
        }
        let mut kernel = Kernel::new(&history);
        let first = fold_span(&mut kernel, &history, 1, (0, 1), "first pair");
        let second = fold_span(&mut kernel, &history, 2, (2, 3), "second pair");

        let policy = RollupPolicy { max_children: 4 };
        let picked = rollup(&kernel, &history, &policy).expect("the two children are adjacent");
        assert_eq!(
            picked.children,
            vec![first, second],
            "the rollup names the live children in history order"
        );

        // A rewrite that keeps every identity and content: a new epoch, and every
        // surviving block re-stamped into it. The rollup records no epoch, so this
        // is not something it can notice — and not something it needs to, because
        // the children, their material and their summaries are unchanged.
        let authored = history.carry_all();
        history.rewrite(&authored).expect("a rewrite of the same messages");
        let reconciliation = kernel.reconcile(&history);
        assert_eq!(
            reconciliation,
            crate::kernel::Reconciliation::Reconciled {
                from: Epoch(1),
                to: Epoch(2),
                kept: vec![first, second],
                invalidated: Vec::new(),
                commit_rev: kernel.state().commit_rev,
            },
            "an unchanged rewrite re-stamps both children and invalidates neither"
        );
        assert_eq!(kernel.state().blocks[&first].epoch, Epoch(2), "the child survives into the new epoch");

        let view = kernel.issue_view(&history).expect("a projection is issued");
        let planned = picked
            .proposal(&kernel, &history, ProposalId(3), view, "both pairs at once")
            .expect("a child that survived the rewrite whole still describes the same material");
        assert!(
            matches!(&planned.ops[0], Op::Fold { children, .. } if children == &vec![first, second]),
            "the plan consumes exactly the recorded children: {:?}",
            planned.ops
        );

        // The other half of the narrowed claim: a rewrite that changes material a
        // child stands on invalidates that child, and a rollup still naming it is
        // refused rather than planned against.
        let mut changed = history.carry_all();
        changed[0].content = "alpha, reworded".to_string();
        history.rewrite(&changed).expect("a rewrite of one message");
        kernel.reconcile(&history);
        assert!(!kernel.state().blocks[&first].is_active(), "the child whose material moved is retired");
        assert!(kernel.state().blocks[&second].is_active(), "the untouched child survives");
        let view = kernel.issue_view(&history).expect("a projection is issued");
        assert_eq!(
            picked.proposal(&kernel, &history, ProposalId(4), view, "both pairs at once"),
            Err(SelectionError::RollupMoved { block: first }),
            "a rollup naming a retired child is refused, not planned against"
        );
    }
}
