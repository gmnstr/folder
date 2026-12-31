//! Explicit-range folding and the model-visible projection.
//!
//! The range form is the same fold as `Op::Fold` with a different selector: the
//! caller names the span it wants folded, and the kernel derives the source set
//! from the history between the endpoints. Every rule that an explicit source
//! list satisfies implicitly (ascending order, whole groups, no double coverage)
//! has to be *checked* here, because a span is a weaker statement than a list.
//!
//! The renderer is a pure function of committed state: it never mutates, never
//! guesses, and fails closed on any state it cannot account for. A rendered
//! projection can be frozen into a `RenderView`, which is what a host actually
//! shows and cites; blocks inside a projection are named by `BlockRef`, never by
//! their slot label.

use super::*;

use crate::history::Message;

/// One endpoint of a range. A message is named by its capability, a folded span by
/// the block capability standing for it, so the host never has to translate a
/// summary back into the messages it replaced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RangePoint {
    Msg(MsgRef),
    Block(BlockRef),
}

impl From<MsgRef> for RangePoint {
    fn from(r: MsgRef) -> Self {
        RangePoint::Msg(r)
    }
}

impl From<BlockRef> for RangePoint {
    fn from(r: BlockRef) -> Self {
        RangePoint::Block(r)
    }
}

/// An inclusive span of the history, named by two references. `start` and `end`
/// are references, not display strings: they carry the view, epoch, identity and
/// order token the caller actually saw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FoldRange {
    pub start: RangePoint,
    pub end: RangePoint,
}

/// Why a range-selected fold cannot be prepared. Each variant names one rule, so
/// a caller can repair the range instead of guessing which check fired. None of
/// these are repaired implicitly: no snapping, no neighbour expansion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RangeError {
    /// `start` orders after `end`.
    Reversed { start: Seq, end: Seq },
    /// A message inside the span carries no `cover` disposition for this op, so
    /// the range would fold something it does not name.
    NotContiguous { at: MsgId },
    /// The span includes a message that a committed block already represents.
    OverlapsCommitted { at: MsgId, block: BlockId },
    /// The span boundary cuts a declared group: the host must widen the range.
    BoundarySplitsGroup { at: MsgId, group: GroupId },
    /// The span contains an active block the op does not declare as a child: the
    /// range would replace a summary it never named.
    UnnamedBlockInSpan { block: BlockId },
    /// A declared child lies partly outside the span: consuming it would fold
    /// material the range does not reach.
    BlockOutsideSpan { block: BlockId },
    /// The summary is empty once trimmed.
    EmptySummary,
    /// The summary is byte-identical to the concatenated source text: that is a
    /// copy, not a compression.
    SummaryIsSourceText,
}

impl std::fmt::Display for RangeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RangeError::Reversed { start, end } => write!(f, "range is reversed: start {} after end {}", start.0, end.0),
            RangeError::NotContiguous { at } => write!(f, "range span does not cover message {}", at.0),
            RangeError::OverlapsCommitted { at, block } => {
                write!(f, "range span includes message {} already covered by block {}", at.0, block.0)
            }
            RangeError::BoundarySplitsGroup { at, group } => {
                write!(f, "range boundary at message {} splits group {}", at.0, group.0)
            }
            RangeError::UnnamedBlockInSpan { block } => {
                write!(f, "range span contains block {} which the op does not declare as a child", block.0)
            }
            RangeError::BlockOutsideSpan { block } => {
                write!(f, "declared child block {} is not contained in the range", block.0)
            }
            RangeError::EmptySummary => write!(f, "summary is empty"),
            RangeError::SummaryIsSourceText => write!(f, "summary is identical to the source text"),
        }
    }
}

/// One item of the model-visible projection, in render order. A summary stands in
/// for everything it covers; a message is rendered because it survived.
///
/// Summaries are emitted in a single leading append-ordered zone (ascending
/// `BlockId` / commit order) ahead of all unfolded verbatim messages (ascending
/// `Seq` order).
///
/// `at` is the order token of the earliest message the summary currently covers.
/// `first_seq` is the earliest token its material reaches transitively. The two
/// differ as soon as a block covers material that starts earlier than the part of
/// it that still renders (a retained message, a split frontier).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Rendered {
    Message { msg: MsgId, seq: Seq, content: String },
    Summary { block: BlockId, summary: String, covers: Vec<MsgId>, at: Seq, first_seq: Seq },
}

/// One slot of a frozen projection. A message slot carries the capability the host
/// may cite; a summary slot carries the block capability and the text the model saw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RenderSlot {
    Message { msg: MsgRef },
    Summary { block: BlockRef, summary: String, covers: Vec<MsgId> },
}

/// The projection exactly as it was shown: an immutable, self-describing record of
/// what the model saw and which capabilities to cite for it. Slots are positions in
/// this view only; they are never references to durable state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenderView {
    pub id: ViewId,
    pub store: StoreId,
    pub incarnation: Incarnation,
    pub epoch: Epoch,
    pub history_rev: HistoryRev,
    pub slots: Vec<RenderSlot>,
}

impl RenderView {
    /// The message capability this projection presented for `id`, if any. A
    /// message that was folded into a summary is not presented, so it has none.
    pub fn slot_message(&self, id: MsgId) -> Option<&MsgRef> {
        self.slots.iter().find_map(|s| match s {
            RenderSlot::Message { msg } if msg.id == id => Some(msg),
            _ => None,
        })
    }

    /// The block capability at one position, if the position is a summary.
    pub fn slot_block(&self, slot: usize) -> Option<&BlockRef> {
        match self.slots.get(slot) {
            Some(RenderSlot::Summary { block, .. }) => Some(block),
            _ => None,
        }
    }

    /// A presentation label for one position (`m00007` or `b00002`). Labels are
    /// never accepted back as references.
    pub fn slot_label(&self, slot: usize) -> Option<String> {
        match self.slots.get(slot)? {
            RenderSlot::Message { msg } => Some(format!("m{:05}", msg.seq.0)),
            RenderSlot::Summary { block, .. } => Some(format!("b{:05}", block.block.0)),
        }
    }

    /// The text of this projection, line per slot, as the model received it.
    pub fn text(&self) -> String {
        let mut out = String::new();
        for (i, slot) in self.slots.iter().enumerate() {
            let label = self.slot_label(i).unwrap_or_default();
            out.push_str(&label);
            out.push_str(": ");
            match slot {
                RenderSlot::Message { msg } => out.push_str(&msg.content),
                RenderSlot::Summary { summary, .. } => out.push_str(summary),
            }
            out.push('\n');
        }
        out
    }
}

impl Kernel {
    /// Resolve one range-selected op into a pending block. Called from `resolve`,
    /// so a range candidate is revalidated at acceptance exactly like a source
    /// list; `dispositions` is consulted because the proposal must name every
    /// message the span folds, and `consumed` records the blocks this proposal
    /// retires so a range may fold over material it is explicitly taking over.
    pub(crate) fn expand_range(
        &self,
        history: &History,
        oi: usize,
        index: usize,
        range: &FoldRange,
        children: &[BlockId],
        summary: &str,
        tier: u8,
        dispositions: &[Disposition],
        consumed: &mut BTreeMap<BlockId, usize>,
        presented: &Presented,
    ) -> Result<PendingBlock, Fault> {
        let (start, _) = self.range_point(history, oi, 0, &range.start, presented)?;
        let (_, end) = self.range_point(history, oi, 1, &range.end, presented)?;
        if start.0 > end.0 {
            return Err(Fault::Range { op: oi, err: RangeError::Reversed { start, end } });
        }
        // The span is defined by order tokens, not by array positions: a rewrite
        // reassigns tokens and the range is then simply a different span.
        let span: Vec<&Message> =
            history.items().iter().filter(|m| m.seq.0 >= start.0 && m.seq.0 <= end.0).collect();
        // An empty span is not reachable, and both endpoint shapes carry that
        // invariant, by different mechanisms. A `RangePoint::Msg` endpoint is pinned by
        // `check_history_identity` to a message of *this* history whose `seq` it names,
        // so `start` selects at least that message. A `RangePoint::Block` endpoint takes
        // its tokens from `block_span`, which reads `state.binding.items`, and every
        // entry to a fold (`prepare`, `accept`) passes `check_binding` first, which
        // requires the given history to be epoch-equal to and prefix-identical with that
        // binding — so the block's lowest token is a message of this history at or after
        // `start`, and `block_span` answers with its lowest and highest token, never an
        // empty pair. `Reversed` above answers the remaining ordering mistake, and no
        // `RangeError` variant means "the range holds nothing" because no range a caller
        // can write holds nothing. Reaching the branch below therefore means the binding
        // no longer agrees with the history it is applied to — plan drift — not that a
        // caller wrote an inverted span.
        debug_assert!(!span.is_empty(), "both range endpoints are messages inside their own span");
        if span.is_empty() {
            return Err(Fault::Defect(Defect::PlanDrift));
        }
        self.check_range_groups(oi, &span, history)?;
        // A summary inside the span is material this op is replacing: it must be
        // declared, because the new summary has to account for everything the old
        // one stood for.
        self.check_span_blocks(oi, start, end, children)?;
        let ids: Vec<MsgId> = span.iter().map(|m| m.id).collect();
        self.check_overlap(oi, &ids, children, None)?;
        check_range_coverage(oi, index, &span, dispositions, children, self)?;
        check_range_summary(oi, summary, &span)?;
        self.check_children(oi, children, index, consumed)?;
        self.check_tier_above_children(oi, children, tier)?;
        let items: Vec<ViewItem> = span.iter().map(|m| ViewItem::of(m)).collect();
        Ok(PendingBlock {
            epoch: history.epoch(),
            tier,
            summary: summary.to_string(),
            sources: items,
            children: children.to_vec(),
            copied: Vec::new(),
        })
    }

    /// Every endpoint resolves to an order token: a message to its own token, a
    /// block to the span of everything it represents.
    fn range_point(
        &self,
        history: &History,
        oi: usize,
        index: usize,
        p: &RangePoint,
        presented: &Presented,
    ) -> Result<(Seq, Seq), Fault> {
        match p {
            RangePoint::Msg(r) => {
                self.validate_ref_with(history, r, presented)
                    .map_err(|err| Fault::Ref { op: oi, index, err })?;
                Ok((r.seq, r.seq))
            }
            RangePoint::Block(r) => {
                let block = self.validate_block_ref(r).map_err(|err| Fault::Ref { op: oi, index, err })?;
                self.block_span(block).ok_or(Fault::Ref { op: oi, index, err: RefError::UnknownBlock(block) })
            }
        }
    }

    /// Blocks the span covers must be declared; declared children must be inside.
    fn check_span_blocks(&self, oi: usize, start: Seq, end: Seq, children: &[BlockId]) -> Result<(), Fault> {
        for c in children {
            if let Some((lo, hi)) = self.block_span(*c) {
                if lo.0 < start.0 || hi.0 > end.0 {
                    return Err(Fault::Range { op: oi, err: RangeError::BlockOutsideSpan { block: *c } });
                }
            }
        }
        for (id, b) in &self.state.blocks {
            if !b.is_active() {
                continue;
            }
            let (lo, hi) = match self.block_span(*id) {
                Some(span) => span,
                None => continue,
            };
            if lo.0 >= start.0 && hi.0 <= end.0 && !children.contains(id) {
                return Err(Fault::Range { op: oi, err: RangeError::UnnamedBlockInSpan { block: *id } });
            }
        }
        Ok(())
    }

    /// No source may already be represented by a committed block, unless this op
    /// consumes that block or supersedes it as a decomposition target: then the
    /// material changes hands rather than being attributed twice. Every spelling of
    /// a block-producing op shares this rule.
    pub(crate) fn check_overlap(
        &self,
        oi: usize,
        ids: &[MsgId],
        children: &[BlockId],
        supersedes: Option<BlockId>,
    ) -> Result<(), Fault> {
        for &id in ids {
            if let Some(block) = self.state.accounting.get(&id).and_then(|a| a.cover) {
                if children.contains(&block) || supersedes == Some(block) {
                    continue;
                }
                return Err(Fault::Range { op: oi, err: RangeError::OverlapsCommitted { at: id, block } });
            }
        }
        Ok(())
    }

    /// A declared group is atomic: if any member lies outside the span, the span
    /// cuts the group and must be widened by the host. `at` names the boundary the
    /// caller would have to move: the span's first message when the stray member
    /// precedes the span, the span's last message when it follows.
    fn check_range_groups(&self, oi: usize, span: &[&Message], history: &History) -> Result<(), Fault> {
        let (head, tail) = (span[0].id, span[span.len() - 1].id);
        let inside: BTreeSet<MsgId> = span.iter().map(|m| m.id).collect();
        let mut checked: BTreeSet<GroupId> = BTreeSet::new();
        for m in span {
            let group = match m.group {
                Some(g) => g,
                None => continue,
            };
            if !checked.insert(group) {
                continue;
            }
            for member in history.members(group) {
                if inside.contains(&member.id) {
                    continue;
                }
                let at = if member.seq.0 < span[0].seq.0 { head } else { tail };
                return Err(Fault::Range { op: oi, err: RangeError::BoundarySplitsGroup { at, group } });
            }
        }
        Ok(())
    }

    /// The current model-visible projection: one leading append-ordered summary
    /// zone (ascending `BlockId`, i.e. commit order), followed by all unfolded
    /// verbatim messages in ascending order-token (`Seq`) order.
    ///
    /// Rules, in the order they are applied per item: a message beyond the
    /// committed binding renders verbatim (an append is never dropped); a bound
    /// message must be accounted for or this fails; a retained message always
    /// renders verbatim, even when a block also covers it; a covered message that
    /// is not retained renders nothing verbatim, and each active block covering at
    /// least one bound message renders once in the leading summary zone ordered by
    /// `BlockId`; an omitted message renders nothing.
    pub fn render(&self, history: &History) -> Result<Vec<Rendered>, ProjectionError> {
        // A rewrite opens a new epoch and must be reconciled before anything is
        // rendered: the accepted projection describes the previous epoch, and a
        // summary that survived it may no longer stand for the bytes in its span.
        if history.epoch() != self.state.epoch {
            return Err(ProjectionError::StaleEpoch { expected: self.state.epoch, found: history.epoch() });
        }
        // The epoch is only the coarse gate: within one epoch a host can still
        // hand back a history whose bound prefix changed behind its ids. Projecting
        // that would print bytes the kernel never accepted, so the binding is
        // checked here too, and a divergence is refused rather than repaired.
        self.check_binding(history).map_err(ProjectionError::Bind)?;
        self.check_accounting_state()?;
        let mut walk = RenderWalk::new(self)?;
        let mut order: Vec<&Message> = history.items().iter().collect();
        order.sort_by_key(|m| m.seq.0);
        walk.messages.reserve(order.len());
        for m in order {
            walk.push(m)?;
        }
        Ok(walk.finish())
    }

    /// Where each block must render: the order token of its earliest covered
    /// message. Two blocks claiming one position is a contradiction, not a
    /// tie-break: it would mean two summaries replace the same span.
    fn render_plan(&self) -> Result<BTreeMap<BlockId, RenderPlan>, ProjectionError> {
        let mut plan: BTreeMap<BlockId, RenderPlan> = BTreeMap::new();
        let mut taken: BTreeMap<Seq, BlockId> = BTreeMap::new();
        for m in &self.state.binding.items {
            let accounted = match self.state.accounting.get(&m.id) {
                Some(a) => *a,
                None => continue,
            };
            let block = match accounted.cover {
                Some(b) => b,
                None => continue,
            };
            if let Some(previous) = taken.get(&m.seq) {
                if *previous != block {
                    return Err(ProjectionError::DuplicateBlockPosition { first: *previous, second: block });
                }
            }
            taken.insert(m.seq, block);
            plan.entry(block).or_insert(RenderPlan { at: m.seq });
        }
        // Provenance order is not a render position and is deliberately not checked
        // here: two blocks may begin at the same token — a split frontier does — while
        // each still renders at the first message it actually covers.
        Ok(plan)
    }

    /// Build the summary item for one block. `at` is the slot the walk emits it at,
    /// taken from the plan; `first_seq` is the earliest order token the block
    /// represents transitively, so a chained or copied block reports the start of the
    /// material it stands for, not of its own source list.
    fn render_summary(
        &self,
        block: BlockId,
        plan: &BTreeMap<BlockId, RenderPlan>,
        msg: MsgId,
    ) -> Result<Rendered, ProjectionError> {
        let b = match self.state.blocks.get(&block) {
            Some(b) if b.epoch == self.state.epoch && b.is_active() => b,
            _ => return Err(ProjectionError::DanglingCover { msg, block }),
        };
        let at = match plan.get(&block) {
            Some(entry) => entry.at,
            None => return Err(ProjectionError::DanglingCover { msg, block }),
        };
        let first_seq = self.block_anchor(block).unwrap_or(at);
        let covers: Vec<MsgId> = self
            .state
            .binding
            .items
            .iter()
            .filter(|m| self.state.accounting.get(&m.id).and_then(|a| a.cover) == Some(block))
            .map(|m| m.id)
            .collect();
        Ok(Rendered::Summary { block, summary: b.summary.clone(), covers, at, first_seq })
    }
}

/// One pass of `render`: the per-message rules, with the walk state (which blocks
/// have already rendered) held explicitly rather than in locals of one long loop.
/// Active summaries are buffered by `BlockId` (commit order) so `finish` emits
/// one leading append-ordered summary zone ahead of all verbatim messages.
struct RenderWalk<'k> {
    kernel: &'k Kernel,
    pristine: bool,
    bound: BTreeSet<MsgId>,
    plan: BTreeMap<BlockId, RenderPlan>,
    emitted: BTreeSet<BlockId>,
    /// One source set per block, built on first use. `check_cover` asks the same
    /// question of every covered message, so answering it from a fresh walk each
    /// time costs a full tree per message; the cache makes rendering linear in
    /// the width of the blocks it walks.
    sources: BTreeMap<BlockId, BTreeSet<MsgId>>,
    summaries: BTreeMap<BlockId, Rendered>,
    messages: Vec<Rendered>,
}

impl<'k> RenderWalk<'k> {
    fn new(kernel: &'k Kernel) -> Result<Self, ProjectionError> {
        Ok(Self {
            kernel,
            // Before the first commit there is no accepted projection to honour,
            // so every message is simply itself — the same "nothing accepted yet"
            // case `projection()` reports as `Ok(None)`.
            pristine: kernel.state.commit_rev.0 == 0 && kernel.state.accounting.is_empty(),
            bound: kernel.state.binding.items.iter().map(|m| m.id).collect(),
            plan: kernel.render_plan()?,
            emitted: BTreeSet::new(),
            sources: BTreeMap::new(),
            summaries: BTreeMap::new(),
            messages: Vec::new(),
        })
    }

    fn push(&mut self, m: &Message) -> Result<(), ProjectionError> {
        // Even an unbound input must never bypass a durable identity obligation.
        if self.kernel.state.excluded.contains(&m.id) && !self.bound.contains(&m.id) {
            return Err(ProjectionError::ExcludedMessage(m.id));
        }
        if self.pristine || !self.bound.contains(&m.id) {
            self.verbatim(m);
            return Ok(());
        }
        let accounted = *self.kernel.state.accounting.get(&m.id).ok_or(ProjectionError::Unaccounted(m.id))?;
        Kernel::check_disposition(m.id, &accounted)?;
        if accounted.retain {
            self.verbatim(m);
        }
        let block = match accounted.cover {
            Some(block) => block,
            None => return Ok(()),
        };
        self.kernel.state.check_cover(m.id, block, &mut self.sources)?;
        if self.plan.get(&block).map(|p| p.at) == Some(m.seq) && self.emitted.insert(block) {
            let summary = self.kernel.render_summary(block, &self.plan, m.id)?;
            self.summaries.insert(block, summary);
        }
        Ok(())
    }

    fn verbatim(&mut self, m: &Message) {
        self.messages.push(Rendered::Message { msg: m.id, seq: m.seq, content: m.content.clone() });
    }

    fn finish(self) -> Vec<Rendered> {
        let mut out = Vec::with_capacity(self.summaries.len() + self.messages.len());
        out.extend(self.summaries.into_values());
        out.extend(self.messages);
        out
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RenderPlan {
    at: Seq,
}

/// The span must name every message it folds: either one `cover` disposition for
/// this op, or a carried disposition whose accepted cover is a block this op
/// consumes. Skipping a message here would fold text the caller never named.
///
/// `oi` is the operation ordinal and only labels diagnostics; `cover` indexes the
/// block-producing operations, so the block this op will become is `produced`.
fn check_range_coverage(
    oi: usize,
    produced: usize,
    span: &[&Message],
    dispositions: &[Disposition],
    children: &[BlockId],
    kernel: &Kernel,
) -> Result<(), Fault> {
    for m in span {
        let named = dispositions.iter().any(|d| {
            if d.msg != m.id {
                return false;
            }
            if d.carry {
                return kernel.state.accounting.get(&m.id).and_then(|a| a.cover).map(|b| children.contains(&b)).unwrap_or(false);
            }
            d.cover == Some(produced)
        });
        if !named {
            return Err(Fault::Range { op: oi, err: RangeError::NotContiguous { at: m.id } });
        }
    }
    Ok(())
}

/// The two ways a caller-supplied summary is not a summary: empty after trimming,
/// or the source text copied through.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SummaryRefusal {
    Empty,
    IsSourceText,
}

/// A caller-supplied summary must be a summary: non-empty after trimming, and not
/// the source text copied through. Both spellings ask the same question, so they
/// share one answer — and the answer lives here, once, so a caller that wants to
/// refuse a blank summary early asks this function instead of restating the rule.
pub(crate) fn summary_refusal(summary: &str, joined: &str) -> Option<SummaryRefusal> {
    if summary.trim().is_empty() {
        return Some(SummaryRefusal::Empty);
    }
    if summary.trim() == joined.trim() {
        return Some(SummaryRefusal::IsSourceText);
    }
    None
}

pub(crate) fn check_summary(oi: usize, summary: &str, joined: &str) -> Result<(), Fault> {
    let err = match summary_refusal(summary, joined) {
        None => return Ok(()),
        Some(SummaryRefusal::Empty) => RangeError::EmptySummary,
        Some(SummaryRefusal::IsSourceText) => RangeError::SummaryIsSourceText,
    };
    Err(Fault::Range { op: oi, err })
}

fn check_range_summary(oi: usize, summary: &str, span: &[&Message]) -> Result<(), Fault> {
    let joined: Vec<&str> = span.iter().map(|m| m.content.as_str()).collect();
    check_summary(oi, summary, &joined.join("\n"))
}
