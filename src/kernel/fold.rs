//! Explicit-range folding and the model-visible projection.
//!
//! The range form is the same fold as `Op::Fold` with a different selector: the
//! caller names the span it wants folded, and the kernel derives the source set
//! from the history between the endpoints. Every rule that an explicit source
//! list satisfies implicitly (ascending order, whole groups, no double coverage)
//! has to be *checked* here, because a span is a weaker statement than a list.
//!
//! The renderer is a pure function of committed state: it never mutates, never
//! guesses, and fails closed on any state it cannot account for.

use super::*;

use crate::history::Message;

/// An inclusive span of the history, named by two references. `start` and `end`
/// are references, not display strings: they carry the view, epoch, identity and
/// order token the caller actually saw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FoldRange {
    pub start: MsgRef,
    pub end: MsgRef,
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
            RangeError::EmptySummary => write!(f, "summary is empty"),
            RangeError::SummaryIsSourceText => write!(f, "summary is identical to the source text"),
        }
    }
}

/// One item of the model-visible projection, in render order. A summary stands in
/// for everything it covers; a message is rendered because it survived.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Rendered {
    Message { msg: MsgId, seq: Seq, content: String },
    Summary { block: BlockId, summary: String, covers: Vec<MsgId>, first_seq: Seq },
}

impl Kernel {
    /// Resolve one range-selected op into a pending block. Called from `resolve`,
    /// so a range candidate is revalidated at acceptance exactly like a source
    /// list; `dispositions` is consulted because the proposal must name every
    /// message the span folds.
    pub(crate) fn expand_range(
        &self,
        history: &History,
        oi: usize,
        range: &FoldRange,
        children: &[BlockId],
        summary: &str,
        tier: u8,
        dispositions: &[Disposition],
    ) -> Result<PendingBlock, Fault> {
        let start = self.range_point(history, oi, 0, &range.start)?;
        let end = self.range_point(history, oi, 1, &range.end)?;
        if start.1.0 > end.1.0 {
            return Err(Fault::Range { op: oi, err: RangeError::Reversed { start: start.1, end: end.1 } });
        }
        // The span is defined by order tokens, not by array positions: a rewrite
        // reassigns tokens and the range is then simply a different span.
        let span: Vec<&Message> =
            history.items().iter().filter(|m| m.seq.0 >= start.1.0 && m.seq.0 <= end.1.0).collect();
        if span.is_empty() {
            return Err(Fault::Range { op: oi, err: RangeError::Reversed { start: start.1, end: end.1 } });
        }
        self.check_range_groups(oi, &span, history)?;
        let ids: Vec<MsgId> = span.iter().map(|m| m.id).collect();
        self.check_overlap(oi, &ids)?;
        check_range_coverage(oi, &span, dispositions)?;
        check_range_summary(oi, summary, &span)?;
        self.check_children(history, oi, children)?;
        let items: Vec<ViewItem> = span.iter().map(|m| ViewItem::of(m)).collect();
        Ok(PendingBlock {
            epoch: history.epoch(),
            tier,
            summary: summary.to_string(),
            sources: items,
            children: children.to_vec(),
        })
    }

    /// Validate one endpoint and return the `(identity, order token)` the kernel
    /// will actually fold, so a range check never trusts a stale spelling.
    fn range_point(&self, history: &History, oi: usize, index: usize, r: &MsgRef) -> Result<(MsgId, Seq), Fault> {
        self.validate_ref(history, r).map_err(|err| Fault::Ref { op: oi, index, err })?;
        Ok((r.id, r.seq))
    }

    /// No source may already be represented by a committed block. Both spellings
    /// of a fold share this rule: re-folding covered material attributes one
    /// message to two blocks, and `render` then prints its content twice while
    /// `accounting` names it only once.
    pub(crate) fn check_overlap(&self, oi: usize, ids: &[MsgId]) -> Result<(), Fault> {
        for &id in ids {
            if let Some(block) = self.state.accounting.get(&id).and_then(|a| a.cover) {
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

    /// The current model-visible projection: the history walked in order-token
    /// order, with folded spans replaced by exactly one summary each.
    ///
    /// Rules, in the order they are applied per item: a message beyond the
    /// committed binding renders verbatim (an append is never dropped); a bound
    /// message must be accounted for or this fails; a retained message always
    /// renders, even when a block also covers it; a covered message that is not
    /// retained renders nothing, and its block renders once at the position of its
    /// earliest covered message; an omitted message renders nothing.
    pub fn render(&self, history: &History) -> Result<Vec<Rendered>, ProjectionError> {
        // A rewrite opens a new epoch and must be reconciled before anything is
        // rendered: the accepted projection describes the previous epoch, and a
        // summary that survived it may no longer stand for the bytes in its span.
        if history.epoch() != self.state.epoch {
            return Err(ProjectionError::StaleEpoch { expected: self.state.epoch, found: history.epoch() });
        }
        self.check_accounting_state()?;
        let mut walk = RenderWalk::new(self)?;
        let mut order: Vec<&Message> = history.items().iter().collect();
        order.sort_by_key(|m| m.seq.0);
        walk.out.reserve(order.len());
        for m in order {
            walk.push(m)?;
        }
        Ok(walk.out)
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
        // A summary stands at the earliest token of everything it represents, so
        // two blocks with one anchor would replace the same span twice — the
        // contradiction `render_plan` refuses rather than printing both.
        let mut anchors: BTreeMap<Seq, BlockId> = BTreeMap::new();
        for block in plan.keys().copied().collect::<Vec<BlockId>>() {
            if let Some(anchor) = self.anchor(block) {
                if let Some(previous) = anchors.insert(anchor, block) {
                    return Err(ProjectionError::DuplicateBlockPosition { first: previous, second: block });
                }
            }
        }
        Ok(plan)
    }

    /// The order token a block's summary stands at: the earliest token among the
    /// material it represents, transitively.
    fn anchor(&self, block: BlockId) -> Option<Seq> {
        let mut first: Option<Seq> = None;
        for msg in self.transitive_sources(block) {
            if let Some(m) = self.state.binding.items.iter().find(|m| m.id == msg) {
                first = Some(first.map_or(m.seq, |f: Seq| if m.seq.0 < f.0 { m.seq } else { f }));
            }
        }
        first
    }

    /// Build the summary item for one block: `first_seq` is the earliest order
    /// token it represents transitively, so a chained block reports the start of
    /// the material it stands for, not of its own source list.
    fn render_summary(
        &self,
        block: BlockId,
        plan: &BTreeMap<BlockId, RenderPlan>,
        msg: MsgId,
    ) -> Result<Rendered, ProjectionError> {
        let b = match self.state.blocks.get(&block) {
            Some(b) if b.epoch == self.state.epoch => b,
            _ => return Err(ProjectionError::DanglingCover { msg, block }),
        };
        let first_seq = self.anchor(block).or_else(|| plan.get(&block).map(|p| p.at)).unwrap_or(Seq(0));
        let covers: Vec<MsgId> = self
            .state
            .binding
            .items
            .iter()
            .filter(|m| self.state.accounting.get(&m.id).and_then(|a| a.cover) == Some(block))
            .map(|m| m.id)
            .collect();
        Ok(Rendered::Summary { block, summary: b.summary.clone(), covers, first_seq })
    }
}

/// One pass of `render`: the per-message rules, with the walk state (which blocks
/// have already rendered) held explicitly rather than in locals of one long loop.
struct RenderWalk<'k> {
    kernel: &'k Kernel,
    pristine: bool,
    bound: BTreeSet<MsgId>,
    plan: BTreeMap<BlockId, RenderPlan>,
    emitted: BTreeSet<BlockId>,
    out: Vec<Rendered>,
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
            out: Vec::new(),
        })
    }

    fn push(&mut self, m: &Message) -> Result<(), ProjectionError> {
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
        self.kernel.check_cover(m.id, block)?;
        if self.plan.get(&block).map(|p| p.at) == Some(m.seq) && self.emitted.insert(block) {
            let summary = self.kernel.render_summary(block, &self.plan, m.id)?;
            self.out.push(summary);
        }
        Ok(())
    }

    fn verbatim(&mut self, m: &Message) {
        self.out.push(Rendered::Message { msg: m.id, seq: m.seq, content: m.content.clone() });
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RenderPlan {
    at: Seq,
}

/// The span must name every message it folds: one `cover` disposition for this op
/// per message. Skipping a message here would fold text the caller never named.
fn check_range_coverage(oi: usize, span: &[&Message], dispositions: &[Disposition]) -> Result<(), Fault> {
    for m in span {
        let named = dispositions.iter().any(|d| d.msg == m.id && d.cover == Some(oi));
        if !named {
            return Err(Fault::Range { op: oi, err: RangeError::NotContiguous { at: m.id } });
        }
    }
    Ok(())
}

/// A caller-supplied summary must be a summary: non-empty after trimming, and not
/// the source text copied through. Both spellings ask the same question, so they
/// share one answer.
pub(crate) fn check_summary(oi: usize, summary: &str, joined: &str) -> Result<(), Fault> {
    if summary.trim().is_empty() {
        return Err(Fault::Range { op: oi, err: RangeError::EmptySummary });
    }
    if summary.trim() == joined.trim() {
        return Err(Fault::Range { op: oi, err: RangeError::SummaryIsSourceText });
    }
    Ok(())
}

fn check_range_summary(oi: usize, summary: &str, span: &[&Message]) -> Result<(), Fault> {
    let mut joined = String::new();
    for m in span {
        joined.push_str(&m.content);
    }
    check_summary(oi, summary, &joined)
}
