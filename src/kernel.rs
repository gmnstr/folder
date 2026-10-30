//! Transactional kernel state: immutable presented views, append-safe
//! references, prepare/validate/accept, and explicit rewrite reconciliation.

use std::collections::{BTreeMap, BTreeSet};

use crate::history::{History, Message};
use crate::{BlockId, CommitRev, Epoch, GroupId, HistoryRev, KernelRev, MsgId, ProposalId, Seq, ViewId};

mod fold;

pub use fold::{FoldRange, RangeError, Rendered};

// ---------------------------------------------------------------------------
// Presented views and references
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ViewItem {
    pub id: MsgId,
    pub seq: Seq,
    pub content: String,
    pub group: Option<GroupId>,
}

impl ViewItem {
    pub(crate) fn of(m: &Message) -> ViewItem {
        ViewItem { id: m.id, seq: m.seq, content: m.content.clone(), group: m.group }
    }
}

/// One immutable presented view. Two views may be issued over the same history
/// revision with different selections; they never alias, and their local display
/// slots may spell the same ordinal for different sources.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct View {
    pub id: ViewId,
    pub epoch: Epoch,
    pub history_rev: HistoryRev,
    pub items: Vec<ViewItem>,
}

impl View {
    pub fn slot_label(&self, index: usize) -> String {
        format!("m{:05}", index + 1)
    }

    pub fn item(&self, index: usize) -> Option<&ViewItem> {
        self.items.get(index)
    }

    pub fn msg_ref_at(&self, index: usize) -> Option<MsgRef> {
        self.items.get(index).map(|i| self.ref_for(i))
    }

    pub fn msg_ref(&self, id: MsgId) -> Option<MsgRef> {
        self.items.iter().find(|i| i.id == id).map(|i| self.ref_for(i))
    }

    fn ref_for(&self, item: &ViewItem) -> MsgRef {
        MsgRef { epoch: self.epoch, view: self.id, id: item.id, seq: item.seq, content: item.content.clone() }
    }
}

/// A reference bound to one presented view *and* to the exact identity, order
/// token and content that view showed. Bare display strings are never refs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MsgRef {
    pub epoch: Epoch,
    pub view: ViewId,
    pub id: MsgId,
    pub seq: Seq,
    pub content: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RefError {
    WrongEpoch { expected: Epoch, found: Epoch },
    UnknownView(ViewId),
    ViewEpochMismatch { view: ViewId, view_epoch: Epoch, ref_epoch: Epoch },
    NotInView { view: ViewId, id: MsgId },
    ViewContentMismatch { view: ViewId, id: MsgId },
    ViewOrderMismatch { view: ViewId, id: MsgId },
    UnknownIdentity(MsgId),
    ContentChanged(MsgId),
    OrderChanged { id: MsgId, expected: Seq, found: Seq },
}

// ---------------------------------------------------------------------------
// Blocks, dispositions, proposals
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    pub id: BlockId,
    pub epoch: Epoch,
    pub tier: u8,
    pub summary: String,
    pub sources: Vec<ViewItem>,
    pub children: Vec<BlockId>,
}

/// Explicit disposition of one history item in the candidate projection.
/// `retain + cover` together is legal: covered-but-retained (pinned) material.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Disposition {
    pub msg: MsgId,
    pub retain: bool,
    pub cover: Option<usize>,
    pub omit: Option<OmitReason>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OmitReason {
    /// A declared projection rule justified the omission.
    PolicyBudget,
    /// No reason supplied: the kernel must reject this.
    Unspecified,
}

impl Disposition {
    pub fn retain(msg: MsgId) -> Disposition {
        Disposition { msg, retain: true, cover: None, omit: None }
    }
    pub fn cover(msg: MsgId, block: usize) -> Disposition {
        Disposition { msg, retain: false, cover: Some(block), omit: None }
    }
    pub fn pinned_cover(msg: MsgId, block: usize) -> Disposition {
        Disposition { msg, retain: true, cover: Some(block), omit: None }
    }
    pub fn omit(msg: MsgId, reason: OmitReason) -> Disposition {
        Disposition { msg, retain: false, cover: None, omit: Some(reason) }
    }
}

/// Only selection/projection metadata: no summarisation, no payload rewriting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Op {
    Fold { sources: Vec<MsgRef>, children: Vec<BlockId>, summary: String, tier: u8 },
    /// The same fold selected by explicit range endpoints. The kernel derives the
    /// source set from the history span between them and re-checks the range-specific
    /// rules (contiguity, group boundaries, committed overlap, summary) in the
    /// `fold` submodule. `Op::Fold` keeps its original meaning: an explicit source list.
    FoldRange { range: FoldRange, children: Vec<BlockId>, summary: String, tier: u8 },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Proposal {
    pub id: ProposalId,
    pub epoch: Epoch,
    pub history_rev: HistoryRev,
    pub kernel_rev: KernelRev,
    pub base_view: ViewId,
    pub ops: Vec<Op>,
    pub dispositions: Vec<Disposition>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProposalDef {
    pub id: ProposalId,
    pub base_view: ViewId,
    pub ops: Vec<Op>,
    pub dispositions: Vec<Disposition>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingBlock {
    pub epoch: Epoch,
    pub tier: u8,
    pub summary: String,
    pub sources: Vec<ViewItem>,
    pub children: Vec<BlockId>,
}

/// Validated candidate. Holding one grants nothing: acceptance revalidates it
/// against the current history and revisions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prepared {
    pub proposal: Proposal,
    pub blocks: Vec<PendingBlock>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Applied {
    pub commit_rev: CommitRev,
    pub proposal: Proposal,
}

// ---------------------------------------------------------------------------
// Binding and state
// ---------------------------------------------------------------------------

/// Host/kernel binding: the exact history prefix the accepted state was built
/// against. Appending leaves the prefix intact; rewriting or editing does not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Binding {
    pub epoch: Epoch,
    pub history_rev: HistoryRev,
    pub items: Vec<Message>,
}

impl Binding {
    pub fn of(history: &History) -> Binding {
        Binding { epoch: history.epoch(), history_rev: history.rev(), items: history.items().to_vec() }
    }
}

/// The accepted disposition of one message *as of the current commit revision*.
/// `applied` records proposal history; this records the current projection, so a
/// consumer never has to guess which past proposal still describes today's view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Accounted {
    pub retain: bool,
    /// The committed block that represents this message, if any. A message can be
    /// retained *and* covered at the same time (pinned material).
    pub cover: Option<BlockId>,
    pub omit: Option<OmitReason>,
}

/// One item of the current accepted projection, in history order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Projected {
    pub msg: MsgId,
    pub seq: Seq,
    pub accounted: Accounted,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectionError {
    /// A message in the committed binding has no accepted disposition.
    Unaccounted(MsgId),
    /// The accepted projection points at a block that no longer exists.
    DanglingCover { msg: MsgId, block: BlockId },
    /// The accepted projection claims a block that does not represent this
    /// message, so the claim could not have passed acceptance.
    CoverNotInBlock { msg: MsgId, block: BlockId },
    /// The accepted projection carries a disposition for a message outside the
    /// committed binding.
    UnboundAccounting { msg: MsgId },
    /// Two blocks claim the same render position, so two summaries would replace
    /// the same span.
    DuplicateBlockPosition { first: BlockId, second: BlockId },
    /// The accepted projection is internally contradictory.
    Contradictory(MsgId),
    /// The accepted projection drops a message without a reason, which acceptance
    /// would have refused.
    OmittedWithoutReason(MsgId),
    /// The supplied history belongs to a later epoch than the accepted
    /// projection, so a rewrite has not been reconciled yet. Rendering it would
    /// print a summary for text the kernel has not re-examined.
    StaleEpoch { expected: Epoch, found: Epoch },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State {
    pub epoch: Epoch,
    pub history_rev: HistoryRev,
    pub kernel_rev: KernelRev,
    pub commit_rev: CommitRev,
    pub next_block: u64,
    pub next_view: u64,
    pub binding: Binding,
    pub blocks: BTreeMap<BlockId, Block>,
    pub views: BTreeMap<ViewId, View>,
    pub applied: BTreeMap<ProposalId, Applied>,
    pub accounting: BTreeMap<MsgId, Accounted>,
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BindError {
    EpochDiverged { kernel: Epoch, history: Epoch },
    Truncated { kernel_len: usize, history_len: usize },
    PrefixDiverged { at: usize },
    /// A group that the accepted binding recorded as complete has grown. Group
    /// membership is part of the immutable source binding, so this is not append
    /// safety: the append silently widened a published group.
    GroupExtended { group: GroupId, bound: usize, found: usize },
    HistoryRegressed { kernel: HistoryRev, history: HistoryRev },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Defect {
    UnknownBaseView(ViewId),
    BaseViewEpoch { view: Epoch, history: Epoch },
    EmptySources { op: usize },
    MissingDependency { op: usize, missing: BlockId },
    ForeignDependency { op: usize, dependency: BlockId, epoch: Epoch },
    SourceOrder { op: usize },
    GroupSplit { op: usize, group: GroupId, missing: MsgId },
    Unaccounted(MsgId),
    DuplicateDisposition(MsgId),
    UnknownMessage(MsgId),
    OmittedWithoutReason(MsgId),
    ContradictoryDisposition(MsgId),
    CoverOutOfRange { msg: MsgId, index: usize },
    CoverNotInSources { msg: MsgId, index: usize },
    Cycle(BlockId),
    PlanDrift,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fault {
    Bind(BindError),
    EpochMismatch { expected: Epoch, found: Epoch },
    StaleHistory { expected: HistoryRev, found: HistoryRev },
    StaleKernel { expected: KernelRev, found: KernelRev },
    Ref { op: usize, index: usize, err: RefError },
    /// A range-selected fold failed its range-specific rules.
    Range { op: usize, err: RangeError },
    Defect(Defect),
    /// Acceptance could not produce a complete accounting of the binding.
    Commit(CommitError),
    Projection(ProjectionError),
    TokenReused(ProposalId),
}

/// Why a candidate cannot be committed even though its blocks resolved: the
/// accepted projection must name every bound message exactly once. These are
/// acceptance-stage rejections, not planning defects, and they are raised before
/// the first state mutation so the transaction stays all-or-nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommitError {
    /// A message in the committed binding has no disposition at all.
    UnaccountedSource(MsgId),
    /// A disposition names a message the commit does not bind.
    ForeignDisposition(MsgId),
    /// Two dispositions name the same message.
    DuplicateDisposition(MsgId),
}

/// A view can only be published over an explicit, resolvable, ascending
/// selection. Both failure modes reject the *whole* request: no view is
/// allocated and no partial selection is presented.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ViewError {
    Bind(BindError),
    UnknownMessage(MsgId),
    NotAscending { previous: MsgId, found: MsgId },
}

impl From<BindError> for ViewError {
    fn from(e: BindError) -> ViewError {
        ViewError::Bind(e)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AcceptOutcome {
    /// Committed exactly once. `commit_rev` is the durable receipt.
    Committed { proposal: ProposalId, kernel_rev: KernelRev, commit_rev: CommitRev, blocks: Vec<BlockId> },
    /// The proposal was already committed; nothing was applied again.
    Duplicate { commit_rev: CommitRev },
    /// Nothing to apply; revisions did not advance.
    NoOp,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReconcileReject {
    NotARewrite { kernel_epoch: Epoch, history_epoch: Epoch },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reconciliation {
    Reconciled {
        from: Epoch,
        to: Epoch,
        kept: Vec<BlockId>,
        invalidated: Vec<BlockId>,
        commit_rev: CommitRev,
    },
    Rejected(ReconcileReject),
}

// ---------------------------------------------------------------------------
// Kernel
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Kernel {
    state: State,
}

impl Kernel {
    pub fn new(history: &History) -> Kernel {
        Kernel {
            state: State {
                epoch: history.epoch(),
                history_rev: history.rev(),
                kernel_rev: KernelRev(0),
                commit_rev: CommitRev(0),
                next_block: 1,
                next_view: 0,
                binding: Binding::of(history),
                blocks: BTreeMap::new(),
                views: BTreeMap::new(),
                applied: BTreeMap::new(),
                accounting: BTreeMap::new(),
            },
        }
    }

    /// Load accepted state (after journal recovery). Provenance is re-proved and
    /// allocation counters are lifted above anything the recovered state holds,
    /// so a rollback cannot re-hand out an id that survives in that state.
    pub fn from_state(mut state: State) -> Result<Kernel, Fault> {
        state.validate_provenance().map_err(Fault::Defect)?;
        state.next_block = state.next_block.max(state.blocks.keys().map(|b| b.0 + 1).max().unwrap_or(1));
        state.next_view = state.next_view.max(state.views.keys().map(|v| v.0 + 1).max().unwrap_or(0));
        let kernel = Kernel { state };
        kernel.check_accounting_state().map_err(Fault::Projection)?;
        Ok(kernel)
    }

    /// Load-time check of the accepted projection: internal consistency *and* the
    /// same coverage predicate acceptance applies. Gaps are legal (a rewrite can
    /// invalidate coverage and demand fresh planning), but a dangling cover, a
    /// cover by a block that does not represent the message, a disposition for a
    /// message outside the committed binding, or a contradictory entry is never
    /// legal — a durable record that could not have been accepted proves damage.
    fn check_accounting_state(&self) -> Result<(), ProjectionError> {
        let bound: BTreeSet<MsgId> = self.state.binding.items.iter().map(|m| m.id).collect();
        for (msg, accounted) in &self.state.accounting {
            if !bound.contains(msg) {
                return Err(ProjectionError::UnboundAccounting { msg: *msg });
            }
            Self::check_disposition(*msg, accounted)?;
            if let Some(block) = accounted.cover {
                self.check_cover(*msg, block)?;
            }
        }
        Ok(())
    }

    /// One entry on its own: the same contradiction and emptiness rules that apply
    /// when a disposition arrives, so a forged payload cannot hold a projection
    /// that acceptance would have refused.
    fn check_disposition(msg: MsgId, accounted: &Accounted) -> Result<(), ProjectionError> {
        if accounted.retain && accounted.omit.is_some() {
            return Err(ProjectionError::Contradictory(msg));
        }
        if accounted.cover.is_some() && accounted.omit.is_some() {
            return Err(ProjectionError::Contradictory(msg));
        }
        if !accounted.retain && accounted.cover.is_none() && accounted.omit.is_none() {
            return Err(ProjectionError::Unaccounted(msg));
        }
        if accounted.omit == Some(OmitReason::Unspecified) {
            return Err(ProjectionError::OmittedWithoutReason(msg));
        }
        Ok(())
    }

    /// A cover must name a block of this epoch that transitively represents the
    /// message; anything else is a claim the commit could not have produced.
    fn check_cover(&self, msg: MsgId, block: BlockId) -> Result<(), ProjectionError> {
        match self.state.blocks.get(&block) {
            None => return Err(ProjectionError::DanglingCover { msg, block }),
            Some(b) if b.epoch != self.state.epoch => {
                return Err(ProjectionError::DanglingCover { msg, block })
            }
            Some(_) => {}
        }
        if !self.transitive_sources(block).contains(&msg) {
            return Err(ProjectionError::CoverNotInBlock { msg, block });
        }
        Ok(())
    }

    /// The current accepted projection, reconstructed from committed state: one
    /// entry per bound message in history order.
    ///
    /// `Ok(None)` means nothing has been accepted yet, so there is no projection
    /// to honour. Once a commit exists the projection must be complete: a rewrite
    /// that invalidated coverage leaves an explicit gap and this returns
    /// `Err(Unaccounted)` rather than silently presenting an incomplete view.
    pub fn projection(&self) -> Result<Option<Vec<Projected>>, ProjectionError> {
        if self.state.accounting.is_empty() && self.state.commit_rev == CommitRev(0) {
            return Ok(None);
        }
        self.check_accounting_state()?;
        let mut out = Vec::with_capacity(self.state.binding.items.len());
        for m in &self.state.binding.items {
            let accounted = *self.state.accounting.get(&m.id).ok_or(ProjectionError::Unaccounted(m.id))?;
            if accounted.cover.is_none() && !accounted.retain && accounted.omit.is_none() {
                return Err(ProjectionError::Unaccounted(m.id));
            }
            out.push(Projected { msg: m.id, seq: m.seq, accounted });
        }
        Ok(Some(out))
    }

    /// Observational read of a historical receipt. This grants nothing: a receipt
    /// from an older epoch stays readable for auditing, but the mutating
    /// acceptance path still rejects the proposal it belongs to.
    pub fn receipt(&self, id: ProposalId) -> Option<CommitRev> {
        self.state.applied.get(&id).map(|a| a.commit_rev)
    }

    pub fn state(&self) -> &State {
        &self.state
    }

    pub fn view(&self, id: ViewId) -> Option<&View> {
        self.state.views.get(&id)
    }

    pub fn check_binding(&self, history: &History) -> Result<(), BindError> {
        let b = &self.state.binding;
        if b.epoch != history.epoch() {
            return Err(BindError::EpochDiverged { kernel: b.epoch, history: history.epoch() });
        }
        let items = history.items();
        if items.len() < b.items.len() {
            return Err(BindError::Truncated { kernel_len: b.items.len(), history_len: items.len() });
        }
        if items[..b.items.len()] != b.items[..] {
            let at = items.iter().zip(b.items.iter()).position(|(a, c)| a != c).unwrap_or(0);
            return Err(BindError::PrefixDiverged { at });
        }
        // Append safety is conditional on immutable source *and group* binding: a
        // group recorded as complete must not gain members through an append.
        let mut groups: BTreeSet<GroupId> = BTreeSet::new();
        for m in &b.items {
            if let Some(g) = m.group {
                groups.insert(g);
            }
        }
        for g in groups {
            let bound = b.items.iter().filter(|m| m.group == Some(g)).count();
            let found = items.iter().filter(|m| m.group == Some(g)).count();
            if found > bound {
                return Err(BindError::GroupExtended { group: g, bound, found });
            }
        }
        if history.rev().0 < b.history_rev.0 {
            return Err(BindError::HistoryRegressed { kernel: b.history_rev, history: history.rev() });
        }
        Ok(())
    }

    /// Present an immutable view over the whole history.
    pub fn issue_view(&mut self, history: &History) -> Result<ViewId, ViewError> {
        let ids: Vec<MsgId> = history.items().iter().map(|m| m.id).collect();
        self.issue_filtered_view(history, &ids)
    }

    /// Present an immutable view over an explicit selection, in history order.
    /// Two selections over the same revision are different views with different
    /// ids even when their local display slots spell the same ordinals.
    ///
    /// The selection must resolve completely and be strictly ascending: an
    /// unknown identity or an out-of-order entry rejects the request instead of
    /// being silently dropped, so what is presented is exactly what was asked
    /// for (or nothing at all).
    pub fn issue_filtered_view(&mut self, history: &History, selection: &[MsgId]) -> Result<ViewId, ViewError> {
        self.check_binding(history)?;
        let mut items = Vec::with_capacity(selection.len());
        let mut last: Option<(MsgId, u64)> = None;
        for id in selection {
            let m = match history.get(*id) {
                Some(m) => m,
                None => return Err(ViewError::UnknownMessage(*id)),
            };
            if let Some((previous, seq)) = last {
                if m.seq.0 <= seq {
                    return Err(ViewError::NotAscending { previous, found: *id });
                }
            }
            last = Some((m.id, m.seq.0));
            items.push(ViewItem::of(m));
        }
        let id = ViewId(self.state.next_view);
        self.state.next_view += 1;
        self.state.views.insert(id, View { id, epoch: history.epoch(), history_rev: history.rev(), items });
        Ok(id)
    }

    /// Exact validation of a reference: epoch, presenting view, and the
    /// identity/content/order triple against the current authoritative history.
    pub fn validate_ref(&self, history: &History, r: &MsgRef) -> Result<(), RefError> {
        if r.epoch != history.epoch() {
            return Err(RefError::WrongEpoch { expected: history.epoch(), found: r.epoch });
        }
        let view = match self.state.views.get(&r.view) {
            Some(v) => v,
            None => return Err(RefError::UnknownView(r.view)),
        };
        if view.epoch != r.epoch {
            return Err(RefError::ViewEpochMismatch { view: r.view, view_epoch: view.epoch, ref_epoch: r.epoch });
        }
        let presented = match view.items.iter().find(|i| i.id == r.id) {
            Some(i) => i,
            None => return Err(RefError::NotInView { view: r.view, id: r.id }),
        };
        if presented.content != r.content {
            return Err(RefError::ViewContentMismatch { view: r.view, id: r.id });
        }
        if presented.seq != r.seq {
            return Err(RefError::ViewOrderMismatch { view: r.view, id: r.id });
        }
        let msg = match history.get(r.id) {
            Some(m) => m,
            None => return Err(RefError::UnknownIdentity(r.id)),
        };
        if msg.content != r.content {
            return Err(RefError::ContentChanged(r.id));
        }
        if msg.seq != r.seq {
            return Err(RefError::OrderChanged { id: r.id, expected: r.seq, found: msg.seq });
        }
        Ok(())
    }

    /// Prepare against the current `(epoch, history_rev, kernel_rev)` and fully
    /// validate the candidate. Nothing is allocated or mutated.
    pub fn prepare(&self, history: &History, def: ProposalDef) -> Result<Prepared, Fault> {
        self.check_binding(history).map_err(Fault::Bind)?;
        let blocks = self.resolve(history, def.base_view, &def.ops, &def.dispositions)?;
        Ok(Prepared {
            proposal: Proposal {
                id: def.id,
                epoch: history.epoch(),
                history_rev: history.rev(),
                kernel_rev: self.state.kernel_rev,
                base_view: def.base_view,
                ops: def.ops,
                dispositions: def.dispositions,
            },
            blocks,
        })
    }

    /// Accept or reject atomically. Rejections leave `state` untouched; a repeat
    /// of an accepted proposal returns its receipt instead of applying again.
    pub fn accept(&mut self, history: &History, prepared: &Prepared) -> Result<AcceptOutcome, Fault> {
        let p = &prepared.proposal;

        // Epoch fencing comes first: a proposal from an older history generation is
        // invalid regardless of whether its token was once committed. Historical
        // receipts stay readable through `Kernel::receipt`, which is observational
        // only and never authorises acceptance.
        if p.epoch != history.epoch() {
            return Err(Fault::EpochMismatch { expected: p.epoch, found: history.epoch() });
        }
        if let Some(applied) = self.state.applied.get(&p.id) {
            if applied.proposal == *p {
                return Ok(AcceptOutcome::Duplicate { commit_rev: applied.commit_rev });
            }
            return Err(Fault::TokenReused(p.id));
        }
        if p.kernel_rev != self.state.kernel_rev {
            return Err(Fault::StaleKernel { expected: p.kernel_rev, found: self.state.kernel_rev });
        }
        if p.history_rev != history.rev() {
            return Err(Fault::StaleHistory { expected: p.history_rev, found: history.rev() });
        }
        self.check_binding(history).map_err(Fault::Bind)?;
        // Acceptance owns the completeness of the accounting it will write. Doing
        // this here, before `resolve` and before any mutation, means a candidate
        // that forgets a bound message, names a foreign one or names it twice is
        // rejected by the transaction itself and never reaches state.
        self.check_dispositions(history, &p.dispositions)?;

        // Revalidate the candidate against the history as it is *now*.
        let blocks = self.resolve(history, p.base_view, &p.ops, &p.dispositions)?;
        if blocks != prepared.blocks {
            return Err(Fault::Defect(Defect::PlanDrift));
        }
        if p.ops.is_empty() && p.dispositions.iter().all(|d| d.retain && d.cover.is_none() && d.omit.is_none()) {
            return Ok(AcceptOutcome::NoOp);
        }

        let mut next = self.state.next_block;
        let ids: Vec<BlockId> = (0..blocks.len() as u64).map(|i| BlockId(next + i)).collect();
        // Build the accounting the commit will record *before* touching state, so a
        // rejection here cannot leave a half-applied commit behind.
        let accounting = self.account_commit(history, &p.dispositions, &ids);
        for (b, id) in blocks.iter().zip(ids.iter()) {
            next += 1;
            self.state.blocks.insert(
                *id,
                Block { id: *id, epoch: b.epoch, tier: b.tier, summary: b.summary.clone(), sources: b.sources.clone(), children: b.children.clone() },
            );
        }
        self.state.next_block = next;
        self.state.kernel_rev = self.state.kernel_rev.next();
        self.state.commit_rev = self.state.commit_rev.next();
        self.state.history_rev = history.rev();
        self.state.binding = Binding::of(history);
        // Record the accepted disposition of every bound message, so the current
        // projection is explicit state rather than something a reader has to
        // infer from the proposal history.
        self.state.accounting = accounting;
        self.state.applied.insert(p.id, Applied { commit_rev: self.state.commit_rev, proposal: p.clone() });
        debug_assert!(self.state.validate_provenance().is_ok());
        debug_assert!(self.projection().is_ok());
        Ok(AcceptOutcome::Committed {
            proposal: p.id,
            kernel_rev: self.state.kernel_rev,
            commit_rev: self.state.commit_rev,
            blocks: ids,
        })
    }

    /// Every bound message has exactly one disposition, and no disposition names a
    /// message outside the binding. Declared as a set condition so it can run
    /// before block ids exist, and therefore before `resolve` allocates anything.
    fn check_dispositions(&self, history: &History, dispositions: &[Disposition]) -> Result<(), Fault> {
        let bound: BTreeSet<MsgId> = history.items().iter().map(|m| m.id).collect();
        let mut seen: BTreeSet<MsgId> = BTreeSet::new();
        for d in dispositions {
            if !bound.contains(&d.msg) {
                return Err(Fault::Commit(CommitError::ForeignDisposition(d.msg)));
            }
            if !seen.insert(d.msg) {
                return Err(Fault::Commit(CommitError::DuplicateDisposition(d.msg)));
            }
        }
        for m in history.items() {
            if !seen.contains(&m.id) {
                return Err(Fault::Commit(CommitError::UnaccountedSource(m.id)));
            }
        }
        Ok(())
    }

    /// Turn validated dispositions into the accounting the commit records. Cover
    /// indices are checked against `ids` rather than ignored: a cover that names no
    /// block of this commit must not silently become an uncovered message.
    fn account_commit(&self, history: &History, dispositions: &[Disposition], ids: &[BlockId]) -> BTreeMap<MsgId, Accounted> {
        let mut accounting: BTreeMap<MsgId, Accounted> = BTreeMap::new();
        for d in dispositions {
            let cover = d.cover.and_then(|index| ids.get(index).copied());
            debug_assert!(d.cover.is_none() || cover.is_some(), "cover index out of range survived validation");
            accounting.insert(d.msg, Accounted { retain: d.retain, cover, omit: d.omit });
        }
        debug_assert_eq!(accounting.len(), history.items().len(), "commit accounting is not one-to-one with the binding");
        accounting
    }

    /// Explicit rewrite reconciliation. A block survives only if every source
    /// still has the same identity, content, order token *and* group structure,
    /// and every consumed block survives too. Otherwise it is invalidated.
    pub fn reconcile(&mut self, history: &History) -> Reconciliation {
        let from = self.state.epoch;
        if history.epoch() <= from {
            return Reconciliation::Rejected(ReconcileReject::NotARewrite {
                kernel_epoch: from,
                history_epoch: history.epoch(),
            });
        }

        let mut dropped: BTreeSet<BlockId> = BTreeSet::new();
        loop {
            let mut changed = false;
            for (id, block) in &self.state.blocks {
                if dropped.contains(id) {
                    continue;
                }
                if self.block_invalidated(block, history, &dropped) {
                    dropped.insert(*id);
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }

        let kept: Vec<BlockId> = self.state.blocks.keys().copied().filter(|id| !dropped.contains(id)).collect();
        for id in &kept {
            if let Some(b) = self.state.blocks.get_mut(id) {
                b.epoch = history.epoch();
            }
        }
        self.state.blocks.retain(|id, _| !dropped.contains(id));
        self.state.views.clear();
        // Retention/omission decisions follow surviving message identities; they
        // do not assert unchanged source bytes. Coverage survives only when its
        // block passed structural reconciliation and still exists. Unaccounted
        // messages require explicit re-projection rather than silent omission.
        let mut accounting: BTreeMap<MsgId, Accounted> = BTreeMap::new();
        for m in history.items() {
            let prev = match self.state.accounting.get(&m.id) {
                Some(prev) => *prev,
                None => continue,
            };
            let mut next = prev;
            if let Some(block) = next.cover {
                if dropped.contains(&block) || !self.state.blocks.contains_key(&block) {
                    next.cover = None;
                }
            }
            if !next.retain && next.cover.is_none() && next.omit.is_none() {
                continue;
            }
            accounting.insert(m.id, next);
        }
        self.state.accounting = accounting;
        self.state.epoch = history.epoch();
        self.state.history_rev = history.rev();
        self.state.binding = Binding::of(history);
        self.state.kernel_rev = self.state.kernel_rev.next();
        self.state.commit_rev = self.state.commit_rev.next();

        Reconciliation::Reconciled {
            from,
            to: history.epoch(),
            kept,
            invalidated: dropped.into_iter().collect(),
            commit_rev: self.state.commit_rev,
        }
    }

    fn block_invalidated(&self, block: &Block, history: &History, dropped: &BTreeSet<BlockId>) -> bool {
        if block.children.iter().any(|c| dropped.contains(c)) {
            return true;
        }
        let mut groups: BTreeSet<GroupId> = BTreeSet::new();
        for s in &block.sources {
            match history.get(s.id) {
                Some(m) if m.seq == s.seq && m.content == s.content && m.group == s.group => {}
                _ => return true,
            }
            if let Some(g) = s.group {
                groups.insert(g);
            }
        }
        // Group structure must be preserved: no member added, removed or moved.
        for g in groups {
            let now = history.members(g);
            let then: Vec<&ViewItem> = block.sources.iter().filter(|s| s.group == Some(g)).collect();
            if now.len() != then.len() {
                return true;
            }
            for (m, s) in now.iter().zip(then.iter()) {
                if m.id != s.id || m.seq != s.seq || m.content != s.content {
                    return true;
                }
            }
        }
        false
    }

    fn resolve(
        &self,
        history: &History,
        base: ViewId,
        ops: &[Op],
        dispositions: &[Disposition],
    ) -> Result<Vec<PendingBlock>, Fault> {
        let view = match self.state.views.get(&base) {
            Some(v) => v,
            None => return Err(Fault::Defect(Defect::UnknownBaseView(base))),
        };
        if view.epoch != history.epoch() {
            return Err(Fault::Defect(Defect::BaseViewEpoch { view: view.epoch, history: history.epoch() }));
        }

        let mut pending: Vec<PendingBlock> = Vec::with_capacity(ops.len());
        for (oi, op) in ops.iter().enumerate() {
            pending.push(match op {
                Op::Fold { sources, children, summary, tier } => {
                    self.resolve_fold(history, oi, sources, children, summary, *tier)?
                }
                Op::FoldRange { range, children, summary, tier } => {
                    self.expand_range(history, oi, range, children, summary, *tier, dispositions)?
                }
            });
        }

        self.check_accounting(history, &pending, dispositions).map_err(Fault::Defect)?;
        Ok(pending)
    }

    /// One explicit-source fold: exact refs, ascending order, whole groups, and
    /// dependencies that resolve in this epoch.
    fn resolve_fold(
        &self,
        history: &History,
        oi: usize,
        sources: &[MsgRef],
        children: &[BlockId],
        summary: &str,
        tier: u8,
    ) -> Result<PendingBlock, Fault> {
        if sources.is_empty() {
            return Err(Fault::Defect(Defect::EmptySources { op: oi }));
        }
        let mut items: Vec<ViewItem> = Vec::with_capacity(sources.len());
        for (ri, r) in sources.iter().enumerate() {
            self.validate_ref(history, r).map_err(|err| Fault::Ref { op: oi, index: ri, err })?;
            let m = match history.get(r.id) {
                Some(m) => m,
                None => return Err(Fault::Ref { op: oi, index: ri, err: RefError::UnknownIdentity(r.id) }),
            };
            if items.last().map(|p: &ViewItem| p.seq >= m.seq).unwrap_or(false) {
                return Err(Fault::Defect(Defect::SourceOrder { op: oi }));
            }
            items.push(ViewItem::of(m));
        }
        self.check_children(history, oi, children)?;
        self.check_group_complete(oi, &items, history)?;
        self.check_fold_sources(oi, &items, summary)?;
        Ok(PendingBlock { epoch: history.epoch(), tier, summary: summary.to_string(), sources: items, children: children.to_vec() })
    }

    /// A fold of a grouped exchange takes the whole exchange: a summary that
    /// keeps the call but folds away its result is not a legal compression.
    fn check_group_complete(&self, oi: usize, items: &[ViewItem], history: &History) -> Result<(), Fault> {
        let covered: BTreeSet<MsgId> = items.iter().map(|i| i.id).collect();
        for s in items {
            let group = match s.group {
                Some(g) => g,
                None => continue,
            };
            for m in history.members(group) {
                if !covered.contains(&m.id) {
                    return Err(Fault::Defect(Defect::GroupSplit { op: oi, group, missing: m.id }));
                }
            }
        }
        Ok(())
    }

    /// The list spelling answers to the same rules as a range: no re-folding of
    /// covered material, and the summary must be a summary.
    fn check_fold_sources(&self, oi: usize, items: &[ViewItem], summary: &str) -> Result<(), Fault> {
        let ids: Vec<MsgId> = items.iter().map(|i| i.id).collect();
        self.check_overlap(oi, &ids[..])?;
        let joined: String = items.iter().map(|i| i.content.as_str()).collect();
        fold::check_summary(oi, summary, &joined)?;
        Ok(())
    }

    /// Consumed blocks must exist in this epoch: provenance never crosses an epoch
    /// boundary implicitly.
    fn check_children(&self, history: &History, oi: usize, children: &[BlockId]) -> Result<(), Fault> {
        for c in children {
            match self.state.blocks.get(c) {
                Some(b) if b.epoch == history.epoch() => {}
                Some(b) => {
                    return Err(Fault::Defect(Defect::ForeignDependency { op: oi, dependency: *c, epoch: b.epoch }))
                }
                None => return Err(Fault::Defect(Defect::MissingDependency { op: oi, missing: *c })),
            }
        }
        Ok(())
    }

    fn check_accounting(
        &self,
        history: &History,
        pending: &[PendingBlock],
        dispositions: &[Disposition],
    ) -> Result<(), Defect> {
        let mut seen: BTreeMap<MsgId, &Disposition> = BTreeMap::new();
        for d in dispositions {
            if seen.insert(d.msg, d).is_some() {
                return Err(Defect::DuplicateDisposition(d.msg));
            }
            if history.get(d.msg).is_none() {
                return Err(Defect::UnknownMessage(d.msg));
            }
        }

        let coverage: Vec<BTreeSet<MsgId>> = pending.iter().map(|p| self.pending_coverage(p)).collect();
        for m in history.items() {
            let d = match seen.get(&m.id) {
                Some(d) => *d,
                None => return Err(Defect::Unaccounted(m.id)),
            };
            let has_cover = d.cover.is_some();
            let has_omit = d.omit.is_some();
            if !d.retain && !has_cover && !has_omit {
                return Err(Defect::Unaccounted(m.id));
            }
            if has_cover && has_omit {
                return Err(Defect::ContradictoryDisposition(m.id));
            }
            // Retained *and* covered is legitimate (pinned material). Retained and
            // omitted is not: the message cannot be both kept and dropped.
            if d.retain && has_omit {
                return Err(Defect::ContradictoryDisposition(m.id));
            }
            if let Some(reason) = d.omit {
                if reason == OmitReason::Unspecified {
                    return Err(Defect::OmittedWithoutReason(m.id));
                }
            }
            if let Some(index) = d.cover {
                let set = match coverage.get(index) {
                    Some(s) => s,
                    None => return Err(Defect::CoverOutOfRange { msg: m.id, index }),
                };
                if !set.contains(&m.id) {
                    return Err(Defect::CoverNotInSources { msg: m.id, index });
                }
            }
        }
        Ok(())
    }

    fn pending_coverage(&self, p: &PendingBlock) -> BTreeSet<MsgId> {
        let mut set: BTreeSet<MsgId> = p.sources.iter().map(|s| s.id).collect();
        for c in &p.children {
            set.extend(self.transitive_sources(*c));
        }
        set
    }

    pub fn transitive_sources(&self, id: BlockId) -> BTreeSet<MsgId> {
        let mut out = BTreeSet::new();
        let mut seen = BTreeSet::new();
        let mut stack = vec![id];
        while let Some(b) = stack.pop() {
            if !seen.insert(b) {
                continue;
            }
            if let Some(blk) = self.state.blocks.get(&b) {
                out.extend(blk.sources.iter().map(|s| s.id));
                stack.extend(blk.children.iter().copied());
            }
        }
        out
    }
}

impl State {
    /// Prove that all dependencies resolve and the block graph is acyclic.
    pub fn validate_provenance(&self) -> Result<(), Defect> {
        for (id, b) in &self.blocks {
            if b.sources.is_empty() {
                return Err(Defect::EmptySources { op: 0 });
            }
            for c in &b.children {
                if !self.blocks.contains_key(c) {
                    return Err(Defect::MissingDependency { op: 0, missing: *c });
                }
                if c == id {
                    return Err(Defect::Cycle(*id));
                }
            }
        }

        #[derive(Clone, Copy, PartialEq)]
        enum Mark {
            New,
            Open,
            Done,
        }
        fn visit(
            id: BlockId,
            blocks: &BTreeMap<BlockId, Block>,
            marks: &mut BTreeMap<BlockId, Mark>,
        ) -> Result<(), Defect> {
            match marks.get(&id).copied().unwrap_or(Mark::Done) {
                Mark::Done => return Ok(()),
                Mark::Open => return Err(Defect::Cycle(id)),
                Mark::New => {}
            }
            marks.insert(id, Mark::Open);
            for c in &blocks[&id].children {
                visit(*c, blocks, marks)?;
            }
            marks.insert(id, Mark::Done);
            Ok(())
        }

        let mut marks: BTreeMap<BlockId, Mark> = self.blocks.keys().map(|k| (*k, Mark::New)).collect();
        for id in self.blocks.keys().copied().collect::<Vec<_>>() {
            visit(id, &self.blocks, &mut marks)?;
        }
        Ok(())
    }
}
