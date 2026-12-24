//! Re-establishing a detached fold against a history that has only been appended to.
//!
//! A fold is planned at one history revision, a model writes its summary in the
//! background, and meanwhile the host appends messages. The kernel refuses the old
//! proposal with `StaleHistory`, and that refusal stays: the fence is not loosened
//! here. What this module offers instead is an explicit, separate step. A
//! [`Detached`] record is captured when the fold is planned, and
//! [`Detached::reestablish`] builds a fresh [`ProposalDef`] on the current view, but
//! only when every fact the plan rests on still holds exactly. The kernel stays the
//! authority: the result goes through the ordinary `prepare` and `accept`.

use std::collections::BTreeSet;
use std::fmt;

use crate::history::History;
use crate::kernel::fold::{summary_refusal, SummaryRefusal};
use crate::kernel::{Accounted, Disposition, FoldRange, Kernel, Op, ProposalDef, RangePoint};
use crate::selection::{Rollup, Selection, SourceMessage};
use crate::tiers;
use crate::{BlockId, Epoch, GroupId, HistoryRev, MsgId, ProposalId, Seq, StoreId, ViewId};

/// The canonical identity of a fold: which store and epoch it was planned in, the
/// exact ordered source messages, and the blocks it consumes with the refold count
/// each had. It is structural data, not a hash, so two folds are the same only when
/// their material is the same. A [`ProposalId`] names one attempt; a `FoldId` names
/// the fold across attempts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FoldId {
    store: StoreId,
    epoch: Epoch,
    sources: Vec<MsgId>,
    children: Vec<(BlockId, u32)>,
}

impl FoldId {
    pub fn store(&self) -> StoreId {
        self.store
    }

    pub fn epoch(&self) -> Epoch {
        self.epoch
    }

    pub fn sources(&self) -> &[MsgId] {
        &self.sources
    }

    /// Consumed blocks with the refold count each had when the fold was planned.
    pub fn children(&self) -> &[(BlockId, u32)] {
        &self.children
    }
}

impl fmt::Display for FoldId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "fold {:032x} epoch {} sources [", self.store.0, self.epoch.0)?;
        for (at, id) in self.sources.iter().enumerate() {
            if at > 0 {
                write!(f, ",")?;
            }
            write!(f, "{}", id.0)?;
        }
        write!(f, "] children [")?;
        for (at, (block, refolds)) in self.children.iter().enumerate() {
            if at > 0 {
                write!(f, ",")?;
            }
            write!(f, "{}@{}", block.0, refolds)?;
        }
        write!(f, "]")
    }
}

/// One source message as it stood when the fold was planned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DetachedSource {
    pub id: MsgId,
    pub seq: Seq,
    pub content: String,
    pub group: Option<GroupId>,
    /// The accepted disposition the kernel had for this message at planning time.
    pub accepted: Accounted,
}

/// One consumed block as it stood when a rollup was planned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DetachedChild {
    pub block: BlockId,
    /// The block's refold count at planning time.
    pub version: u32,
    /// The messages the block covered at planning time, in history order.
    pub covered: Vec<MsgId>,
}

/// A fold captured at planning time, owned and independent of the kernel and the
/// history it was read from. A span has no children; a rollup has at least one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Detached {
    fold: FoldId,
    planned_rev: HistoryRev,
    tier: u8,
    sources: Vec<DetachedSource>,
    children: Vec<DetachedChild>,
}

/// Why a planned rollup cannot be captured. Each variant names the rule that failed
/// and the store or block it failed on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CaptureError {
    /// The rollup was cut from another store: references never cross stores.
    WrongStore { expected: StoreId, found: StoreId },
    /// The rollup's parallel lists do not agree, or it names no children.
    Malformed,
    /// A child is no longer the block the rollup picked: it is gone, retired, refolded,
    /// covers other messages, or its summary text is not the text the rollup recorded.
    ChildrenDiffer { block: BlockId },
}

impl fmt::Display for CaptureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CaptureError::WrongStore { expected, found } => {
                write!(f, "rollup was cut from store {:032x}, not {:032x}", expected.0, found.0)
            }
            CaptureError::Malformed => write!(f, "rollup records do not agree on its children"),
            CaptureError::ChildrenDiffer { block } => {
                write!(f, "block {} is not the block this rollup was picked from", block.0)
            }
        }
    }
}

/// Why a detached fold cannot be re-established. Each variant names the rule that
/// failed and the message or block it failed on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReestablishError {
    /// The fold was planned in another store: references never cross stores.
    WrongStore { expected: StoreId, found: StoreId },
    /// The history was rewritten, so its epoch and order tokens are new.
    EpochChanged { planned: Epoch, found: Epoch },
    /// A block that already holds exactly these sources is active: the fold was
    /// committed by an earlier attempt, so a late duplicate reply must not commit.
    AlreadyApplied { block: BlockId },
    /// The base view is not one the kernel holds.
    UnknownBaseView(ViewId),
    /// A source is not in the base view, so no reference can be built for it.
    NotInView(MsgId),
    /// A source message is no longer in the history.
    SourceMissing(MsgId),
    /// A source message now has a different order token.
    SourceMoved { msg: MsgId, planned: Seq, found: Seq },
    /// A source does not directly follow the one before it, so something sits
    /// between them that the plan did not cover.
    SourceNotContiguous { msg: MsgId },
    /// A source message has different content than when the fold was planned.
    ContentChanged(MsgId),
    /// A source message has been permanently excluded since the plan.
    SourceExcluded(MsgId),
    /// A source's accepted disposition changed: it was covered, pinned or omitted.
    SourceDispositionChanged { msg: MsgId, planned: Accounted, found: Accounted },
    /// A source message is in another group than when the fold was planned, or in none.
    GroupChanged { msg: MsgId, planned: Option<GroupId>, found: Option<GroupId> },
    /// A group the fold touches gained a member outside the range since the plan.
    GroupExtended { group: GroupId, msg: MsgId },
    /// A block the rollup consumes is no longer in the kernel.
    ChildMissing(BlockId),
    /// A block the rollup consumes has been retired or invalidated.
    ChildRetired(BlockId),
    /// A block the rollup consumes had its summary replaced since the plan.
    ChildRefolded { block: BlockId, planned: u32, found: u32 },
    /// A block the rollup consumes covers different messages now.
    ChildCoverageMoved { block: BlockId },
    /// The children are already at the top of the tier scale.
    TierExhausted,
    /// The summary is blank after trimming.
    EmptySummary,
    /// The summary is the text it was meant to replace.
    SummaryIsSourceText,
}

impl fmt::Display for ReestablishError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ReestablishError::WrongStore { expected, found } => {
                write!(f, "fold belongs to store {:032x}, not {:032x}", expected.0, found.0)
            }
            ReestablishError::EpochChanged { planned, found } => {
                write!(f, "the history moved from epoch {} to epoch {}", planned.0, found.0)
            }
            ReestablishError::AlreadyApplied { block } => {
                write!(f, "block {} already holds these sources; nothing to commit", block.0)
            }
            ReestablishError::UnknownBaseView(view) => write!(f, "view {} is not held by the kernel", view.0),
            ReestablishError::NotInView(msg) => write!(f, "message {} is not in the base view", msg.0),
            ReestablishError::SourceMissing(msg) => write!(f, "message {} is no longer in the history", msg.0),
            ReestablishError::SourceMoved { msg, planned, found } => {
                write!(f, "message {} moved from order {} to order {}", msg.0, planned.0, found.0)
            }
            ReestablishError::SourceNotContiguous { msg } => {
                write!(f, "message {} is no longer contiguous with the fold", msg.0)
            }
            ReestablishError::ContentChanged(msg) => write!(f, "message {} changed content", msg.0),
            ReestablishError::SourceExcluded(msg) => write!(f, "message {} was excluded since the plan", msg.0),
            ReestablishError::SourceDispositionChanged { msg, planned, found } => write!(
                f,
                "message {} was accounted {:?} when planned and is accounted {:?} now",
                msg.0, planned, found
            ),
            ReestablishError::GroupChanged { msg, planned, found } => {
                write!(f, "message {} was in group {:?} when planned and is in {:?} now", msg.0, planned, found)
            }
            ReestablishError::GroupExtended { group, msg } => {
                write!(f, "group {} was extended by message {} after the plan", group.0, msg.0)
            }
            ReestablishError::ChildMissing(block) => write!(f, "block {} is no longer in the kernel", block.0),
            ReestablishError::ChildRetired(block) => write!(f, "block {} has been retired or invalidated", block.0),
            ReestablishError::ChildRefolded { block, planned, found } => write!(
                f,
                "block {} was refolded from version {} to version {} since the plan",
                block.0, planned, found
            ),
            ReestablishError::ChildCoverageMoved { block } => {
                write!(f, "block {} covers different messages than when planned", block.0)
            }
            ReestablishError::TierExhausted => write!(f, "the children are already at the top of the tier scale"),
            ReestablishError::EmptySummary => write!(f, "summary is empty"),
            ReestablishError::SummaryIsSourceText => write!(f, "summary is identical to its source text"),
        }
    }
}

impl Detached {
    /// Capture a planned span. `None` when the selection recommends no span, was cut from
    /// another store, names no message, is not fresh against `history` and `kernel`
    /// ([`Selection::staleness`]), or when the history no longer holds the material the
    /// selection recorded.
    ///
    /// Capture is the one point where the plan is read against the history it was made
    /// from. Appended rows are tolerated afterwards, by [`Detached::reestablish`]; a
    /// rewrite or a changed message is refused here, so the record never describes
    /// material the plan did not see.
    pub fn of_span(kernel: &Kernel, history: &History, selection: &Selection) -> Option<Detached> {
        if selection.store != kernel.identity().0 {
            return None;
        }
        let span = selection.span.as_ref()?;
        // `Selection` is a public type, so an empty span can be written by hand. A fold
        // of nothing has no endpoints to re-establish.
        if span.covered.is_empty() {
            return None;
        }
        if !selection.staleness(kernel, history).is_fresh() {
            return None;
        }
        let sources = capture_sources(kernel, history, &span.covered)?;
        if !sources_match(&sources, &span.sources, &span.accounted) {
            return None;
        }
        let fold = FoldId {
            store: kernel.identity().0,
            epoch: history.epoch(),
            sources: span.covered.clone(),
            children: Vec::new(),
        };
        Some(Detached { fold, planned_rev: selection.history_rev, tier: span.tier, sources, children: Vec::new() })
    }

    /// Capture a planned rollup. The children are read from the kernel as it stands
    /// now, so capture right after the rollup is picked. Refused when the rollup was cut
    /// from another store, or when a child is no longer the block that was picked: its
    /// refold count, summary text or covered messages differ from what the rollup recorded.
    pub fn of_rollup(kernel: &Kernel, history: &History, rollup: &Rollup) -> Result<Detached, CaptureError> {
        let (store, _) = kernel.identity();
        if rollup.store != store {
            return Err(CaptureError::WrongStore { expected: rollup.store, found: store });
        }
        if rollup.children.is_empty()
            || rollup.children.len() != rollup.versions.len()
            || rollup.children.len() != rollup.summaries.len()
        {
            return Err(CaptureError::Malformed);
        }
        check_children(kernel, history, rollup)?;
        let sources = capture_sources(kernel, history, &rollup.covered).ok_or(CaptureError::Malformed)?;
        let children: Vec<DetachedChild> = rollup
            .children
            .iter()
            .zip(&rollup.versions)
            .map(|(block, version)| DetachedChild {
                block: *block,
                version: *version,
                covered: covered_by(kernel, history, *block),
            })
            .collect();
        let fold = FoldId {
            store: kernel.identity().0,
            epoch: history.epoch(),
            sources: rollup.covered.clone(),
            children: children.iter().map(|c| (c.block, c.version)).collect(),
        };
        Ok(Detached { fold, planned_rev: history.rev(), tier: rollup.tier, sources, children })
    }

    pub fn fold(&self) -> &FoldId {
        &self.fold
    }

    /// The history revision the fold was planned at.
    pub fn planned_rev(&self) -> HistoryRev {
        self.planned_rev
    }

    /// Build a fresh proposal on the current history. Nothing is prepared or
    /// committed here; the returned definition goes through `prepare` and `accept`.
    ///
    /// Every check is exact. A fold is re-established only when its sources are
    /// still the same messages in the same order and content, still contiguous, and
    /// still accounted for the way they were; when every group it touches is still
    /// wholly inside it; and, for a rollup, when every child is still active at its
    /// planned version and covers the planned messages. Messages appended since the
    /// plan are carried, not covered.
    pub fn reestablish(
        &self,
        kernel: &Kernel,
        history: &History,
        id: ProposalId,
        base_view: ViewId,
        summary: &str,
    ) -> Result<ProposalDef, ReestablishError> {
        let (store, _) = kernel.identity();
        if store != self.fold.store {
            return Err(ReestablishError::WrongStore { expected: self.fold.store, found: store });
        }
        if history.epoch() != self.fold.epoch {
            return Err(ReestablishError::EpochChanged { planned: self.fold.epoch, found: history.epoch() });
        }
        if let Some(block) = self.applied_block(kernel) {
            return Err(ReestablishError::AlreadyApplied { block });
        }
        let view = kernel.view(base_view).ok_or(ReestablishError::UnknownBaseView(base_view))?;

        let mut child_tiers = Vec::with_capacity(self.children.len());
        for child in &self.children {
            let block = kernel.state().blocks.get(&child.block).ok_or(ReestablishError::ChildMissing(child.block))?;
            if !block.is_active() {
                return Err(ReestablishError::ChildRetired(child.block));
            }
            if block.refolds != child.version {
                return Err(ReestablishError::ChildRefolded {
                    block: child.block,
                    planned: child.version,
                    found: block.refolds,
                });
            }
            if covered_by(kernel, history, child.block) != child.covered {
                return Err(ReestablishError::ChildCoverageMoved { block: child.block });
            }
            child_tiers.push(block.tier);
        }

        let mut previous: Option<usize> = None;
        for source in &self.sources {
            let at = history.position(source.id).ok_or(ReestablishError::SourceMissing(source.id))?;
            if let Some(prev) = previous {
                if at != prev + 1 {
                    return Err(ReestablishError::SourceNotContiguous { msg: source.id });
                }
            }
            previous = Some(at);
            let message = &history.items()[at];
            if message.seq != source.seq {
                return Err(ReestablishError::SourceMoved {
                    msg: source.id,
                    planned: source.seq,
                    found: message.seq,
                });
            }
            if message.content != source.content {
                return Err(ReestablishError::ContentChanged(source.id));
            }
            if message.group != source.group {
                return Err(ReestablishError::GroupChanged {
                    msg: source.id,
                    planned: source.group,
                    found: message.group,
                });
            }
            if kernel.state().excluded.contains(&source.id) {
                return Err(ReestablishError::SourceExcluded(source.id));
            }
            let found = kernel.accepted(source.id);
            if found != source.accepted {
                return Err(ReestablishError::SourceDispositionChanged {
                    msg: source.id,
                    planned: source.accepted,
                    found,
                });
            }
        }

        // A group is complete when appended. A member outside the range means the
        // group was extended after the plan, and the fold would split it.
        let inside: BTreeSet<MsgId> = self.sources.iter().map(|s| s.id).collect();
        for source in &self.sources {
            if let Some(group) = source.group {
                if let Some(outside) = history.members(group).into_iter().find(|m| !inside.contains(&m.id)) {
                    return Err(ReestablishError::GroupExtended { group, msg: outside.id });
                }
            }
        }

        let joined = self.sources.iter().map(|s| s.content.as_str()).collect::<Vec<_>>().join("\n");
        match summary_refusal(summary, &joined) {
            None => {}
            Some(SummaryRefusal::Empty) => return Err(ReestablishError::EmptySummary),
            Some(SummaryRefusal::IsSourceText) => return Err(ReestablishError::SummaryIsSourceText),
        }

        if self.children.is_empty() {
            let first = view
                .msg_ref(self.sources[0].id)
                .ok_or(ReestablishError::NotInView(self.sources[0].id))?;
            let last_id = self.sources[self.sources.len() - 1].id;
            let last = view.msg_ref(last_id).ok_or(ReestablishError::NotInView(last_id))?;
            let op = Op::FoldRange {
                range: FoldRange { start: RangePoint::Msg(first), end: RangePoint::Msg(last) },
                children: Vec::new(),
                summary: summary.to_string(),
                tier: self.tier,
            };
            let dispositions = history
                .items()
                .iter()
                .map(|m| if inside.contains(&m.id) { Disposition::cover(m.id, 0) } else { Disposition::carry(m.id) })
                .collect();
            Ok(ProposalDef { id, base_view, ops: vec![op], dispositions })
        } else {
            let tier = tiers::for_children_checked(&child_tiers).ok_or(ReestablishError::TierExhausted)?;
            let op = Op::Fold {
                sources: Vec::new(),
                children: self.children.iter().map(|c| c.block).collect(),
                summary: summary.to_string(),
                tier,
            };
            let dispositions = history.items().iter().map(|m| Disposition::carry(m.id)).collect();
            Ok(ProposalDef { id, base_view, ops: vec![op], dispositions })
        }
    }

    /// An active block whose material is exactly this fold's sources: the fold was
    /// already committed. Compared as sets, because the kernel's transitive source
    /// record is the material and not the order in which it was planned.
    fn applied_block(&self, kernel: &Kernel) -> Option<BlockId> {
        let wanted: BTreeSet<MsgId> = self.sources.iter().map(|s| s.id).collect();
        kernel
            .state()
            .blocks
            .values()
            .find(|b| b.is_active() && kernel.transitive_sources(b.id) == wanted)
            .map(|b| b.id)
    }
}

/// Read the content, order, group and accepted disposition of each message, in the
/// order given. `None` when a message is not in the history.
fn capture_sources(kernel: &Kernel, history: &History, ids: &[MsgId]) -> Option<Vec<DetachedSource>> {
    ids.iter()
        .map(|id| {
            let m = history.get(*id)?;
            Some(DetachedSource {
                id: m.id,
                seq: m.seq,
                content: m.content.clone(),
                group: m.group,
                accepted: kernel.accepted(m.id),
            })
        })
        .collect()
}

/// Whether the captured records are exactly the material the selection recorded: the
/// same messages in the same order, with the same position, group, content and
/// accepted disposition. Reading the history alone would let a rewritten message that
/// kept its identity stand in for the planned one.
fn sources_match(captured: &[DetachedSource], planned: &[SourceMessage], accounted: &[Accounted]) -> bool {
    captured.len() == planned.len()
        && captured.len() == accounted.len()
        && captured.iter().zip(planned).zip(accounted).all(|((c, p), a)| {
            c.id == p.msg && c.seq == p.seq && c.content == p.content && c.group == p.group && c.accepted == *a
        })
}

/// Whether a rollup still describes the kernel it is captured from: each child is an
/// active block of the current epoch at the refold count and summary text the rollup
/// recorded, and the children together cover exactly the rollup's messages, in order.
/// A rollup records no epoch or history revision, so this is the freshness it can be
/// checked for.
fn check_children(kernel: &Kernel, history: &History, rollup: &Rollup) -> Result<(), CaptureError> {
    let mut covered = Vec::new();
    for (at, child) in rollup.children.iter().enumerate() {
        let differ = CaptureError::ChildrenDiffer { block: *child };
        let block = kernel.state().blocks.get(child).ok_or_else(|| differ.clone())?;
        if !block.is_active()
            || block.epoch != kernel.state().epoch
            || block.refolds != rollup.versions[at]
            || block.summary != rollup.summaries[at]
        {
            return Err(differ);
        }
        covered.extend(covered_by(kernel, history, *child));
    }
    if covered != rollup.covered {
        return Err(CaptureError::ChildrenDiffer { block: rollup.children[0] });
    }
    Ok(())
}

/// The messages a block covers now, in history order.
fn covered_by(kernel: &Kernel, history: &History, block: BlockId) -> Vec<MsgId> {
    history
        .items()
        .iter()
        .filter(|m| kernel.state().accounting.get(&m.id).and_then(|a| a.cover) == Some(block))
        .map(|m| m.id)
        .collect()
}
