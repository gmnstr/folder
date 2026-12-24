//! Transactional kernel state: immutable presented views, append-safe
//! references, prepare/validate/accept, and explicit rewrite reconciliation.

use std::collections::{BTreeMap, BTreeSet};

use crate::history::{History, Message};
use crate::{
    BlockId, CommitRev, Epoch, GroupId, HistoryRev, Incarnation, KernelRev, MsgId, ProposalId, Seq, StoreId, ViewId,
};

pub(crate) mod fold;

pub use fold::{FoldRange, RangeError, RangePoint, RenderSlot, RenderView, Rendered};

/// How many presentation views the kernel retains, named and rendered together.
///
/// Every view is part of the accepted state and is serialized with every payload, so
/// the retained set is a durable budget, not a cache: an unbounded set would grow the
/// state with the number of proposals a host makes rather than with the history it
/// holds. Beyond this many, the oldest views are dropped and a reference citing one is
/// refused with [`RefError::UnknownView`]; the caller issues a fresh view. The number
/// is small on purpose — a host needs the projection it is showing and the base view
/// its next proposal cites, not a log of every projection it ever displayed.
pub const MAX_RETAINED_VIEWS: usize = 8;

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
///
/// A view is stamped with the identity of the host lifetime that issued it, so a
/// reference built from it can be fenced before any state is consulted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct View {
    pub id: ViewId,
    pub store: StoreId,
    pub incarnation: Incarnation,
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
        MsgRef {
            store: self.store,
            incarnation: self.incarnation,
            epoch: self.epoch,
            view: self.id,
            id: item.id,
            seq: item.seq,
            content: item.content.clone(),
        }
    }
}

/// A capability over one message, bound to one host namespace, one host lifetime,
/// one history generation, one presented view, and to the exact identity, order
/// token and content that view showed. Bare display strings are never refs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MsgRef {
    pub store: StoreId,
    pub incarnation: Incarnation,
    pub epoch: Epoch,
    pub view: ViewId,
    pub id: MsgId,
    pub seq: Seq,
    pub content: String,
}

/// A capability over one committed block. `anchor` is the order token the block
/// stood at when the reference was issued: a block whose span moved is a
/// different capability even when its id is unchanged. `summary_version` is the
/// generation of the summary the reference was issued against: a refold replaces
/// the summary without moving the anchor, so the anchor alone would let a
/// capability that named the old text authorise an operation on the new one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BlockRef {
    pub store: StoreId,
    pub incarnation: Incarnation,
    pub epoch: Epoch,
    pub block: BlockId,
    pub anchor: Seq,
    pub summary_version: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RefError {
    WrongStore { expected: StoreId, found: StoreId },
    WrongIncarnation { expected: Incarnation, found: Incarnation },
    WrongEpoch { expected: Epoch, found: Epoch },
    UnknownView(ViewId),
    ViewEpochMismatch { view: ViewId, view_epoch: Epoch, ref_epoch: Epoch },
    NotInView { view: ViewId, id: MsgId },
    ViewContentMismatch { view: ViewId, id: MsgId },
    ViewOrderMismatch { view: ViewId, id: MsgId },
    UnknownIdentity(MsgId),
    ContentChanged(MsgId),
    OrderChanged { id: MsgId, expected: Seq, found: Seq },
    UnknownBlock(BlockId),
    /// The block exists but has been retired; its id is burned, not reusable.
    RetiredBlock(BlockId),
    AnchorMoved { block: BlockId, expected: Seq, found: Seq },
    /// The block's summary was replaced after this reference was issued. The anchor
    /// did not move, so without this the capability that named the old text would
    /// authorise operations on text it never saw.
    SummarySuperseded { block: BlockId, expected: u32, found: u32 },
    /// A refold was requested for a block the host has not restored inline.
    NotRestored(BlockId),
    /// A restore was requested for a block that is already restored.
    AlreadyRestored(BlockId),
}

// ---------------------------------------------------------------------------
// Blocks, dispositions, proposals
// ---------------------------------------------------------------------------

/// Why a block is no longer part of the live projection. Retirement is terminal:
/// the id is burned so a stale capability cannot silently address a new block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Retirement {
    /// The block was unfolded; carried covers are withdrawn, not historical dispositions restored.
    Unfolded,
    /// The block was consumed by another block, which now stands for it.
    Consumed(BlockId),
    /// The block was replaced, atomically, by caller-directed frontier parts. The
    /// parts together stand for the retired block; they are not children of it and
    /// do not consume anything, so each of them is a live block in its own right.
    Decomposed { into: Vec<BlockId> },
    /// A rewrite invalidated the block: its own provenance changed, or a block it
    /// copies or consumes was itself invalidated. The block is kept as a tombstone
    /// rather than deleted, so names that point at it stay resolvable, and because
    /// it keeps the epoch it was written in it can never be rendered, copied or
    /// consumed again. Invalidity is durable: a tombstone is never revived, and a
    /// later reconciliation reports it as already invalidated, not as newly so.
    Invalidated,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlockStatus {
    /// Part of the current projection. `Block::restored` says whether its text is
    /// currently shown inline.
    Active,
    Retired(Retirement),
}

/// A committed compression block. Sources are the exact view items it folded;
/// `children` are the blocks it consumed. The block keeps its identity for its
/// whole life: refolding replaces the summary in place, it never allocates a new
/// block, and retirement removes it from the projection without deleting it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    pub id: BlockId,
    pub epoch: Epoch,
    pub tier: u8,
    pub summary: String,
    pub sources: Vec<ViewItem>,
    pub children: Vec<BlockId>,
    /// Blocks this one copies rather than consumes. A copy edge is declared
    /// provenance and nothing else: it never retires its target and never stands
    /// for its target's coverage, so the same block may be copied by many blocks
    /// across many generations.
    pub copied: Vec<BlockId>,
    pub status: BlockStatus,
    /// Set by `Op::Restore`, cleared by unfold, refold, retire, decompose and by
    /// reconciliation of an invalidated block. It records that the *host* asserted
    /// this block's text was shown inline: the kernel does not observe the
    /// projection or the model, and no render path reads the flag, so it is an
    /// assertion and not evidence of exposure. Its only effects are that a refold
    /// becomes permitted and a second restore is refused. Restoring is a view
    /// transition, not a new block.
    pub restored: bool,
    /// How many times the summary was replaced in place.
    pub refolds: u32,
}

impl Block {
    pub fn is_active(&self) -> bool {
        matches!(self.status, BlockStatus::Active)
    }

    /// Whether a rewrite invalidated this block. A tombstone is kept so names that
    /// point at it stay resolvable, but it is never live again.
    pub fn is_invalidated(&self) -> bool {
        matches!(self.status, BlockStatus::Retired(Retirement::Invalidated))
    }
}

/// Explicit disposition of one history item in the candidate projection.
/// `retain + cover` together is legal: covered-but-retained (pinned) material.
/// `carry` keeps whatever the accepted projection already says about the message,
/// which is how a later proposal preserves earlier coverage without restating it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Disposition {
    pub msg: MsgId,
    pub retain: bool,
    /// Index into the block-producing ops of *this* proposal, in order.
    pub cover: Option<usize>,
    pub omit: Option<OmitReason>,
    pub carry: bool,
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
        Disposition { msg, retain: true, cover: None, omit: None, carry: false }
    }
    pub fn cover(msg: MsgId, block: usize) -> Disposition {
        Disposition { msg, retain: false, cover: Some(block), omit: None, carry: false }
    }
    pub fn pinned_cover(msg: MsgId, block: usize) -> Disposition {
        Disposition { msg, retain: true, cover: Some(block), omit: None, carry: false }
    }
    pub fn omit(msg: MsgId, reason: OmitReason) -> Disposition {
        Disposition { msg, retain: false, cover: None, omit: Some(reason), carry: false }
    }
    /// Preserve the accepted disposition of this message. If the message has none
    /// yet, it is retained.
    pub fn carry(msg: MsgId) -> Disposition {
        Disposition { msg, retain: false, cover: None, omit: None, carry: true }
    }
}

/// One caller-directed frontier member. A part is a block-producing op that
/// replaces one slice of a decomposed block's coverage. A part either folds its
/// own sources (plus consumed children, exactly like `Op::Fold`) or copies one
/// already-existing frontier member, in which case it inherits that member's
/// provenance and consumes nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrontierPart {
    pub sources: Vec<MsgRef>,
    pub children: Vec<BlockId>,
    /// The frontier member this part stands in for. `copy_of` names exactly one
    /// block and requires `sources` and `children` to be empty: the copied block
    /// supplies the provenance, and copying never retires or takes over its
    /// coverage.
    pub copy_of: Option<BlockId>,
    pub summary: String,
    pub tier: u8,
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
    /// Replace one active block with a caller-chosen frontier in a single atomic
    /// step. The parts are produced together, in order, and cover indices refer to
    /// them by position. Whatever current coverage the replaced block held is
    /// redistributed to the parts by intersection with each part's provenance; the
    /// parts' provenances may overlap, but the coverage they take over may not.
    /// An empty `parts` list is accounting-equivalent to `Op::Unfold`.
    Decompose { block: BlockRef, parts: Vec<FrontierPart> },
    /// Show a block's text inline. The block stays active and keeps its coverage;
    /// only the projection changes.
    Restore { block: BlockRef },
    /// Retire a block: its messages become live text again.
    Unfold { block: BlockRef },
    /// Replace a restored block's summary in place, keeping its identity, coverage
    /// and tier. A block that was not restored cannot be refolded: the host has to
    /// see the text before it can summarise it again.
    Refold { block: BlockRef, summary: String, tier: Option<u8> },
    /// Permanently prohibit verbatim projection and rendered declared provenance
    /// containing this identity. The same transaction must establish that condition.
    Exclude { message: MsgRef },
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
    pub copied: Vec<BlockId>,
}

/// Validated candidate. Holding one grants nothing: acceptance revalidates it
/// against the current history and revisions, including the exact plan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prepared {
    pub proposal: Proposal,
    pub blocks: Vec<PendingBlock>,
    /// Transitions on blocks that already exist, in proposal order.
    pub actions: Vec<BlockAction>,
    /// The presentation this candidate was validated against. Private: only
    /// `Kernel::prepare` can record evidence, so a caller cannot hand `accept` a
    /// witness for references the kernel never checked.
    presented: Presented,
}

/// The views that presented a candidate's references, captured while those views
/// were retained.
///
/// Acceptance revalidates a candidate from the state tables, but the kernel's own
/// view budget may have evicted a view in between without the history or the block
/// table moving. A commit re-resolves exactly the same ops and fences the epoch,
/// the history revision and the kernel revision, so a `(view, message)` pair the
/// kernel verified when the candidate was prepared is still sound evidence when it
/// is accepted: eviction is the only thing that can have happened in between. The
/// witness therefore holds the candidate's own references and nothing else — it
/// cannot present a message the candidate did not cite, and it never outlives the
/// candidate.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Presented {
    // Deliberately private: a witness is evidence the kernel gathered, so a caller
    // may hold one and pass it back, but only `Kernel::prepare` can write into it.
    // `Default` is the empty witness, which vouches for nothing.
    base: Option<ViewId>,
    refs: BTreeSet<(ViewId, MsgId)>,
}

impl Presented {
    /// A witness for one candidate: its base view and every message it cites.
    fn of(base: ViewId, ops: &[Op]) -> Presented {
        let mut presented = Presented { base: Some(base), refs: BTreeSet::new() };
        for op in ops {
            match op {
                Op::Fold { sources, .. } => {
                    for source in sources {
                        presented.refs.insert((source.view, source.id));
                    }
                }
                Op::FoldRange { range, .. } => {
                    for point in [&range.start, &range.end] {
                        if let RangePoint::Msg(m) = point {
                            presented.refs.insert((m.view, m.id));
                        }
                    }
                }
                Op::Exclude { message } => {
                    presented.refs.insert((message.view, message.id));
                }
                Op::Decompose { parts, .. } => {
                    for part in parts {
                        for source in &part.sources {
                            presented.refs.insert((source.view, source.id));
                        }
                    }
                }
                Op::Restore { .. } | Op::Unfold { .. } | Op::Refold { .. } => {}
            }
        }
        presented
    }

    /// Whether some view vouched for this message when the candidate was prepared.
    fn covers(&self, r: &MsgRef) -> bool {
        self.refs.contains(&(r.view, r.id))
    }
}

/// One non-allocating transition the commit performs on an existing block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlockAction {
    Restore(BlockId),
    Unfold(BlockId),
    Refold { block: BlockId, summary: String, tier: Option<u8> },
    /// The block is consumed by the block-producing op at this index.
    Retire { block: BlockId, by: usize },
    /// The block is replaced by the block-producing ops at these indices, in order.
    Decompose { block: BlockId, into: Vec<usize> },
}

/// The whole validated plan: new blocks plus transitions. Compared as a unit, so a
/// candidate prepared against a different state is refused rather than merged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Plan {
    pub blocks: Vec<PendingBlock>,
    pub actions: Vec<BlockAction>,
    /// The dispositions the plan was validated with, kept so the commit can turn
    /// them into accounting without re-reading the proposal.
    pub dispositions: Vec<Disposition>,
    /// Coverage the kernel redistributes on its own authority: the current covers
    /// of a replaced block, split among its frontier parts by provenance
    /// intersection. A message listed here needs no disposition at all, and an
    /// explicit disposition may only agree with it, withdraw it, or change its
    /// retention — never point it somewhere else.
    pub redistribute: BTreeMap<MsgId, usize>,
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
    /// The first identity the history had never given out. The identities of dropped messages lie
    /// below it, and nothing else shows them. `None`: read from a record written before it was
    /// kept. The next commit records it.
    pub next_id: Option<MsgId>,
    pub items: Vec<Message>,
}

impl Binding {
    pub fn of(history: &History) -> Binding {
        Binding {
            epoch: history.epoch(),
            history_rev: history.rev(),
            next_id: Some(history.next_id()),
            items: history.items().to_vec(),
        }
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
    /// The accepted projection points a cover at a retired block.
    CoverOnRetiredBlock { msg: MsgId, block: BlockId },
    /// The supplied history belongs to a later epoch than the accepted
    /// projection, so a rewrite has not been reconciled yet. Rendering it would
    /// print a summary for text the kernel has not re-examined.
    StaleEpoch { expected: Epoch, found: Epoch },
    /// The supplied history diverges from the accepted binding, so what would
    /// render is not the accepted projection. The binding is the accepted bytes,
    /// not the identities: a same-epoch change behind an unchanged id diverges
    /// exactly like a truncated or grown one, and is refused rather than repaired.
    Bind(BindError),
    /// A permanent exclusion obligation would be violated.
    ExcludedMessage(MsgId),
    /// A rendered block declares an excluded identity in its transitive provenance.
    ExcludedProvenance { block: BlockId, msg: MsgId },
    /// No view id is left to allocate, so the projection cannot be published under
    /// a name of its own. Reusing the last id would make two projections answer to
    /// one name, which is refused instead.
    Exhausted,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State {
    /// The host namespace and host lifetime that wrote this state. Adopted
    /// verbatim on recovery; never derived from anything inside the state.
    pub store: StoreId,
    pub incarnation: Incarnation,
    /// Every lifetime this store has ever written under, ending with the one above.
    /// Refusing a lifetime that appears here is what makes "two recoveries of one
    /// store never share an incarnation" (I1) a property the kernel can prove rather
    /// than a promise the host makes: a state that re-adopted an earlier lifetime
    /// would otherwise revive the capabilities that lifetime issued.
    pub spent: BTreeSet<Incarnation>,
    pub epoch: Epoch,
    pub history_rev: HistoryRev,
    pub kernel_rev: KernelRev,
    pub commit_rev: CommitRev,
    pub next_block: u64,
    pub next_view: u64,
    pub binding: Binding,
    pub blocks: BTreeMap<BlockId, Block>,
    pub views: BTreeMap<ViewId, View>,
    /// Issued rendered views, kept so a slot can be resolved back to a capability.
    pub rendered: BTreeMap<ViewId, RenderView>,
    pub applied: BTreeMap<ProposalId, Applied>,
    pub accounting: BTreeMap<MsgId, Accounted>,
    /// Permanent identity-based structural exclusion obligations, independent of
    /// the current accounting and retained even when a rewrite removes an identity.
    pub excluded: BTreeSet<MsgId>,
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
    /// The history gives out identities from another place than the binding left off, so one that a
    /// dropped message had could be given out again. `kernel` is the next identity the binding
    /// recorded, `history` the one this history states. Within an epoch only appends take identities,
    /// one each and in order.
    IdentityDiverged { kernel: MsgId, history: MsgId, appended: usize },
    /// The binding holds a message whose identity it also calls the next one, or a later one.
    IdentityUnspent(MsgId),
    /// The revision advanced by another count than the messages appended since the binding.
    /// Within an epoch only appends advance it, once each.
    RevisionDiverged { kernel: HistoryRev, history: HistoryRev, appended: usize },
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
    /// A block was consumed twice, or consumed and acted on in one proposal.
    DuplicateChild { op: usize, block: BlockId },
    /// A child block is no longer live, so consuming it would resurrect coverage.
    RetiredChild { op: usize, block: BlockId },
    ConflictingBlockOps(BlockId),
    /// `carry` must stand alone: it is not a modifier on retain/cover/omit.
    CarryWithDisposition(MsgId),
    /// The proposal would create a block that no disposition covers.
    UncoveredBlock { index: usize },
    /// A refold may not lower a block's tier: detail never gets cheaper by refolding.
    TierRegression { block: BlockId, from: u8, to: u8 },
    /// A parent was declared below the tier of a block it consumes. Tier is monotone
    /// along consumption (I5): "deeper" must not mean "shallower" on one path, so a
    /// parent may not sit beneath what it rolled up.
    TierBelowChild { op: usize, child: BlockId, tier: u8, child_tier: u8 },
    /// The state claims a lifetime that its own record of spent lifetimes does not
    /// contain, so the state was not produced by any recovery this store performed.
    LifetimeUnrecorded { incarnation: Incarnation },
    /// A block has been refolded `u32::MAX` times and its summary generation has no
    /// room left. Refusing is the only safe answer: a wrapped generation would
    /// re-validate references naming a summary that has since been replaced.
    RefoldLimit { block: BlockId },
    /// Exclusion obligations must agree with the durable accepted receipts.
    ExclusionLedgerMismatch,
    /// A retained presentation is filed under a `ViewId` its own `id` field does
    /// not carry. Views and projections are addressed by map key, so such a pair
    /// would answer a reference with another presentation's material; no kernel
    /// path writes one, and recovery refuses a durable state that holds it.
    PresentationKeyMismatch { key: ViewId, embedded: ViewId },
    /// A block is filed under a `BlockId` its own `id` field does not carry. The key
    /// is what every reference, disposition, retirement edge and reprojection names,
    /// so the two cannot disagree: accepting a durable state that holds such a pair
    /// would let the same block be found under two names and never under one of them,
    /// depending on which side the reader trusts. No kernel path writes one, and
    /// recovery refuses it rather than choosing a side.
    BlockKeyMismatch { key: BlockId, embedded: BlockId },
    /// Two blocks name the same block as a child, so it would have been consumed
    /// twice. Acceptance refuses a second consumption — within one proposal through
    /// `DuplicateChild`, across proposals because the first commit retires the child
    /// and `RetiredChild` refuses it — so only a forged state can hold the shape.
    DoubleConsumption { block: BlockId, first: BlockId, second: BlockId },
    /// A block a retired parent names as its child is still active. A child is consumed
    /// when its parent is allocated, and no transition returns a block to the live
    /// projection, so the shape cannot come out of acceptance; a forged durable state can
    /// hold it. (An *active* parent naming an active child is a different defect and is
    /// reported as `ConflictingBlockOps`.)
    LiveChild { block: BlockId, parent: BlockId },
    Cycle(BlockId),
    PlanDrift,
    /// A plan needs more block ids than the cursor has left, so allocating them
    /// would run past the last representable id and wrap onto ids already in use.
    /// The commit is refused before anything is published; no ids are burnt.
    BlockIdExhausted { cursor: u64, count: u64 },
    /// A decomposition part may only stand in for one frontier member.
    DuplicateCopy { op: usize, block: BlockId },
    /// A decomposition part may not copy the block it is replacing.
    SelfCopy { op: usize, block: BlockId, part: usize },
    /// A copied block must be a member of the decomposed block's frontier. Copying
    /// an unrelated block would import provenance the replaced block never held.
    CopyOutsideFrontier { op: usize, block: BlockId, part: usize },
    /// A copied part stands in for its target's provenance; it cannot also declare
    /// sources or consume children of its own.
    CopyWithSources { op: usize, part: usize },
    /// Two decomposition parts both claim current coverage of the same message. The
    /// parts' provenances may overlap; the coverage they take over may not.
    FrontierOverlap { msg: MsgId, first: usize, second: usize },
    /// A disposition tried to hand a replaced block's coverage to a part whose
    /// provenance does not contain the message. Dispositions may change retention or
    /// withdraw coverage; they may not invent it.
    FrontierCoverInvented { msg: MsgId, index: usize },
    /// A copy part carried a summary of its own. A copy stands for the block it
    /// copies, so it reuses that block's summary instead of re-summarising.
    CopySummaryDiffers { op: usize, part: usize, block: BlockId },
    /// A block that is not itself invalidated depends on an invalidated one: the
    /// dependency is a child, a copy, the parent it was consumed by or a part that
    /// replaced it. Invalidation cascades along exactly these edges, so no proposal and
    /// no reconciliation can produce this shape; recovery refuses a durable state that
    /// holds it. Ordinary retirement is not invalidity: a consumed, decomposed or
    /// unfolded dependency stays legal at every position, live or retired.
    DependsOnInvalidated { block: BlockId, dependency: BlockId },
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
    /// No view id is left to allocate. The cursor cannot advance past the last
    /// representable id, and handing the last one out again would make two views
    /// answer to one name, so the request is refused instead.
    Exhausted,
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
        /// Every block that survived, in id order. Tombstones are not kept: they are
        /// still in the table, but they are no longer part of the live projection.
        kept: Vec<BlockId>,
        /// Blocks this pass invalidated, in id order — not the tombstones a previous
        /// pass already made. Invalidity is durable, so a second reconciliation of an
        /// unrelated rewrite reports nothing here.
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
    /// The host identity this kernel writes under. Capabilities it issues are
    /// stamped with it; a reference from any other lifetime is fenced.
    store: StoreId,
    incarnation: Incarnation,
}

impl Kernel {
    pub fn new(history: &History) -> Kernel {
        Kernel::with_identity(StoreId(0), Incarnation(0), history)
    }

    /// An explicit host identity. Adopted verbatim: the kernel never derives,
    /// increments or substitutes an identity, because a derived one would come
    /// from remembered state and a restored state would then look fresh.
    pub fn with_identity(store: StoreId, incarnation: Incarnation, history: &History) -> Kernel {
        Kernel {
            store,
            incarnation,
            state: State {
                store,
                incarnation,
                spent: BTreeSet::from([incarnation]),
                epoch: history.epoch(),
                history_rev: history.rev(),
                kernel_rev: KernelRev(0),
                commit_rev: CommitRev(0),
                next_block: 1,
                next_view: 0,
                binding: Binding::of(history),
                blocks: BTreeMap::new(),
                views: BTreeMap::new(),
                rendered: BTreeMap::new(),
                applied: BTreeMap::new(),
                accounting: BTreeMap::new(),
                excluded: BTreeSet::new(),
            },
        }
    }

    pub fn identity(&self) -> (StoreId, Incarnation) {
        (self.store, self.incarnation)
    }

    /// Load accepted state (after journal recovery). What load proves is structural:
    /// every block reference resolves to a block that exists, the block graph is
    /// acyclic, at most one parent consumes a block and a retired parent's children
    /// are retired too, the incarnation is recorded as spent, the exclusion ledger
    /// equals the `Exclude` ops the applied proposals wrote, presentation map keys
    /// match the ids they carry, and every covered message is one its block
    /// transitively stands for *by identity* — the same coverage predicate
    /// acceptance applies. It does not prove the provenance is true: no summary is
    /// compared against the material it claims to compress, and coverage is
    /// membership by message id, not by content. Whether the state's material still
    /// agrees with the host's history is the binding check's question, asked when the
    /// state is used, not here.
    ///
    /// Allocation counters are lifted above anything the recovered state holds,
    /// so a rollback cannot re-hand out an id that survives in that state.
    ///
    /// This is the low-level constructor: it adopts the state's own incarnation
    /// verbatim and does no identity fencing. [`crate::identity::recover`] is the
    /// supported restart route — it checks the recovery point, then calls this.
    /// A caller that builds a kernel straight from a log skips the fence that makes
    /// a dead lifetime's capabilities dead.
    pub fn from_state(mut state: State) -> Result<Kernel, Fault> {
        let (next_block, next_view) = Kernel::check_state(&state)?;
        state.next_block = next_block;
        state.next_view = next_view;
        let mut kernel = Kernel { store: state.store, incarnation: state.incarnation, state };
        // A state written before the cap existed can carry more presentations than a
        // live kernel keeps. Recovery trims it the same way an issue would, oldest
        // first, so a legacy payload stays readable and only loses the ability to cite
        // views it had already stopped showing.
        kernel.retain_recent_views();
        Ok(kernel)
    }

    /// Everything [`Kernel::from_state`] checks before a state becomes a kernel,
    /// answered without taking ownership, and returning the cursors the caller
    /// installs. Recovery asks this of every committed payload and keeps only one of
    /// them, so a check that demanded a copy would make it copy all of them.
    pub(crate) fn check_state(state: &State) -> Result<(u64, u64), Fault> {
        state.check_recoverable()?;
        // The cursor is lifted above every id the recovered state already holds, so a
        // rollback can never re-hand one that survives in it. The lift itself must not
        // wrap: a state holding the last representable id leaves no id to hand out, and
        // loading it with a wrapped cursor would answer new requests with ids the state
        // is already filed under.
        let next_block = state
            .blocks
            .keys()
            .map(|b| b.0)
            .try_fold(state.next_block.max(1), |hi, id| id.checked_add(1).map(|next| hi.max(next)))
            .ok_or(Fault::Defect(Defect::BlockIdExhausted {
                cursor: state.blocks.keys().next_back().map(|b| b.0).unwrap_or(0),
                count: 1,
            }))?;
        let next_view = state
            .views
            .keys()
            .chain(state.rendered.keys())
            .map(|v| v.0)
            .try_fold(state.next_view, |hi, id| id.checked_add(1).map(|next| hi.max(next)))
            .ok_or(Fault::Projection(ProjectionError::Exhausted))?;
        Ok((next_block, next_view))
    }

    /// Load-time check of the accepted projection: internal consistency *and* the
    /// same coverage predicate acceptance applies. Gaps are legal (a rewrite can
    /// invalidate coverage and demand fresh planning), but a dangling cover, a
    /// cover by a block that does not represent the message, a disposition for a
    /// message outside the committed binding, or a contradictory entry is never
    /// legal — a durable record holding one proves damage. These are the rules a
    /// later record can still decide: they read the binding, the block table and the
    /// accounting, and none of them asks what the proposal looked like when a block
    /// was allocated.
    fn check_accounting_state(&self) -> Result<(), ProjectionError> {
        self.state.check_accounting_state()
    }

    /// One entry on its own: the same contradiction and emptiness rules that apply
    /// when a disposition arrives, so a forged payload cannot hold a projection
    /// that acceptance would have refused.
    fn check_disposition(msg: MsgId, accounted: &Accounted) -> Result<(), ProjectionError> {
        State::check_disposition(msg, accounted)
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
        let appended = items.len() - b.items.len();
        if history.rev().0 - b.history_rev.0 != appended as u64 {
            return Err(BindError::RevisionDiverged { kernel: b.history_rev, history: history.rev(), appended });
        }
        // A binding written before the next identity was recorded says nothing about it. What it can
        // still say is that the appended messages took the last identities given out, in order.
        let next = b.next_id.map(|id| id.0).or(history.next_id().0.checked_sub(appended as u64));
        let in_order = |next: u64| {
            next.checked_add(appended as u64) == Some(history.next_id().0)
                && items[b.items.len()..].iter().zip(next..).all(|(m, id)| m.id.0 == id)
        };
        if !next.is_some_and(in_order) {
            let kernel = MsgId(next.unwrap_or(0));
            return Err(BindError::IdentityDiverged { kernel, history: history.next_id(), appended });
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
        self.state.next_view =
            self.state.next_view.checked_add(1).ok_or(ViewError::Exhausted)?;
        self.state.views.insert(
            id,
            View {
                id,
                store: self.store,
                incarnation: self.incarnation,
                epoch: history.epoch(),
                history_rev: history.rev(),
                items,
            },
        );
        self.retain_recent_views();
        Ok(id)
    }

    /// Release one presentation view before its lease expires.
    ///
    /// A view is serialized with every durable payload, so a host that cites a view
    /// only for the operation that issued it can return it immediately instead of
    /// waiting for the oldest-lease eviction. The id is burned, never reused; a
    /// reference that still cites it is refused with [`RefError::UnknownView`].
    pub fn drop_view(&mut self, id: ViewId) {
        self.state.views.remove(&id);
        self.state.rendered.remove(&id);
    }

    /// Drop the oldest presentation views so at most [`MAX_RETAINED_VIEWS`] remain,
    /// counting named and rendered views together.
    ///
    /// A view is a lease on one projection, not durable evidence: it is stored in the
    /// state and serialized with every payload, so an unbounded set would grow the
    /// durable footprint with the number of proposals instead of with the history.
    /// Eviction removes the oldest ids first, which are exactly the ones a host has
    /// stopped citing; a reference to an evicted view is refused with
    /// [`RefError::UnknownView`] and the caller issues a fresh one. Nothing else
    /// changes: ids are burned rather than reused, and every retained view keeps the
    /// epoch it was written in, so eviction never invents a capability.
    fn retain_recent_views(&mut self) {
        let mut ids: Vec<ViewId> = self.state.views.keys().copied().collect();
        ids.extend(self.state.rendered.keys().copied());
        ids.sort_by_key(|id| id.0);
        ids.dedup();
        let excess = ids.len().saturating_sub(MAX_RETAINED_VIEWS);
        for id in ids.into_iter().take(excess) {
            self.state.views.remove(&id);
            self.state.rendered.remove(&id);
        }
    }

    /// Present the current model-visible projection as one immutable view. Slots
    /// are the only stable thing a model can cite, and they are presentation: the
    /// items behind them are capabilities, so a slot that drifts under a later
    /// projection cannot be mistaken for the earlier one.
    pub fn issue_render_view(&mut self, history: &History) -> Result<RenderView, ProjectionError> {
        let items = self.render(history)?;
        // The id is checked before anything is built from it: an exhausted cursor must
        // refuse the projection, not publish one under the last id and then wrap.
        let Some(next_view) = self.state.next_view.checked_add(1) else {
            return Err(ProjectionError::Exhausted);
        };
        let id = ViewId(self.state.next_view);
        let epoch = self.state.epoch;
        let mut slots: Vec<RenderSlot> = Vec::with_capacity(items.len());
        for item in items {
            slots.push(match item {
                Rendered::Message { msg, seq, content } => RenderSlot::Message {
                    msg: MsgRef { store: self.store, incarnation: self.incarnation, epoch, view: id, id: msg, seq, content },
                },
                Rendered::Summary { block, summary, covers, .. } => {
                    let anchor = covers.first().copied().unwrap_or(MsgId(0));
                    let r = self.block_ref(block).ok_or(ProjectionError::DanglingCover { msg: anchor, block })?;
                    RenderSlot::Summary { block: r, summary, covers }
                }
            });
        }
        let view = RenderView {
            id,
            store: self.store,
            incarnation: self.incarnation,
            epoch,
            // The revision the slots were just rendered from, not the revision the
            // kernel last accepted: an appended history renders correctly and the
            // view must describe itself accurately, or a caller holding the newest
            // history would be told its own view is stale.
            history_rev: history.rev(),
            slots,
        };
        self.state.next_view = next_view;
        self.state.rendered.insert(id, view.clone());
        self.retain_recent_views();
        Ok(view)
    }

    pub fn render_view(&self, id: ViewId) -> Option<&RenderView> {
        self.state.rendered.get(&id)
    }

    /// Exact validation of a reference. The checks run in the order a capability
    /// must fail in: namespace, host lifetime, history generation, presenting view,
    /// then the identity/content/order triple against the authoritative history.
    /// Fencing on the first two is what stops a capability from a discarded host
    /// lifetime from being replayed into a restored one.
    pub fn validate_ref(&self, history: &History, r: &MsgRef) -> Result<(), RefError> {
        self.validate_ref_with(history, r, &Presented::default())
    }

    /// The same check, with a prepared candidate's witness as the last resort.
    ///
    /// A host that cites a reference now has only the retained tables; a candidate
    /// being accepted may cite a view the budget evicted after it was prepared, and
    /// the witness stands for exactly the pairs the kernel verified then.
    fn validate_ref_with(
        &self,
        history: &History,
        r: &MsgRef,
        presented: &Presented,
    ) -> Result<(), RefError> {
        self.check_scope(r.store, r.incarnation)?;
        if r.epoch != history.epoch() {
            return Err(RefError::WrongEpoch { expected: history.epoch(), found: r.epoch });
        }
        self.check_presentation_with(r, presented)?;
        self.check_history_identity(history, r)
    }

    /// The view that presented the message must still present it the same way. A
    /// rendered projection is a view too: a host cites what the model saw, including
    /// a message that was folded later, so the capability must survive the fold for
    /// as long as the projection is retained.
    fn check_presentation_with(&self, r: &MsgRef, presented: &Presented) -> Result<(), RefError> {
        if let Some(view) = self.state.views.get(&r.view) {
            return check_view_item(view, r);
        }
        match self.state.rendered.get(&r.view) {
            Some(view) => check_render_slot(view, r),
            // The view was evicted after this candidate was prepared, and the
            // witness records that it presented exactly this message.
            None if presented.covers(r) => Ok(()),
            None => Err(RefError::UnknownView(r.view)),
        }
    }

    /// The authoritative history still holds this identity at this order and text.
    fn check_history_identity(&self, history: &History, r: &MsgRef) -> Result<(), RefError> {
        let msg = history.get(r.id).ok_or(RefError::UnknownIdentity(r.id))?;
        if msg.content != r.content {
            return Err(RefError::ContentChanged(r.id));
        }
        if msg.seq != r.seq {
            return Err(RefError::OrderChanged { id: r.id, expected: r.seq, found: msg.seq });
        }
        Ok(())
    }

    fn check_scope(&self, store: StoreId, incarnation: Incarnation) -> Result<(), RefError> {
        if store != self.store {
            return Err(RefError::WrongStore { expected: self.store, found: store });
        }
        if incarnation != self.incarnation {
            return Err(RefError::WrongIncarnation { expected: self.incarnation, found: incarnation });
        }
        Ok(())
    }

    /// Validate a block capability and return the block it names. Retired blocks
    /// are refused: their id is burned so a reference issued against the old
    /// projection cannot address whatever took its place.
    pub fn validate_block_ref(&self, r: &BlockRef) -> Result<BlockId, RefError> {
        self.check_scope(r.store, r.incarnation)?;
        if r.epoch != self.state.epoch {
            return Err(RefError::WrongEpoch { expected: self.state.epoch, found: r.epoch });
        }
        let block = match self.state.blocks.get(&r.block) {
            Some(b) if b.epoch == r.epoch => b,
            Some(_) => return Err(RefError::WrongEpoch { expected: self.state.epoch, found: r.epoch }),
            None => return Err(RefError::UnknownBlock(r.block)),
        };
        if !block.is_active() {
            return Err(RefError::RetiredBlock(r.block));
        }
        let found = self.block_anchor(r.block).ok_or(RefError::UnknownBlock(r.block))?;
        if found != r.anchor {
            return Err(RefError::AnchorMoved { block: r.block, expected: r.anchor, found });
        }
        if block.refolds != r.summary_version {
            return Err(RefError::SummarySuperseded {
                block: r.block,
                expected: r.summary_version,
                found: block.refolds,
            });
        }
        Ok(r.block)
    }

    /// A capability over one active block, or `None` when it cannot be addressed.
    pub fn block_ref(&self, id: BlockId) -> Option<BlockRef> {
        let block = self.state.blocks.get(&id)?;
        if !block.is_active() {
            return None;
        }
        Some(BlockRef {
            store: self.store,
            incarnation: self.incarnation,
            epoch: block.epoch,
            block: id,
            anchor: self.block_anchor(id)?,
            summary_version: block.refolds,
        })
    }

    /// Prepare against the current `(epoch, history_rev, kernel_rev)` and fully
    /// validate the candidate. Nothing is allocated or mutated.
    pub fn prepare(&self, history: &History, def: ProposalDef) -> Result<Prepared, Fault> {
        self.check_binding(history).map_err(Fault::Bind)?;
        // Preparation validates against live views, so it needs no witness; it then
        // records the ones it validated, because acceptance may run after the budget
        // has evicted them.
        let live = Presented::default();
        let plan = self.resolve(history, def.base_view, &def.ops, &def.dispositions, &live)?;
        let presented = Presented::of(def.base_view, &def.ops);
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
            presented,
            blocks: plan.blocks,
            actions: plan.actions,
        })
    }

    /// Accept or reject atomically. Rejections leave `state` untouched; a repeat
    /// of an accepted proposal returns its receipt instead of applying again.
    pub fn accept(&mut self, history: &History, prepared: &Prepared) -> Result<AcceptOutcome, Fault> {
        let p = &prepared.proposal;
        if let Some(outcome) = self.check_fences(history, p)? {
            return Ok(outcome);
        }
        self.check_binding(history).map_err(Fault::Bind)?;
        // Acceptance owns the completeness of the accounting it will write. Doing
        // this before `resolve` and before any mutation means a candidate that
        // forgets a bound message, names a foreign one or names it twice is rejected
        // by the transaction itself and never reaches state. Coverage the kernel
        // redistributes is authored by the plan, so a proposal need not restate it.
        let redistribute = self.redistribute(&prepared.blocks, &Self::splits(&prepared.actions))?;
        self.check_dispositions(history, &p.dispositions, &redistribute)?;
        // Revalidate the candidate against the history as it is *now*.
        let plan = self.resolve(history, p.base_view, &p.ops, &p.dispositions, &prepared.presented)?;
        if plan.blocks != prepared.blocks || plan.actions != prepared.actions {
            return Err(Fault::Defect(Defect::PlanDrift));
        }
        let ids = self.allocate(&plan)?;
        // Build the accounting the commit will record *before* touching state, so a
        // rejection here cannot leave a half-applied commit behind.
        let accounting = self.account_commit(&plan, &ids);
        // A commit that moves no revision is a no-op only if it also *says* nothing
        // new. Restating the current dispositions, or restating different ones (an
        // explicit retain that withdraws a cover), is a real change and must be
        // durable: otherwise a host could not withdraw a summary at all.
        let adds_exclusion = p.ops.iter().any(|op| matches!(op, Op::Exclude { message } if !self.state.excluded.contains(&message.id)));
        if plan.blocks.is_empty() && plan.actions.is_empty() && !adds_exclusion && self.accounting_unchanged(&accounting) {
            return Ok(AcceptOutcome::NoOp);
        }
        // Publish onto a state the validity check has not seen yet, then prove the
        // result is a state recovery and rendering would both accept. A projection
        // the renderer refuses must not become a commit, so a failed check restores
        // the pre-commit state rather than leaving a half-applied one behind. The
        // check runs in release builds too: `debug_assert!` would let exactly the
        // state this is guarding against reach a durable record.
        let before = self.state.clone();
        if let Err(error) = self.publish(history, &plan, &ids, accounting, p) {
            self.state = before;
            return Err(error);
        }
        if let Err(error) = self.state.check_recoverable() {
            self.state = before;
            return Err(error);
        }
        Ok(AcceptOutcome::Committed {
            proposal: p.id,
            kernel_rev: self.state.kernel_rev,
            commit_rev: self.state.commit_rev,
            blocks: ids,
        })
    }

    /// Fences a proposal must clear before it may touch anything: epoch, then the
    /// token it presents, then the revisions it was prepared against. Epoch comes
    /// first because a proposal from an older history generation is invalid
    /// regardless of whether its token was once committed; historical receipts stay
    /// readable through `Kernel::receipt`, which never authorises acceptance.
    fn check_fences(&self, history: &History, p: &Proposal) -> Result<Option<AcceptOutcome>, Fault> {
        if p.epoch != history.epoch() {
            return Err(Fault::EpochMismatch { expected: p.epoch, found: history.epoch() });
        }
        if let Some(applied) = self.state.applied.get(&p.id) {
            if applied.proposal == *p {
                return Ok(Some(AcceptOutcome::Duplicate { commit_rev: applied.commit_rev }));
            }
            return Err(Fault::TokenReused(p.id));
        }
        if p.kernel_rev != self.state.kernel_rev {
            return Err(Fault::StaleKernel { expected: p.kernel_rev, found: self.state.kernel_rev });
        }
        if p.history_rev != history.rev() {
            return Err(Fault::StaleHistory { expected: p.history_rev, found: history.rev() });
        }
        Ok(None)
    }

    /// Ids for the blocks this commit creates, allocated contiguously from the
    /// cursor only once the whole plan has been accepted, so a refused commit burns
    /// no ids. A plan that would run past the last representable id is refused:
    /// wrapping there would file new blocks under ids the state already answers to.
    fn allocate(&self, plan: &Plan) -> Result<Vec<BlockId>, Fault> {
        let next = self.state.next_block;
        let needed = plan.blocks.len() as u64;
        let Some(after) = next.checked_add(needed) else {
            return Err(Fault::Defect(Defect::BlockIdExhausted { cursor: next, count: needed }));
        };
        debug_assert!(after > next || needed == 0);
        Ok((0..needed).map(|i| BlockId(next + i)).collect())
    }

    /// Write the accepted commit. Transitions run before inserts, so a consumed
    /// child is retired before its parent exists.
    ///
    /// The two revision counters advance through `KernelRev::next` and
    /// `CommitRev::next`, which panic (`identifier space exhausted`) at the end of
    /// the space instead of wrapping: a wrapped revision would name a commit the
    /// state has already answered to, so exhaustion fails closed rather than
    /// reissuing a name. The panic lands after the transitions and the inserts, so
    /// a caller that catches it holds a partially written kernel; the crate never
    /// catches it, and no `accept` returns `Ok` for a commit whose revisions did
    /// not both advance. Reaching the end takes 2^64 commits.
    fn publish(&mut self, history: &History, plan: &Plan, ids: &[BlockId], accounting: BTreeMap<MsgId, Accounted>, p: &Proposal) -> Result<(), Fault> {
        self.apply_actions(&plan.actions, ids)?;
        self.insert_blocks(&plan.blocks, ids);
        self.state.kernel_rev = self.state.kernel_rev.next();
        self.state.commit_rev = self.state.commit_rev.next();
        self.state.history_rev = history.rev();
        self.state.binding = Binding::of(history);
        self.state.store = self.store;
        self.state.incarnation = self.incarnation;
        // Record the accepted disposition of every bound message, so the current
        // projection is explicit state rather than something a reader has to infer
        // from the proposal history.
        self.state.accounting = accounting;
        for op in &p.ops {
            if let Op::Exclude { message } = op {
                self.state.excluded.insert(message.id);
            }
        }
        self.state.applied.insert(p.id, Applied { commit_rev: self.state.commit_rev, proposal: p.clone() });
        Ok(())
    }

    fn apply_actions(&mut self, actions: &[BlockAction], ids: &[BlockId]) -> Result<(), Fault> {
        for action in actions {
            self.apply_action(action, ids)?;
        }
        Ok(())
    }

    /// One transition. `validate_block_ref` is what keeps a missing block out of a
    /// plan built by `prepare`/`resolve`: it refuses anything the state does not
    /// hold, so a plan that reaches here names blocks that exist. The `None` arm
    /// exists so a future gap in that validation fails the commit instead of
    /// dropping the transition; `accept` rolls the state back on that error.
    fn apply_action(&mut self, action: &BlockAction, ids: &[BlockId]) -> Result<(), Fault> {
        match action {
            BlockAction::Restore(block) => {
                let b = self.state.blocks.get_mut(block).ok_or(Fault::Defect(Defect::PlanDrift))?;
                b.restored = true;
            }
            BlockAction::Unfold(block) => {
                let b = self.state.blocks.get_mut(block).ok_or(Fault::Defect(Defect::PlanDrift))?;
                b.status = BlockStatus::Retired(Retirement::Unfolded);
                b.restored = false;
            }
            BlockAction::Refold { block, summary, tier } => {
                let b = self.state.blocks.get_mut(block).ok_or(Fault::Defect(Defect::PlanDrift))?;
                b.summary = summary.clone();
                if let Some(t) = tier {
                    b.tier = *t;
                }
                b.restored = false;
                b.refolds += 1;
            }
            BlockAction::Retire { block, by } => {
                let b = self.state.blocks.get_mut(block).ok_or(Fault::Defect(Defect::PlanDrift))?;
                b.status = BlockStatus::Retired(Retirement::Consumed(ids[*by]));
                b.restored = false;
            }
            BlockAction::Decompose { block, into } => {
                let parts: Vec<BlockId> = into.iter().map(|index| ids[*index]).collect();
                let b = self.state.blocks.get_mut(block).ok_or(Fault::Defect(Defect::PlanDrift))?;
                b.status = BlockStatus::Retired(Retirement::Decomposed { into: parts });
                b.restored = false;
            }
        }
        Ok(())
    }

    fn insert_blocks(&mut self, pending: &[PendingBlock], ids: &[BlockId]) {
        for (b, id) in pending.iter().zip(ids.iter()) {
            self.state.next_block += 1;
            self.state.blocks.insert(*id, new_block(*id, b));
        }
    }

    /// Every bound message has exactly one disposition, and no disposition names a
    /// message outside the binding. Declared as a set condition so it can run
    /// before block ids exist, and therefore before `resolve` allocates anything.
    fn check_dispositions(
        &self,
        history: &History,
        dispositions: &[Disposition],
        redistribute: &BTreeMap<MsgId, usize>,
    ) -> Result<(), Fault> {
        let bound: BTreeSet<MsgId> = history.items().iter().map(|m| m.id).collect();
        let mut seen: BTreeSet<MsgId> = BTreeSet::new();
        for d in dispositions {
            check_one_disposition(d, &bound, &mut seen)?;
        }
        for m in history.items() {
            if !seen.contains(&m.id) && !redistribute.contains_key(&m.id) {
                return Err(Fault::Commit(CommitError::UnaccountedSource(m.id)));
            }
        }
        Ok(())
    }

    /// Whether `next` says the same thing as the accepted accounting.
    ///
    /// Exact equality is the whole answer when both maps describe the same
    /// statement, and it is the only answer once anything has been committed: an
    /// accepted commit is what makes accounting explicit, so a later map that
    /// differs from it says something new even when it looks like the pristine
    /// default.
    ///
    /// The remaining clause is about pristine state only — no commit yet, no block,
    /// nothing accounted — where the projection already shows every message
    /// verbatim, so an all-retain restatement is the same statement. Without it the
    /// first thing a host does after booting would be a commit that records what was
    /// already true. With it applied to emptiness alone, the same coincidence after
    /// `reconcile` would mean the opposite: a rewrite that invalidates every block
    /// drops their coverage and empties the accounting while `commit_rev` has
    /// advanced, so the projection is a declared gap that only an explicit
    /// re-projection closes. Calling that restatement a no-op would swallow the
    /// repair itself — nothing written, no view issued, nothing rendered — which is
    /// why the clause is gated on pristine state and never on emptiness alone.
    fn accounting_unchanged(&self, next: &BTreeMap<MsgId, Accounted>) -> bool {
        if *next == self.state.accounting {
            return true;
        }
        self.state.commit_rev == CommitRev(0)
            && self.state.blocks.is_empty()
            && self.state.accounting.is_empty()
            && next.values().all(|a| a.retain && a.cover.is_none() && a.omit.is_none())
    }

    /// Turn validated dispositions into the accounting the commit records. The
    /// previous accounting is the base, not a blank slate: a carried disposition
    /// keeps the accepted coverage, and coverage of a block this commit retires is
    /// redirected to the surviving parent or dropped together with the block.
    fn account_commit(&self, plan: &Plan, ids: &[BlockId]) -> BTreeMap<MsgId, Accounted> {
        let fate = retired_targets(&plan.actions);
        let mut accounting: BTreeMap<MsgId, Accounted> = BTreeMap::new();
        // Redistribution is the default the kernel authors itself, so it is written
        // first and any explicit disposition for the same message overwrites it.
        // The default relocates the accounting the accepted state already holds; it
        // is not a decision about the message, so it must not clear a retain the
        // caller pinned — a split that does not name a pinned message keeps the pin.
        for (msg, index) in &plan.redistribute {
            let accepted = self.accepted(*msg);
            accounting.insert(
                *msg,
                Accounted { retain: accepted.retain, cover: Some(ids[*index]), omit: None },
            );
        }
        for d in &plan.dispositions {
            accounting.insert(d.msg, self.account_entry(d, ids, &fate, &plan.redistribute));
        }
        accounting
    }

    /// The disposition this commit records for one message: what is accepted when
    /// carried, otherwise what the disposition says, with any cover that named a
    /// block this commit retires redirected to the parent, to the part the
    /// redistribution assigned, or dropped with the block.
    fn account_entry(
        &self,
        d: &Disposition,
        ids: &[BlockId],
        fate: &BTreeMap<BlockId, Fate>,
        redistribute: &BTreeMap<MsgId, usize>,
    ) -> Accounted {
        let mut entry = if d.carry {
            self.accepted(d.msg)
        } else {
            Accounted { retain: d.retain, cover: d.cover.and_then(|index| ids.get(index).copied()), omit: d.omit }
        };
        debug_assert!(d.cover.is_none() || entry.cover.is_some(), "cover index out of range survived validation");
        if let Some(cover) = entry.cover {
            match fate.get(&cover) {
                Some(Fate::Parent(by)) => entry.cover = Some(ids[*by]),
                Some(Fate::Split) => {
                    entry.cover = redistribute.get(&d.msg).map(|index| ids[*index]);
                    if entry.cover.is_none() {
                        withdraw(&mut entry);
                    }
                }
                Some(Fate::Dropped) => {
                    entry.cover = None;
                    withdraw(&mut entry);
                }
                None => {}
            }
        }
        entry
    }

    /// What is accepted for this message now. Nothing accepted means retained,
    /// which is what a pristine projection does anyway.
    pub(crate) fn accepted(&self, msg: MsgId) -> Accounted {
        self.state.accounting.get(&msg).copied().unwrap_or(Accounted { retain: true, cover: None, omit: None })
    }

    /// Explicit rewrite reconciliation. A block survives only if every source
    /// still has the same identity, content, order token *and* group structure,
    /// and no block it copies, consumes or was replaced by was invalidated.
    /// Otherwise the block is invalidated: retired in place as a tombstone, not
    /// deleted, so a name that points at it stays resolvable. Invalidity is
    /// durable — a tombstone is never revived, and a second pass reports it as
    /// already invalidated rather than as newly so.
    ///
    /// Its bookkeeping advances `KernelRev` and `CommitRev` through `next`, which
    /// panics (`identifier space exhausted`) at the end of the space instead of
    /// wrapping; the panic lands after the reconciled state has been written.
    pub fn reconcile(&mut self, history: &History) -> Reconciliation {
        let from = self.state.epoch;
        if history.epoch() <= from {
            return Reconciliation::Rejected(ReconcileReject::NotARewrite {
                kernel_epoch: from,
                history_epoch: history.epoch(),
            });
        }

        // Tombstones from earlier passes are already invalid. They stay invalid
        // without being re-examined, and they are what makes a later pass close
        // over copy and consumption edges that outlive the rewrite that caused them.
        let tombstones: BTreeSet<BlockId> =
            self.state.blocks.iter().filter(|(_, b)| b.is_invalidated()).map(|(id, _)| *id).collect();
        let mut invalidated: BTreeSet<BlockId> = tombstones.clone();
        loop {
            let mut changed = false;
            for (id, block) in &self.state.blocks {
                if invalidated.contains(id) {
                    continue;
                }
                if self.block_invalidated(block, history, &invalidated) {
                    invalidated.insert(*id);
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }

        let kept: Vec<BlockId> =
            self.state.blocks.keys().copied().filter(|id| !invalidated.contains(id)).collect();
        for id in &kept {
            if let Some(b) = self.state.blocks.get_mut(id) {
                b.epoch = history.epoch();
            }
        }
        // Invalidation retires, it does not delete. The tombstone keeps its identity,
        // its provenance and the epoch it was written in, and that epoch is what makes
        // it unaddressable: no reference in the new epoch can name it, and
        // `ForeignDependency` refuses a copy that reaches for it.
        for id in invalidated.difference(&tombstones) {
            if let Some(b) = self.state.blocks.get_mut(id) {
                b.status = BlockStatus::Retired(Retirement::Invalidated);
                b.restored = false;
            }
        }
        self.state.views.clear();
        self.state.rendered.clear();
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
                if invalidated.contains(&block) || !self.state.blocks.contains_key(&block) {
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
            invalidated: invalidated.difference(&tombstones).copied().collect(),
            commit_rev: self.state.commit_rev,
        }
    }

    fn block_invalidated(&self, block: &Block, history: &History, invalidated: &BTreeSet<BlockId>) -> bool {
        // Consumption is an edge with two ends. A block drops when a child it
        // consumed drops, and equally when the parent that consumed *it* drops: a
        // retired child names its consumer, and that name must not outlive the
        // block. Checking only downward would keep a retired child pointing at a
        // parent this same pass invalidated, which `validate_provenance` refuses.
        if let BlockStatus::Retired(Retirement::Consumed(parent)) = &block.status {
            if invalidated.contains(parent) || !self.state.blocks.contains_key(parent) {
                return true;
            }
        }
        // A decomposition is the same two-ended edge as consumption: the retired block
        // names the parts that replaced it, and that name must not outlive them.
        if let BlockStatus::Retired(Retirement::Decomposed { into }) = &block.status {
            if into.iter().any(|part| invalidated.contains(part) || !self.state.blocks.contains_key(part)) {
                return true;
            }
        }
        if block.children.iter().any(|c| invalidated.contains(c) || !self.state.blocks.contains_key(c)) {
            return true;
        }
        // Copying declares provenance, so a copy is invalidated with what it copied:
        // keeping it would leave a block whose material is no longer valid in this
        // epoch.
        if block.copied.iter().any(|c| invalidated.contains(c) || !self.state.blocks.contains_key(c)) {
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
        presented: &Presented,
    ) -> Result<Plan, Fault> {
        self.check_base_view(base, history, presented)?;
        for (oi, op) in ops.iter().enumerate() {
            if let Op::Exclude { message } = op {
                self.validate_ref_with(history, message, presented)
                    .map_err(|err| Fault::Ref { op: oi, index: 0, err })?;
            }
        }
        // Blocks this proposal retires, mapped to the index of the block that
        // consumes them. Built before accounting so coverage can be redirected.
        let mut consumed: BTreeMap<BlockId, usize> = BTreeMap::new();
        // Blocks this proposal otherwise transitions. A block may carry at most one
        // instruction per commit, and none at all if it is being consumed.
        let mut touched: BTreeSet<BlockId> = BTreeSet::new();
        let mut blocks: Vec<PendingBlock> = Vec::new();
        let mut actions: Vec<BlockAction> = Vec::new();
        // Replaced blocks with the block indices their parts were given, in order.
        let mut splits: Vec<(BlockId, Vec<usize>)> = Vec::new();
        for (oi, op) in ops.iter().enumerate() {
            match op {
                Op::Fold { sources, children, summary, tier } => {
                    let index = blocks.len();
                    blocks.push(self.resolve_fold(
                        history,
                        oi,
                        index,
                        sources,
                        children,
                        None,
                        summary,
                        *tier,
                        &mut consumed,
                        presented,
                    )?);
                }
                Op::FoldRange { range, children, summary, tier } => {
                    let index = blocks.len();
                    blocks.push(self.expand_range(
                        history,
                        oi,
                        index,
                        range,
                        children,
                        summary,
                        *tier,
                        dispositions,
                        &mut consumed,
                        presented,
                    )?);
                }
                Op::Decompose { block, parts } => {
                    let target =
                        self.validate_block_ref(block).map_err(|err| Fault::Ref { op: oi, index: 0, err })?;
                    if !touched.insert(target) {
                        return Err(Fault::Defect(Defect::ConflictingBlockOps(target)));
                    }
                    let mut copied: BTreeSet<BlockId> = BTreeSet::new();
                    let mut into: Vec<usize> = Vec::with_capacity(parts.len());
                    for (pi, part) in parts.iter().enumerate() {
                        if let Some(source) = part.copy_of {
                            if !copied.insert(source) {
                                return Err(Fault::Defect(Defect::DuplicateCopy { op: oi, block: source }));
                            }
                        }
                        let index = blocks.len();
                        blocks.push(self.resolve_part(
                            history,
                            oi,
                            pi,
                            index,
                            target,
                            part,
                            &mut consumed,
                            presented,
                        )?);
                        into.push(index);
                    }
                    // An empty frontier replaces the block with nothing, which is what
                    // unfolding does: same retirement, same accounting, same projection.
                    if into.is_empty() {
                        actions.push(BlockAction::Unfold(target));
                    } else {
                        splits.push((target, into.clone()));
                        actions.push(BlockAction::Decompose { block: target, into });
                    }
                }
                Op::Restore { block } => actions.push(self.resolve_restore(oi, block, &mut touched)?),
                Op::Unfold { block } => actions.push(self.resolve_unfold(oi, block, &mut touched)?),
                Op::Refold { block, summary, tier } => {
                    actions.push(self.resolve_refold(history, oi, block, summary, *tier, &mut touched)?)
                }
                Op::Exclude { .. } => {}
            }
        }
        for child in consumed.keys() {
            if touched.contains(child) {
                return Err(Fault::Defect(Defect::ConflictingBlockOps(*child)));
            }
        }
        // Consumption is a transition like any other, so it is part of the plan the
        // commit compares and applies; a range or list that names a child without
        // retiring it would leave the child live and render its summary twice.
        for (child, parent) in &consumed {
            actions.push(BlockAction::Retire { block: *child, by: *parent });
        }
        let redistribute = self.redistribute(&blocks, &splits)?;
        self.check_accounting(history, &blocks, &consumed, dispositions, &redistribute, &splits)
            .map_err(Fault::Defect)?;
        Ok(Plan { blocks, actions, dispositions: dispositions.to_vec(), redistribute })
    }

    /// The replaced blocks and the block indices of their parts, read back off a plan
    /// so a commit can derive the same redistribution it validated.
    fn splits(actions: &[BlockAction]) -> Vec<(BlockId, Vec<usize>)> {
        actions
            .iter()
            .filter_map(|action| match action {
                BlockAction::Decompose { block, into } => Some((*block, into.clone())),
                _ => None,
            })
            .collect()
    }

    /// Coverage the kernel hands to the frontier on its own authority: every message
    /// the replaced block currently covers, split among the parts by provenance
    /// intersection. Only the intersection is redistributed, so coverage the parts do
    /// not carry stays where the dispositions put it. Intersections must be disjoint:
    /// provenances may overlap freely, but no message may be handed to two parts.
    fn redistribute(
        &self,
        pending: &[PendingBlock],
        splits: &[(BlockId, Vec<usize>)],
    ) -> Result<BTreeMap<MsgId, usize>, Fault> {
        let mut default: BTreeMap<MsgId, usize> = BTreeMap::new();
        for (target, into) in splits {
            let current: BTreeSet<MsgId> = self
                .state
                .accounting
                .iter()
                .filter(|(_, accounted)| accounted.cover == Some(*target))
                .map(|(msg, _)| *msg)
                .collect();
            for index in into {
                // `pending` and the actions that index it come back from the caller,
                // so an index that the prepared plan never had is plan drift, not an
                // index to follow. Refuse it here, before anything is dereferenced.
                let Some(part) = pending.get(*index) else {
                    return Err(Fault::Defect(Defect::PlanDrift));
                };
                let coverage = self.pending_coverage(part);
                for msg in current.intersection(&coverage) {
                    if let Some(first) = default.insert(*msg, *index) {
                        return Err(Fault::Defect(Defect::FrontierOverlap { msg: *msg, first, second: *index }));
                    }
                }
            }
        }
        Ok(default)
    }

    /// One frontier part. A copying part inherits its target's provenance and consumes
    /// nothing, so the same frontier member can stand in for several generations
    /// without its children being retired twice. A folding part behaves exactly like
    /// `Op::Fold`.
    #[allow(clippy::too_many_arguments)]
    fn resolve_part(
        &self,
        history: &History,
        oi: usize,
        pi: usize,
        index: usize,
        target: BlockId,
        part: &FrontierPart,
        consumed: &mut BTreeMap<BlockId, usize>,
        presented: &Presented,
    ) -> Result<PendingBlock, Fault> {
        let source = match part.copy_of {
            Some(source) => source,
            None => {
                return self.resolve_fold(
                    history,
                    oi,
                    index,
                    &part.sources,
                    &part.children,
                    Some(target),
                    &part.summary,
                    part.tier,
                    consumed,
                    presented,
                )
            }
        };
        if !part.sources.is_empty() || !part.children.is_empty() {
            return Err(Fault::Defect(Defect::CopyWithSources { op: oi, part: pi }));
        }
        if source == target {
            return Err(Fault::Defect(Defect::SelfCopy { op: oi, block: target, part: pi }));
        }
        // A copy declares provenance; it does not consume, claim or revive its source.
        // The ordinary frontier member has already been consumed by the rollup being
        // decomposed, so a retired source is the normal case, not an error. What the
        // copy must not do is reach outside the frontier it is splitting, and that is
        // checked next.
        let copied = match self.state.blocks.get(&source) {
            Some(b) if b.epoch != self.state.epoch => {
                return Err(Fault::Defect(Defect::ForeignDependency { op: oi, dependency: source, epoch: b.epoch }))
            }
            Some(_) => source,
            None => return Err(Fault::Defect(Defect::MissingDependency { op: oi, missing: source })),
        };
        if !self.frontier_contains(target, copied) {
            return Err(Fault::Defect(Defect::CopyOutsideFrontier { op: oi, block: copied, part: pi }));
        }
        let copied_tier = self.state.blocks.get(&copied).map(|b| b.tier).unwrap_or(0);
        if part.tier < copied_tier {
            return Err(Fault::Defect(Defect::TierBelowChild {
                op: oi,
                child: copied,
                tier: part.tier,
                child_tier: copied_tier,
            }));
        }
        // A copy stands for the block it copies, so it reuses that block's summary
        // rather than re-summarising its material. Allowing a different text would let
        // the copy and its provenance drift apart while both stayed committed.
        let copied_summary = self.state.blocks.get(&copied).map(|b| b.summary.clone()).unwrap_or_default();
        if part.summary != copied_summary {
            return Err(Fault::Defect(Defect::CopySummaryDiffers { op: oi, part: pi, block: copied }));
        }
        Ok(PendingBlock {
            epoch: history.epoch(),
            tier: part.tier,
            summary: part.summary.clone(),
            sources: Vec::new(),
            children: Vec::new(),
            copied: vec![copied],
        })
    }

    /// Whether `member` is part of `root`'s declared frontier: root itself, or a block
    /// reachable from it through the consumption and copy edges the projection
    /// already honours. Successive decompositions stack these edges, so the test is
    /// the transitive closure rather than one generation.
    fn frontier_contains(&self, root: BlockId, member: BlockId) -> bool {
        let mut seen: BTreeSet<BlockId> = BTreeSet::new();
        let mut stack: Vec<BlockId> = vec![root];
        while let Some(id) = stack.pop() {
            if !seen.insert(id) {
                continue;
            }
            if id == member {
                return true;
            }
            if let Some(block) = self.state.blocks.get(&id) {
                stack.extend(block.children.iter().copied());
                stack.extend(block.copied.iter().copied());
            }
        }
        false
    }

    /// The view the proposal was prepared against must exist and belong to the
    /// history generation it is being committed into.
    fn check_base_view(&self, base: ViewId, history: &History, presented: &Presented) -> Result<(), Fault> {
        let view = match self.state.views.get(&base) {
            Some(v) => v,
            // The base view was evicted after the candidate was prepared against it.
            // The fence already proved the generation did not move, so the candidate
            // is still prepared against the same epoch it was validated in.
            None if presented.base == Some(base) => return Ok(()),
            None => return Err(Fault::Defect(Defect::UnknownBaseView(base))),
        };
        if view.epoch != history.epoch() {
            return Err(Fault::Defect(Defect::BaseViewEpoch { view: view.epoch, history: history.epoch() }));
        }
        Ok(())
    }

    fn resolve_restore(&self, oi: usize, r: &BlockRef, touched: &mut BTreeSet<BlockId>) -> Result<BlockAction, Fault> {
        let block = self.validate_block_ref(r).map_err(|err| Fault::Ref { op: oi, index: 0, err })?;
        if !touched.insert(block) {
            return Err(Fault::Defect(Defect::ConflictingBlockOps(block)));
        }
        if self.state.blocks[&block].restored {
            return Err(Fault::Ref { op: oi, index: 0, err: RefError::AlreadyRestored(block) });
        }
        Ok(BlockAction::Restore(block))
    }

    fn resolve_unfold(&self, oi: usize, r: &BlockRef, touched: &mut BTreeSet<BlockId>) -> Result<BlockAction, Fault> {
        let block = self.validate_block_ref(r).map_err(|err| Fault::Ref { op: oi, index: 0, err })?;
        if !touched.insert(block) {
            return Err(Fault::Defect(Defect::ConflictingBlockOps(block)));
        }
        Ok(BlockAction::Unfold(block))
    }

    /// Refolding is only meaningful once the host has declared the block restored
    /// inline: the kernel refuses unless that block's `restored` flag is set, and
    /// the flag records the host's own `Op::Restore` — the kernel does not observe
    /// that the text reached a model, so the flag is an assertion, not exposure
    /// evidence. The block reference itself is checked for scope, epoch, anchor and
    /// history identity only; no presentation is required. Identity, sources and
    /// children are untouched, so nothing downstream of the block moves.
    fn resolve_refold(
        &self,
        history: &History,
        oi: usize,
        r: &BlockRef,
        summary: &str,
        tier: Option<u8>,
        touched: &mut BTreeSet<BlockId>,
    ) -> Result<BlockAction, Fault> {
        let block = self.validate_block_ref(r).map_err(|err| Fault::Ref { op: oi, index: 0, err })?;
        if !touched.insert(block) {
            return Err(Fault::Defect(Defect::ConflictingBlockOps(block)));
        }
        let current = &self.state.blocks[&block];
        if !current.restored {
            return Err(Fault::Ref { op: oi, index: 0, err: RefError::NotRestored(block) });
        }
        if current.refolds == u32::MAX {
            // The summary generation is exhausted. Wrapping it would re-validate every
            // reference that named a summary this block has already replaced.
            return Err(Fault::Defect(Defect::RefoldLimit { block }));
        }
        if let Some(t) = tier {
            // Non-descent against the block's own rung subsumes the children check:
            // `check_block_shape` guarantees the current tier is never below a child's,
            // so a re-declared tier that clears the block also clears every child.
            if t < current.tier {
                return Err(Fault::Defect(Defect::TierRegression { block, from: current.tier, to: t }));
            }
        }
        let sources = self.transitive_sources(block);
        let covered: Vec<&str> =
            self.state.binding.items.iter().filter(|m| sources.contains(&m.id)).map(|m| m.content.as_str()).collect();
        fold::check_summary(oi, summary, &covered.join("\n"))?;
        debug_assert!(history.epoch() == self.state.epoch);
        Ok(BlockAction::Refold { block, summary: summary.to_string(), tier })
    }

    /// One explicit-source fold: exact refs, ascending order, whole groups, and
    /// dependencies that resolve in this epoch.
    fn resolve_fold(
        &self,
        history: &History,
        oi: usize,
        index: usize,
        sources: &[MsgRef],
        children: &[BlockId],
        supersedes: Option<BlockId>,
        summary: &str,
        tier: u8,
        consumed: &mut BTreeMap<BlockId, usize>,
        presented: &Presented,
    ) -> Result<PendingBlock, Fault> {
        if sources.is_empty() && children.is_empty() {
            return Err(Fault::Defect(Defect::EmptySources { op: oi }));
        }
        let mut items: Vec<ViewItem> = Vec::with_capacity(sources.len());
        for (ri, r) in sources.iter().enumerate() {
            self.validate_ref_with(history, r, presented)
                .map_err(|err| Fault::Ref { op: oi, index: ri, err })?;
            let m = match history.get(r.id) {
                Some(m) => m,
                None => return Err(Fault::Ref { op: oi, index: ri, err: RefError::UnknownIdentity(r.id) }),
            };
            if items.last().map(|p: &ViewItem| p.seq >= m.seq).unwrap_or(false) {
                return Err(Fault::Defect(Defect::SourceOrder { op: oi }));
            }
            items.push(ViewItem::of(m));
        }
        self.check_children(oi, children, index, consumed)?;
        self.check_tier_above_children(oi, children, tier)?;
        self.check_group_complete(oi, &items, history)?;
        self.check_fold_sources(oi, &items, summary, children, supersedes)?;
        Ok(PendingBlock {
            epoch: history.epoch(),
            tier,
            summary: summary.to_string(),
            sources: items,
            children: children.to_vec(),
            copied: Vec::new(),
        })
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
    /// covered material, and the summary must be a summary. Blocks this op consumes
    /// are the exception: their span becomes part of this block's material.
    fn check_fold_sources(
        &self,
        oi: usize,
        items: &[ViewItem],
        summary: &str,
        children: &[BlockId],
        supersedes: Option<BlockId>,
    ) -> Result<(), Fault> {
        let ids: Vec<MsgId> = items.iter().map(|i| i.id).collect();
        self.check_overlap(oi, &ids[..], children, supersedes)?;
        // A child-only fold names no sources of its own: what it compresses is reached
        // through the children, so their material counts as covered here too. Checking
        // only the direct sources let a summary that is nothing but a child's text
        // copied through pass, which is the one thing this check exists to refuse.
        let mut covered: BTreeSet<MsgId> = ids.iter().copied().collect();
        for child in children {
            covered.extend(self.transitive_sources(*child));
        }
        let direct: BTreeSet<MsgId> = ids.iter().copied().collect();
        let joined: Vec<&str> = items
            .iter()
            .map(|i| i.content.as_str())
            .chain(
                self.state
                    .binding
                    .items
                    .iter()
                    .filter(|m| covered.contains(&m.id) && !direct.contains(&m.id))
                    .map(|m| m.content.as_str()),
            )
            .collect();
        fold::check_summary(oi, summary, &joined.join("\n"))?;
        Ok(())
    }

    /// Consumed blocks must be live in this epoch: provenance never crosses an
    /// epoch boundary implicitly, and a burned id can never be consumed again.
    fn check_children(
        &self,
        oi: usize,
        children: &[BlockId],
        parent: usize,
        consumed: &mut BTreeMap<BlockId, usize>,
    ) -> Result<(), Fault> {
        for c in children {
            match self.state.blocks.get(c) {
                Some(b) if b.is_active() => {}
                Some(b) if b.epoch != self.state.epoch => {
                    return Err(Fault::Defect(Defect::ForeignDependency { op: oi, dependency: *c, epoch: b.epoch }))
                }
                Some(_) => return Err(Fault::Defect(Defect::RetiredChild { op: oi, block: *c })),
                None => return Err(Fault::Defect(Defect::MissingDependency { op: oi, missing: *c })),
            }
            if consumed.insert(*c, parent).is_some() {
                return Err(Fault::Defect(Defect::DuplicateChild { op: oi, block: *c }));
            }
        }
        Ok(())
    }

    /// Tier is monotone along consumption (I5). The kernel's half of that invariant is
    /// non-descent: a parent may not be *shallower* than a child it consumes, because
    /// then "deeper" would mean "shallower" on one path. Strict ascent is the policy's
    /// job (`tiers::for_children`), because the scale is a naming decision and a caller
    /// may legitimately name a parent at the same rung as its child.
    fn check_tier_above_children(&self, oi: usize, children: &[BlockId], tier: u8) -> Result<(), Fault> {
        for c in children {
            let Some(child) = self.state.blocks.get(c) else {
                continue;
            };
            if tier < child.tier {
                return Err(Fault::Defect(Defect::TierBelowChild {
                    op: oi,
                    child: *c,
                    tier,
                    child_tier: child.tier,
                }));
            }
        }
        Ok(())
    }

    fn check_accounting(
        &self,
        history: &History,
        pending: &[PendingBlock],
        consumed: &BTreeMap<BlockId, usize>,
        dispositions: &[Disposition],
        redistribute: &BTreeMap<MsgId, usize>,
        splits: &[(BlockId, Vec<usize>)],
    ) -> Result<(), Defect> {
        let seen = index_dispositions(history, dispositions)?;
        let parts: BTreeSet<usize> = splits.iter().flat_map(|(_, into)| into.iter().copied()).collect();
        let coverage: Vec<BTreeSet<MsgId>> = pending.iter().map(|p| self.pending_coverage(p)).collect();
        let mut claimed: BTreeSet<usize> = BTreeSet::new();
        for m in history.items() {
            self.claim(
                m.id,
                seen.get(&m.id).copied(),
                redistribute.get(&m.id).copied(),
                &parts,
                &coverage,
                consumed,
                &mut claimed,
            )?;
        }
        // A block nothing covers is unreachable material: its creation would be a
        // commit that loses content, so it is refused before ids are allocated.
        for index in 0..pending.len() {
            if !claimed.contains(&index) {
                return Err(Defect::UncoveredBlock { index });
            }
        }
        Ok(())
    }

    /// Record which pending block this message's coverage belongs to. A message the
    /// kernel redistributes needs no disposition and is claimed by the part the
    /// intersection assigned it to. An explicit disposition may withdraw that
    /// coverage or change its retention, but it may not hand the message to a
    /// different block: the replaced block's coverage is redistributed, not
    /// re-invented. A carried disposition claims whatever its accepted cover names,
    /// unless this commit consumes or replaces that block, in which case the claim
    /// moves to the parent or to the redistributed part.
    fn claim(
        &self,
        msg: MsgId,
        d: Option<&Disposition>,
        default: Option<usize>,
        parts: &BTreeSet<usize>,
        coverage: &[BTreeSet<MsgId>],
        consumed: &BTreeMap<BlockId, usize>,
        claimed: &mut BTreeSet<usize>,
    ) -> Result<(), Defect> {
        let d = match d {
            Some(d) => d,
            None => match default {
                Some(index) => {
                    claimed.insert(index);
                    return Ok(());
                }
                None => return Err(Defect::Unaccounted(msg)),
            },
        };
        if d.carry {
            if let Some(index) = default {
                claimed.insert(index);
                return Ok(());
            }
            if let Some(cover) = self.state.accounting.get(&msg).and_then(|a| a.cover) {
                if let Some(parent) = consumed.get(&cover) {
                    claimed.insert(*parent);
                }
            }
            return Ok(());
        }
        let index = match d.cover {
            Some(index) => index,
            None => return Ok(()),
        };
        let set = match coverage.get(index) {
            Some(s) => s,
            None => return Err(Defect::CoverOutOfRange { msg, index }),
        };
        if let Some(expected) = default {
            if expected != index {
                return Err(Defect::FrontierCoverInvented { msg, index });
            }
        } else if parts.contains(&index) {
            // The replaced block did not cover this message, so no frontier part
            // inherits it: naming a part here would mint coverage the decomposition
            // never had. Retain it, omit it, or fold it explicitly instead.
            return Err(Defect::FrontierCoverInvented { msg, index });
        }
        if !set.contains(&msg) {
            return Err(Defect::CoverNotInSources { msg, index });
        }
        claimed.insert(index);
        Ok(())
    }

    fn pending_coverage(&self, p: &PendingBlock) -> BTreeSet<MsgId> {
        let mut set: BTreeSet<MsgId> = p.sources.iter().map(|s| s.id).collect();
        for c in &p.children {
            set.extend(self.transitive_sources(*c));
        }
        for c in &p.copied {
            set.extend(self.transitive_sources(*c));
        }
        set
    }

    pub fn transitive_sources(&self, id: BlockId) -> BTreeSet<MsgId> {
        self.state.transitive_sources(id)
    }

    /// The inclusive order-token span a block represents, transitively. `None`
    /// when the block represents nothing that is still bound.
    pub(crate) fn block_span(&self, id: BlockId) -> Option<(Seq, Seq)> {
        let sources = self.transitive_sources(id);
        let mut span: Option<(Seq, Seq)> = None;
        for m in &self.state.binding.items {
            if !sources.contains(&m.id) {
                continue;
            }
            span = Some(match span {
                None => (m.seq, m.seq),
                Some((lo, hi)) => {
                    (if m.seq.0 < lo.0 { m.seq } else { lo }, if m.seq.0 > hi.0 { m.seq } else { hi })
                }
            });
        }
        span
    }

    /// The order token a block's summary stands at: the first token of the
    /// material it represents, transitively.
    pub(crate) fn block_anchor(&self, id: BlockId) -> Option<Seq> {
        self.block_span(id).map(|(first, _)| first)
    }
}

impl State {
    /// Prove that all dependencies resolve and the block graph is acyclic.
    pub fn validate_provenance(&self) -> Result<(), Defect> {
        if !self.spent.contains(&self.incarnation) {
            return Err(Defect::LifetimeUnrecorded { incarnation: self.incarnation });
        }
        let declared: BTreeSet<MsgId> = self.applied.values().flat_map(|applied| &applied.proposal.ops).filter_map(|op| {
            match op {
                Op::Exclude { message } => Some(message.id),
                _ => None,
            }
        }).collect();
        if declared != self.excluded {
            return Err(Defect::ExclusionLedgerMismatch);
        }
        // A presentation is addressed by its map key, so a view filed under an id it
        // does not carry would answer a reference for one id with another view's
        // material. Nothing in the kernel writes such a pair; only a forged state can.
        for (key, view) in &self.views {
            if view.id != *key {
                return Err(Defect::PresentationKeyMismatch { key: *key, embedded: view.id });
            }
        }
        for (key, view) in &self.rendered {
            if view.id != *key {
                return Err(Defect::PresentationKeyMismatch { key: *key, embedded: view.id });
            }
        }
        for (id, b) in &self.blocks {
            check_block_shape(*id, b, &self.blocks)?;
            check_retirement_status(*id, b, &self.blocks)?;
        }
        // I3 read back from the record: a block is consumed by at most one parent, and a
        // child is never live. Both are facts about the recorded structure, not about the
        // proposal that wrote it, so recovery can decide them; acceptance cannot produce
        // either shape, and a record holding one proves damage. The second rule is stated
        // for retired parents only, because an active parent naming an active child is
        // `ConflictingBlockOps` and is reported there.
        let mut consumers: BTreeMap<BlockId, BlockId> = BTreeMap::new();
        for (id, b) in &self.blocks {
            for child in &b.children {
                if let Some(first) = consumers.insert(*child, *id) {
                    return Err(Defect::DoubleConsumption { block: *child, first, second: *id });
                }
                if !b.is_active() && self.blocks.get(child).map(|c| c.is_active()).unwrap_or(false) {
                    return Err(Defect::LiveChild { block: *child, parent: *id });
                }
            }
        }
        check_acyclic(&self.blocks)
    }

    /// Every structural check recovery performs on a state it reads back:
    /// provenance, then the projection invariants acceptance guarantees.
    ///
    /// Gaps are legal — a rewrite can invalidate coverage and demand fresh
    /// planning — but a dangling cover, a cover by a block that does not represent
    /// the message, a disposition outside the committed binding, or a contradictory
    /// entry is never legal, so a durable record holding one proves damage. What is
    /// checked is what the record still entails: block-local shape, one consumer per
    /// block, dependency closure and acyclicity, retirement ownership, the
    /// invalidation cascade along consumption, and the projection rules. This
    /// is not a replay of acceptance. Acceptance also proves things about the moment
    /// a block was allocated — that its children were active then, that a copy lay in
    /// its target's frontier, that a group was complete in the history that accepted
    /// it — and a later record need not carry them: those children have legitimately
    /// retired since, and a rewrite that moved a group has already invalidated the
    /// block it named. A state refused here is refused on recovery too, because both
    /// paths run this one function.
    pub fn check_recoverable(&self) -> Result<(), Fault> {
        if let Some(next) = self.binding.next_id {
            if let Some(message) = self.binding.items.iter().find(|m| m.id >= next) {
                return Err(Fault::Bind(BindError::IdentityUnspent(message.id)));
            }
        }
        self.validate_provenance().map_err(Fault::Defect)?;
        self.check_accounting_state().map_err(Fault::Projection)
    }

    /// Load-time check of the accepted projection: internal consistency *and* the
    /// same coverage predicate acceptance applies.
    fn check_accounting_state(&self) -> Result<(), ProjectionError> {
        let seq_of: BTreeMap<MsgId, Seq> = self.binding.items.iter().map(|m| (m.id, m.seq)).collect();
        // One walk per block, not one per covered message: a fold chain covering a
        // thousand messages used to rebuild every block's source set a thousand
        // times, which made rendering and recovery quadratic in the projection.
        let mut sources: BTreeMap<BlockId, BTreeSet<MsgId>> = BTreeMap::new();
        let mut taken: BTreeMap<Seq, BlockId> = BTreeMap::new();
        for (msg, accounted) in &self.accounting {
            let seq = match seq_of.get(msg) {
                Some(seq) => *seq,
                None => return Err(ProjectionError::UnboundAccounting { msg: *msg }),
            };
            Self::check_disposition(*msg, accounted)?;
            if accounted.retain && self.excluded.contains(msg) {
                return Err(ProjectionError::ExcludedMessage(*msg));
            }
            let block = match accounted.cover {
                Some(block) => block,
                None => continue,
            };
            self.check_cover(*msg, block, &mut sources)?;
            Self::claim_position(&mut taken, seq, block)?;
        }
        // A summary is emitted at the first message it covers, so two blocks claiming
        // one emission token would replace the same span twice. Rendering refuses that,
        // and a state the renderer refuses is not a state acceptance may record, so the
        // same rule belongs here.
        //
        // The claim is made per covered message, not once per block's first message,
        // because it mirrors `render_plan` exactly: a binding that gives two messages
        // one order token can put a *later* message of one block on another block's
        // slot, and the renderer refuses that while a first-slot-only comparison would
        // not. Narrowing this loop would accept states rendering rejects.
        //
        // Provenance order is *not* a position and must not be checked like one: two
        // blocks may legitimately begin at the same message — that is exactly what a
        // caller-directed frontier looks like once a former summary is split — and the
        // first token a block's material reaches is a fact about its provenance, not a
        // slot it occupies.
        let rendering: BTreeSet<BlockId> = taken.values().copied().collect();
        for block in rendering {
            let set = match sources.get(&block) {
                Some(set) => set,
                None => {
                    let set = self.transitive_sources(block);
                    sources.insert(block, set);
                    sources.get(&block).expect("just inserted")
                }
            };
            if let Some(msg) = set.intersection(&self.excluded).next() {
                return Err(ProjectionError::ExcludedProvenance { block, msg: *msg });
            }
        }
        // A block that no disposition covers any more is inert rather than
        // contradictory: an explicit retain withdraws coverage by design, and the
        // material is still accounted for verbatim. Losing *content* is impossible
        // here because every bound message carries its own disposition.
        Ok(())
    }

    /// Two blocks claiming one order token is a contradiction, not a tie-break:
    /// it would mean two summaries replace the same span.
    fn claim_position(
        taken: &mut BTreeMap<Seq, BlockId>,
        seq: Seq,
        block: BlockId,
    ) -> Result<(), ProjectionError> {
        match taken.insert(seq, block) {
            Some(previous) if previous != block => {
                Err(ProjectionError::DuplicateBlockPosition { first: previous, second: block })
            }
            _ => Ok(()),
        }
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
    fn check_cover(
        &self,
        msg: MsgId,
        block: BlockId,
        sources: &mut BTreeMap<BlockId, BTreeSet<MsgId>>,
    ) -> Result<(), ProjectionError> {
        match self.blocks.get(&block) {
            None => return Err(ProjectionError::DanglingCover { msg, block }),
            Some(b) if b.epoch != self.epoch => {
                return Err(ProjectionError::DanglingCover { msg, block })
            }
            Some(b) if !b.is_active() => return Err(ProjectionError::CoverOnRetiredBlock { msg, block }),
            Some(_) => {}
        }
        if !sources.entry(block).or_insert_with(|| self.transitive_sources(block)).contains(&msg) {
            return Err(ProjectionError::CoverNotInBlock { msg, block });
        }
        Ok(())
    }

    /// Every source a block represents, following consumption *and* copy edges. A
    /// copied block represents what it copies: the edge is declared provenance, and
    /// exclusion, identity and reconciliation all close over it.
    pub fn transitive_sources(&self, id: BlockId) -> BTreeSet<MsgId> {
        let mut out = BTreeSet::new();
        let mut seen = BTreeSet::new();
        let mut stack = vec![id];
        while let Some(b) = stack.pop() {
            if !seen.insert(b) {
                continue;
            }
            if let Some(blk) = self.blocks.get(&b) {
                out.extend(blk.sources.iter().map(|s| s.id));
                stack.extend(blk.children.iter().copied());
                stack.extend(blk.copied.iter().copied());
            }
        }
        out
    }
}

/// A block names material: it has at least one source or child, every child exists,
/// does not sit below a child in tier, and no block is its own child.
///
/// The tier rule is enforced here and not only when a fold is planned, so a durable
/// state that descends in tier fails `validate_provenance` and is refused at recovery
/// instead of being loaded and re-published.
///
/// Two more shapes are checked here because they are properties of the block itself
/// and of nothing else in the state, so they are exactly as recoverable as the tier
/// rule: a copy edge stands alone — a block that copies another declares neither
/// sources nor children — and declared sources are in history order. Both are what
/// acceptance requires of the same block, and neither can be repaired by a later
/// rewrite, because provenance is frozen when the block is allocated.
fn check_block_shape(id: BlockId, b: &Block, blocks: &BTreeMap<BlockId, Block>) -> Result<(), Defect> {
    // A block is addressed by its map key everywhere: refs, covers, children, copies
    // and retirement edges all name the key. A block carrying a different `id` would
    // have two identities, so it is refused here against either reading of it.
    if b.id != id {
        return Err(Defect::BlockKeyMismatch { key: id, embedded: b.id });
    }
    if b.sources.is_empty() && b.children.is_empty() && b.copied.is_empty() {
        return Err(Defect::EmptySources { op: 0 });
    }
    // A copy stands for exactly one block: it reuses that block's summary and takes
    // its material, so a copy that also named sources or children of its own would
    // stand for two things at once and neither the summary nor the invalidation edge
    // would have a single meaning. `resolve_part` refuses that shape when a proposal
    // is prepared; a durable block holding it could not have been accepted.
    if !b.copied.is_empty() && (!b.sources.is_empty() || !b.children.is_empty()) {
        return Err(Defect::CopyWithSources { op: 0, part: 0 });
    }
    // Sources are a span of the history in order. A block whose declared sources run
    // backwards describes material no fold, range or frontier part could have named.
    if b.sources.windows(2).any(|pair| pair[0].seq >= pair[1].seq) {
        return Err(Defect::SourceOrder { op: 0 });
    }
    for c in b.children.iter().chain(b.copied.iter()) {
        if !blocks.contains_key(c) {
            return Err(Defect::MissingDependency { op: 0, missing: *c });
        }
        if c == &id {
            return Err(Defect::Cycle(id));
        }
        // Tier is monotone along declared provenance, and that has to hold of the
        // state, not only of the proposals that built it: a durable block that sits
        // *below* a block it consumes or copies is refused here exactly like a missing
        // dependency. Equality is legal — strict ascent belongs to the policy, not to
        // the kernel.
        let dependency = &blocks[c];
        if b.tier < dependency.tier {
            return Err(Defect::TierBelowChild {
                op: 0,
                child: *c,
                tier: b.tier,
                child_tier: dependency.tier,
            });
        }
    }
    Ok(())
}

/// Retirement is a one-way edge: a consumed child names the block that consumed it,
/// and a live block may not sit under a live parent — consumption is exactly what
/// makes a child non-renderable.
fn check_retirement_status(id: BlockId, b: &Block, blocks: &BTreeMap<BlockId, Block>) -> Result<(), Defect> {
    // Every block that is not itself a tombstone must stand on material that is still
    // valid. A dependency that was invalidated means the rewrite that invalidated it
    // would have invalidated this block too, along the same edge, so a state holding
    // one is one no proposal and no reconciliation can produce. This is checked for
    // retired blocks as well: an intermediate nobody can name any more still vouches
    // for the block that consumed or split it.
    //
    // Ordinary retirement is *not* invalidity. A consumed, decomposed or unfolded
    // dependency stays legal at every position; only a tombstone may not be named.
    if !b.is_invalidated() {
        let mut dependencies: Vec<BlockId> = b.children.iter().chain(b.copied.iter()).copied().collect();
        match &b.status {
            BlockStatus::Retired(Retirement::Consumed(parent)) => dependencies.push(*parent),
            BlockStatus::Retired(Retirement::Decomposed { into }) => dependencies.extend(into.iter().copied()),
            _ => {}
        }
        for dependency in dependencies {
            if blocks.get(&dependency).map(|d| d.is_invalidated()).unwrap_or(false) {
                return Err(Defect::DependsOnInvalidated { block: id, dependency });
            }
        }
    }

    match &b.status {
        BlockStatus::Retired(Retirement::Consumed(parent)) => {
            let owns = blocks.get(parent).map(|p| p.children.contains(&id)).unwrap_or(false);
            if !owns {
                return Err(Defect::ConflictingBlockOps(id));
            }
            Ok(())
        }
        BlockStatus::Retired(Retirement::Decomposed { into }) => {
            // The parts record what replaced the block at the moment it was split; it is
            // a historical fact, not a live obligation. A part is created active, and may
            // later be consumed, split again or unfolded in its own right — demanding
            // that every historical part stay live would make the second generation of a
            // decomposition impossible to accept or to recover. Only a part that has
            // vanished from the state leaves a decomposition naming nothing.
            if into.is_empty() {
                return Err(Defect::ConflictingBlockOps(id));
            }
            for part in into {
                if !blocks.contains_key(part) {
                    return Err(Defect::ConflictingBlockOps(id));
                }
            }
            Ok(())
        }
        BlockStatus::Retired(Retirement::Unfolded) => {
            if blocks.values().any(|p| p.is_active() && p.children.contains(&id)) {
                return Err(Defect::ConflictingBlockOps(id));
            }
            Ok(())
        }
        BlockStatus::Active => {
            if b.children.iter().any(|c| blocks.get(c).map(|x| x.is_active()).unwrap_or(false)) {
                return Err(Defect::ConflictingBlockOps(id));
            }
            // A live block may name a retired intermediate — consuming, decomposing or
            // unfolding a child leaves it resolvable, and that is ordinary provenance.
            // An invalidated one was refused above, before the arm was chosen.
            Ok(())
        }
        // A tombstone keeps its provenance and its epoch; it owes nothing else.
        BlockStatus::Retired(Retirement::Invalidated) => Ok(()),
    }
}

/// Depth-first cycle detection over the child edges.
fn check_acyclic(blocks: &BTreeMap<BlockId, Block>) -> Result<(), Defect> {
    #[derive(Clone, Copy, PartialEq)]
    enum Mark {
        New,
        Open,
        Done,
    }
    fn visit(id: BlockId, blocks: &BTreeMap<BlockId, Block>, marks: &mut BTreeMap<BlockId, Mark>) -> Result<(), Defect> {
        match marks.get(&id).copied().unwrap_or(Mark::Done) {
            Mark::Done => return Ok(()),
            Mark::Open => return Err(Defect::Cycle(id)),
            Mark::New => {}
        }
        marks.insert(id, Mark::Open);
        let block = &blocks[&id];
        for c in block.children.iter().chain(block.copied.iter()) {
            visit(*c, blocks, marks)?;
        }
        marks.insert(id, Mark::Done);
        Ok(())
    }
    let mut marks: BTreeMap<BlockId, Mark> = blocks.keys().map(|k| (*k, Mark::New)).collect();
    for id in blocks.keys().copied().collect::<Vec<_>>() {
        visit(id, blocks, &mut marks)?;
    }
    Ok(())
}

/// One item of a filtered view, checked against the capability that cites it.
fn check_view_item(view: &View, r: &MsgRef) -> Result<(), RefError> {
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
    Ok(())
}

/// One message slot of a rendered projection, checked the same way.
fn check_render_slot(view: &RenderView, r: &MsgRef) -> Result<(), RefError> {
    if view.epoch != r.epoch {
        return Err(RefError::ViewEpochMismatch { view: r.view, view_epoch: view.epoch, ref_epoch: r.epoch });
    }
    match view.slot_message(r.id) {
        Some(m) if m.seq == r.seq && m.content == r.content => Ok(()),
        Some(_) => Err(RefError::ViewContentMismatch { view: r.view, id: r.id }),
        None => Err(RefError::NotInView { view: r.view, id: r.id }),
    }
}

/// A block as the commit that created it publishes it: active, unread, never
/// refolded. Its sources and children are already validated.
fn new_block(id: BlockId, b: &PendingBlock) -> Block {
    Block {
        id,
        epoch: b.epoch,
        tier: b.tier,
        summary: b.summary.clone(),
        sources: b.sources.clone(),
        children: b.children.clone(),
        copied: b.copied.clone(),
        status: BlockStatus::Active,
        restored: false,
        refolds: 0,
    }
}

/// Whether a disposition is a standalone statement about a bound message, and
/// whether its flags are internally consistent.
fn check_one_disposition(d: &Disposition, bound: &BTreeSet<MsgId>, seen: &mut BTreeSet<MsgId>) -> Result<(), Fault> {
    if !bound.contains(&d.msg) {
        return Err(Fault::Commit(CommitError::ForeignDisposition(d.msg)));
    }
    if !seen.insert(d.msg) {
        return Err(Fault::Commit(CommitError::DuplicateDisposition(d.msg)));
    }
    // A carried disposition has no content of its own: it means "keep what is
    // already accepted". Letting it also name a cover or an omission would make the
    // meaning depend on a resolution order nothing states.
    if d.carry && (d.retain || d.cover.is_some() || d.omit.is_some()) {
        return Err(Fault::Defect(Defect::CarryWithDisposition(d.msg)));
    }
    Ok(())
}

/// What became of a block this commit retired: split into parts, consumed by a
/// parent, or dropped with nothing to stand for it.
enum Fate {
    Split,
    Parent(usize),
    Dropped,
}

/// Blocks this commit retires, mapped to what replaces them.
fn retired_targets(actions: &[BlockAction]) -> BTreeMap<BlockId, Fate> {
    let mut retired: BTreeMap<BlockId, Fate> = BTreeMap::new();
    for action in actions {
        match action {
            BlockAction::Unfold(block) => {
                retired.insert(*block, Fate::Dropped);
            }
            BlockAction::Retire { block, by } => {
                retired.insert(*block, Fate::Parent(*by));
            }
            BlockAction::Decompose { block, .. } => {
                retired.insert(*block, Fate::Split);
            }
            _ => {}
        }
    }
    retired
}

/// Give the message its own text back when the block that covered it is gone.
fn withdraw(entry: &mut Accounted) {
    entry.cover = None;
    if !entry.retain && entry.omit.is_none() {
        entry.retain = true;
    }
}

/// Every disposition once, by message, with its shape checked. Completeness against
/// history is checked by the caller, so that a missing disposition is reported as
/// the commitment error it is rather than as a plan defect.
fn index_dispositions<'a>(history: &History, dispositions: &'a [Disposition]) -> Result<BTreeMap<MsgId, &'a Disposition>, Defect> {
    let mut seen: BTreeMap<MsgId, &Disposition> = BTreeMap::new();
    for d in dispositions {
        if seen.insert(d.msg, d).is_some() {
            return Err(Defect::DuplicateDisposition(d.msg));
        }
        if history.get(d.msg).is_none() {
            return Err(Defect::UnknownMessage(d.msg));
        }
        check_disposition_shape(d)?;
    }
    Ok(seen)
}

/// What a single disposition must say about itself, independent of any block.
fn check_disposition_shape(d: &Disposition) -> Result<(), Defect> {
    if d.carry {
        // A carried disposition has no content of its own: it means "keep what is
        // already accepted". Letting it also name a cover or an omission would make
        // the meaning depend on a resolution order nothing states.
        if d.retain || d.cover.is_some() || d.omit.is_some() {
            return Err(Defect::CarryWithDisposition(d.msg));
        }
        return Ok(());
    }
    let has_cover = d.cover.is_some();
    let has_omit = d.omit.is_some();
    if !d.retain && !has_cover && !has_omit {
        return Err(Defect::Unaccounted(d.msg));
    }
    if has_cover && has_omit {
        return Err(Defect::ContradictoryDisposition(d.msg));
    }
    // Retained *and* covered is legitimate (pinned material). Retained and omitted
    // is not: the message cannot be both kept and dropped.
    if d.retain && has_omit {
        return Err(Defect::ContradictoryDisposition(d.msg));
    }
    if d.omit == Some(OmitReason::Unspecified) {
        return Err(Defect::OmittedWithoutReason(d.msg));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::codec::{decode_state, encode_state};

    fn history_of(texts: &[&str]) -> History {
        let mut h = History::new();
        for text in texts {
            h.append((*text).to_string());
        }
        h
    }

    /// Presentation views are a bounded lease. Issuing more than the cap keeps the
    /// newest ids and drops the rest, so the durable state tracks the projection a
    /// host can still cite rather than every projection it ever displayed.
    #[test]
    fn presentation_views_are_retained_up_to_the_cap() {
        let h = history_of(&["one", "two", "three"]);
        let mut k = Kernel::new(&h);
        let mut ids = Vec::new();
        for _ in 0..(MAX_RETAINED_VIEWS + 4) {
            ids.push(k.issue_render_view(&h).expect("a projection is issued").id);
        }
        assert_eq!(
            k.state().rendered.len(),
            MAX_RETAINED_VIEWS,
            "the retained render views are bounded"
        );
        let oldest = ids.first().copied().expect("at least one view");
        let newest = ids.last().copied().expect("at least one view");
        assert!(k.render_view(oldest).is_none(), "the oldest view was evicted");
        assert!(k.render_view(newest).is_some(), "the newest view is always retained");

        // Named and rendered views draw on the same budget.
        for _ in 0..(MAX_RETAINED_VIEWS + 4) {
            k.issue_view(&h).expect("a named view is issued");
        }
        assert_eq!(k.state().views.len(), MAX_RETAINED_VIEWS);
        assert!(k.state().views.keys().all(|id| *id > ids[ids.len() - 1]));
    }

    /// Eviction withdraws the capability a stale view carried: a message reference
    /// that cites an evicted view is refused, and the caller issues a fresh one. The
    /// refusal is `UnknownView` rather than a silent re-resolution, so a slot can
    /// never drift under a re-used id.
    #[test]
    fn a_reference_to_an_evicted_view_is_refused() {
        let h = history_of(&["one", "two", "three"]);
        let mut k = Kernel::new(&h);
        let stale = k.issue_render_view(&h).expect("a projection is issued");
        let held = match &stale.slots[0] {
            RenderSlot::Message { msg } => msg.clone(),
            other => panic!("expected a message slot, got {other:?}"),
        };
        assert_eq!(k.validate_ref(&h, &held), Ok(()));

        for _ in 0..MAX_RETAINED_VIEWS {
            k.issue_render_view(&h).expect("a projection is issued");
        }
        assert!(k.render_view(stale.id).is_none(), "the stale view was evicted");
        assert_eq!(
            k.validate_ref(&h, &held),
            Err(RefError::UnknownView(stale.id)),
            "a reference into an evicted view cannot be honoured"
        );
    }

    /// Eviction is part of the accepted state, so it survives the encoder: what a
    /// restart adopts is exactly the retained set, never a view back from the dead.
    #[test]
    fn eviction_survives_the_encoder() {
        let h = history_of(&["one", "two"]);
        let mut k = Kernel::new(&h);
        for _ in 0..(MAX_RETAINED_VIEWS + 3) {
            k.issue_view(&h).expect("a named view is issued");
        }
        let state = k.state().clone();
        let decoded = decode_state(&encode_state(&state)).expect("the state encodes");
        assert_eq!(decoded, state);
        assert_eq!(decoded.views.len(), MAX_RETAINED_VIEWS);
        assert!(
            Kernel::from_state(decoded).is_ok(),
            "a bounded view table still passes the recovery predicate"
        );
    }

    /// The boundary is exact: the cap counts presentations, so issuing exactly that
    /// many keeps every one of them and the next issue evicts precisely the oldest.
    #[test]
    fn the_boundary_is_exactly_the_cap() {
        let h = history_of(&["one", "two"]);
        let mut k = Kernel::new(&h);
        let mut ids = Vec::new();
        for _ in 0..MAX_RETAINED_VIEWS {
            ids.push(k.issue_view(&h).expect("a named view is issued"));
        }
        assert_eq!(k.state().views.len(), MAX_RETAINED_VIEWS);
        assert!(k.view(ids[0]).is_some(), "nothing is evicted before the cap");

        let extra = k.issue_view(&h).expect("a named view is issued");
        assert_eq!(k.state().views.len(), MAX_RETAINED_VIEWS);
        assert!(k.view(ids[0]).is_none(), "the oldest lease expires");
        assert!(k.view(ids[1]).is_some(), "the new oldest lease is kept");
        assert!(k.view(extra).is_some(), "the newest lease is kept");
    }

    /// A host may release a view as soon as the operation that cited it is done;
    /// the id is burned and the durable payload stops carrying it.
    #[test]
    fn a_dropped_view_is_refused_and_not_encoded() {
        let h = history_of(&["one", "two", "three"]);
        let mut k = Kernel::new(&h);
        let dropped = k.issue_view(&h).expect("a named view is issued");
        assert!(k.view(dropped).is_some());
        k.drop_view(dropped);
        assert!(k.view(dropped).is_none(), "the dropped view is gone");
        assert_eq!(k.state().views.len(), 0);
        let decoded = decode_state(&encode_state(k.state())).expect("the state encodes");
        assert_eq!(decoded.views.len(), 0);
        assert!(Kernel::from_state(decoded).is_ok());
    }

    /// A state written before the cap existed can hold more presentations than a live
    /// kernel keeps. Recovery trims it deterministically, oldest first, instead of
    /// refusing it: the payload stays readable and only loses the ability to cite
    /// views it had already stopped showing.
    #[test]
    fn recovery_trims_an_oversized_legacy_state() {
        let h = history_of(&["one", "two"]);
        let mut k = Kernel::new(&h);
        let mut state = k.state().clone();
        let template = k.issue_view(&h).expect("a named view is issued");
        let view = k.view(template).expect("the view is live").clone();
        let oversized = MAX_RETAINED_VIEWS + 5;
        for i in 0..oversized {
            let id = ViewId(state.next_view + i as u64);
            let mut copy = view.clone();
            copy.id = id;
            state.views.insert(id, copy);
        }
        state.next_view += oversized as u64;
        assert!(state.views.len() > MAX_RETAINED_VIEWS);
        let mut before: Vec<u64> = state.views.keys().map(|v| v.0).collect();
        before.sort_unstable();

        let recovered = Kernel::from_state(state).expect("an oversized state still loads");
        let views = &recovered.state().views;
        assert_eq!(views.len(), MAX_RETAINED_VIEWS, "recovery trims to the cap");
        let mut after: Vec<u64> = views.keys().map(|v| v.0).collect();
        after.sort_unstable();
        assert_eq!(
            after,
            before[before.len() - MAX_RETAINED_VIEWS..].to_vec(),
            "recovery keeps the newest leases and withdraws the oldest"
        );
    }

    /// The binding is the accepted *bytes*, not just the identities: a host that
    /// changes a bound message's content behind an unchanged id (and without
    /// declaring a rewrite) would otherwise have the kernel project text it never
    /// accepted. Same epoch is not the same history.
    #[test]
    fn render_refuses_content_that_diverges_from_the_binding() {
        let h = history_of(&["one", "two"]);
        let mut k = Kernel::new(&h);

        let mut deviated = h.clone();
        assert!(deviated.inject_host_content_deviation(MsgId(1), "forged"));

        let rows = k.render(&deviated);
        assert!(
            rows.is_err(),
            "a bound message whose content changed must not be projected"
        );
        assert!(
            k.issue_render_view(&deviated).is_err(),
            "a render view over a deviated history must be refused too"
        );
    }

    /// Commits a two-message block over `["one", "two"]` in which the second
    /// message is *pinned*, so the accounting carries an explicit retain.
    fn pinned_block() -> (History, Kernel, ViewId, MsgRef, MsgRef, BlockId) {
        let h = history_of(&["one", "two"]);
        let mut k = Kernel::new(&h);
        let view = k.issue_view(&h).expect("a named view is issued");
        let first = k.view(view).expect("the view exists").msg_ref_at(0).expect("first slot");
        let second = k.view(view).expect("the view exists").msg_ref_at(1).expect("second slot");
        let def = ProposalDef {
            id: ProposalId(1),
            base_view: view,
            ops: vec![Op::Fold {
                sources: vec![first.clone(), second.clone()],
                children: Vec::new(),
                summary: "both rows".to_string(),
                tier: 1,
            }],
            dispositions: vec![
                Disposition::cover(first.id, 0),
                Disposition::pinned_cover(second.id, 0),
            ],
        };
        let prepared = k.prepare(&h, def).expect("the fold is planned");
        let outcome = k.accept(&h, &prepared).expect("the fold commits");
        let block = match outcome {
            AcceptOutcome::Committed { blocks, .. } => blocks[0],
            other => panic!("the fold must commit, got {other:?}"),
        };
        assert!(
            k.state().accounting[&second.id].retain,
            "the accepted accounting carries the pin"
        );
        (h, k, view, first, second, block)
    }

    /// The implicit redistribution that a split performs is not a decision about
    /// the messages it moves: it relocates the accounting the accepted state
    /// already holds. A message the caller pinned stays pinned even though the
    /// split did not name it — otherwise decomposing a block would silently
    /// unpin (and so hide) a message that was explicitly retained.
    #[test]
    fn a_split_keeps_a_pin_it_did_not_name() {
        let (h, mut k, view, first, second, block) = pinned_block();
        let target = k.block_ref(block).expect("the block exists");

        let def = ProposalDef {
            id: ProposalId(2),
            base_view: view,
            ops: vec![Op::Decompose {
                block: target,
                parts: vec![FrontierPart {
                    sources: vec![first.clone(), second.clone()],
                    children: Vec::new(),
                    copy_of: None,
                    summary: "both rows again".to_string(),
                    tier: 1,
                }],
            }],
            // Only the covered message is named; the pinned one is left to the
            // redistribution default.
            dispositions: vec![Disposition::cover(first.id, 0)],
        };
        let prepared = k.prepare(&h, def).expect("the split is planned");
        k.accept(&h, &prepared).expect("the split commits");

        assert!(
            k.state().accounting[&second.id].retain,
            "the default redistribution must not clear an existing pin"
        );
    }

    /// The adapter names every message explicitly with a carry, so the fix above
    /// must leave that path untouched: a carried accounting entry is inserted
    /// after the redistribution default and wins, pin included.
    #[test]
    fn an_explicit_carry_across_a_split_keeps_the_pin() {
        let (h, mut k, view, first, second, block) = pinned_block();
        let target = k.block_ref(block).expect("the block exists");

        let def = ProposalDef {
            id: ProposalId(2),
            base_view: view,
            ops: vec![Op::Decompose {
                block: target,
                parts: vec![FrontierPart {
                    sources: vec![first.clone(), second.clone()],
                    children: Vec::new(),
                    copy_of: None,
                    summary: "both rows again".to_string(),
                    tier: 1,
                }],
            }],
            dispositions: vec![Disposition::carry(first.id), Disposition::carry(second.id)],
        };
        let prepared = k.prepare(&h, def).expect("the split is planned");
        k.accept(&h, &prepared).expect("the split commits");

        assert!(k.state().accounting[&second.id].retain, "the carry keeps the pin");
        assert!(
            !k.state().accounting[&first.id].retain,
            "the carry keeps the covered message covered"
        );
    }

    /// `Prepared` goes back to `accept`, and its plan fields are public: a caller
    /// can put an index in an action that the prepared plan never contained. Such
    /// an index is a drifted plan, not an index to follow — it must be refused as
    /// plan drift *before* anything is dereferenced, never panic.
    #[test]
    fn an_action_index_the_caller_invented_is_refused_before_indexing() {
        let h = history_of(&["one", "two"]);
        let mut k = Kernel::new(&h);
        let view = k.issue_view(&h).expect("a named view is issued");
        let first = k.view(view).expect("the view exists").msg_ref_at(0).expect("first slot");
        let second = k.view(view).expect("the view exists").msg_ref_at(1).expect("second slot");
        let def = ProposalDef {
            id: ProposalId(1),
            base_view: view,
            ops: vec![Op::Fold {
                sources: vec![first.clone(), second.clone()],
                children: Vec::new(),
                summary: "both rows".to_string(),
                tier: 1,
            }],
            dispositions: vec![
                Disposition::cover(first.id, 0),
                Disposition::cover(second.id, 0),
            ],
        };
        let mut prepared = k.prepare(&h, def).expect("the fold is planned");
        prepared.actions.push(BlockAction::Decompose { block: BlockId(0), into: vec![42] });

        assert!(
            matches!(k.accept(&h, &prepared), Err(Fault::Defect(Defect::PlanDrift))),
            "an index outside the prepared plan is a drifted plan"
        );
    }

    #[test]
    fn a_block_whose_embedded_id_disagrees_with_its_key_is_not_loadable() {
        let (_, k, _, _, _, target) = pinned_block();
        let mut state = k.state().clone();
        let forged = BlockId(target.0 + 100);
        state.blocks.get_mut(&target).expect("the block exists").id = forged;

        assert!(
            matches!(
                Kernel::from_state(state),
                Err(Fault::Defect(Defect::BlockKeyMismatch { key, embedded }))
                    if key == target && embedded == forged
            ),
            "a block filed under one id but naming another has no honest address: the key is \
             what every ref, disposition and retirement edge points at, so the disagreement must \
             be refused at load rather than resolved in favour of either side"
        );
    }

    #[test]
    fn a_child_only_fold_summary_is_checked_against_what_the_children_cover() {
        let (h, k, view, first, second, child) = pinned_block();
        let def = ProposalDef {
            id: ProposalId(2),
            base_view: view,
            ops: vec![Op::Fold {
                sources: Vec::new(),
                children: vec![child],
                summary: format!("{}\n{}", first.content, second.content),
                tier: 2,
            }],
            dispositions: vec![Disposition::carry(first.id), Disposition::carry(second.id)],
        };

        assert!(
            matches!(
                k.prepare(&h, def),
                Err(Fault::Range { err: RangeError::SummaryIsSourceText, .. })
            ),
            "a fold that names only children still covers the children's material, so copying \
             that text through as the summary is not a summary"
        );
    }

    #[test]
    fn an_exhausted_view_cursor_is_refused_not_wrapped() {
        let h = history_of(&["one"]);
        let k = Kernel::new(&h);
        let mut state = k.state().clone();
        state.next_view = u64::MAX;
        let mut k = Kernel::from_state(state).expect("a cursor at the last id still loads");

        assert!(
            matches!(k.issue_view(&h), Err(ViewError::Exhausted)),
            "a view cursor with no id left must refuse, not hand out an id it then wraps past"
        );
        assert!(
            matches!(k.issue_render_view(&h), Err(ProjectionError::Exhausted)),
            "a render cursor with no id left must refuse for the same reason"
        );
    }

    #[test]
    fn a_block_cursor_without_room_for_the_plan_is_refused() {
        let (h, k, view, first, second, target) = pinned_block();
        let mut state = k.state().clone();
        state.next_block = u64::MAX;
        let mut k = Kernel::from_state(state).expect("a cursor at the last id still loads");

        let def = ProposalDef {
            id: ProposalId(9),
            base_view: view,
            ops: vec![Op::Decompose {
                block: k.block_ref(target).expect("the block exists"),
                parts: vec![
                    FrontierPart {
                        sources: vec![first.clone()],
                        children: Vec::new(),
                        copy_of: None,
                        summary: "the first half".to_string(),
                        tier: 1,
                    },
                    FrontierPart {
                        sources: vec![second.clone()],
                        children: Vec::new(),
                        copy_of: None,
                        summary: "the second half".to_string(),
                        tier: 1,
                    },
                ],
            }],
            dispositions: vec![Disposition::cover(first.id, 0), Disposition::cover(second.id, 1)],
        };
        let prepared = k.prepare(&h, def).expect("the split itself is sound");

        assert_eq!(
            k.accept(&h, &prepared),
            Err(Fault::Defect(Defect::BlockIdExhausted { cursor: u64::MAX, count: 2 })),
            "a plan that needs ids past the last block id must be refused, not wrapped onto ids \
             that are already in use"
        );
    }

    /// L7: the range filter can never come out empty, because an endpoint is
    /// validated to name a message at exactly the order token it carries. That is what
    /// this asserts: an endpoint whose token no message holds is refused before a span
    /// exists to be filtered — here by the presentation check, which reads the token
    /// against the view the ref cites, and behind it `check_history_identity`, which
    /// reads it against the message. Both refuse, so nothing can reach the branch that
    /// used to answer `Reversed` for an empty span.
    #[test]
    fn a_range_endpoint_whose_order_token_moved_is_refused_before_the_span_is_built() {
        let h = history_of(&["one", "two"]);
        let mut k = Kernel::new(&h);
        let view = k.issue_view(&h).expect("a named view is issued");
        let first = k.view(view).expect("the view exists").msg_ref_at(0).expect("first slot");
        let mut second = k.view(view).expect("the view exists").msg_ref_at(1).expect("second slot");
        second.seq = Seq(99);
        let def = ProposalDef {
            id: ProposalId(1),
            base_view: view,
            ops: vec![Op::FoldRange {
                range: FoldRange {
                    start: RangePoint::Msg(first.clone()),
                    end: RangePoint::Msg(second.clone()),
                },
                children: Vec::new(),
                summary: "both rows".to_string(),
                tier: 1,
            }],
            dispositions: vec![
                Disposition::cover(first.id, 0),
                Disposition::cover(second.id, 0),
            ],
        };
        assert_eq!(
            k.prepare(&h, def),
            Err(Fault::Ref {
                op: 0,
                index: 1,
                err: RefError::ViewOrderMismatch { view, id: second.id },
            }),
            "an endpoint must name the order token its message actually holds, not merely a token"
        );
    }

    /// L5: a transition for a block the state does not hold must fail, not be
    /// skipped. `validate_block_ref` is what makes this unreachable through
    /// `prepare`/`accept`; the branch exists so a future gap in that validation
    /// fails the commit closed instead of dropping an action silently.
    #[test]
    fn an_action_naming_a_missing_block_fails_the_commit() {
        let h = history_of(&["one"]);
        let mut k = Kernel::new(&h);

        assert_eq!(
            k.apply_action(&BlockAction::Unfold(BlockId(999)), &[]),
            Err(Fault::Defect(Defect::PlanDrift)),
            "an action naming a block the state does not hold must fail the commit"
        );
    }

    /// G-01: `Block::restored` is the host's assertion, not evidence that a model was
    /// ever shown the text. Nothing is rendered and no presentation is cited here: the
    /// first refold is refused because the flag is unset, a bare `Op::Restore` commits
    /// (it passes only scope, epoch, anchor and history identity), and only then does
    /// the refold commit. This pins the narrowed claim — the kernel gates refolding on
    /// a flag the caller sets and does not check for exposure.
    #[test]
    fn a_restore_is_the_hosts_assertion_not_evidence_of_exposure() {
        let (h, mut k, view, first, second, block) = pinned_block();

        assert!(
            !k.state().blocks[&block].restored,
            "committing a fold does not set the restored flag"
        );

        let unread = ProposalDef {
            id: ProposalId(2),
            base_view: view,
            ops: vec![Op::Refold {
                block: k.block_ref(block).expect("the block exists"),
                summary: "re-read".to_string(),
                tier: None,
            }],
            dispositions: vec![Disposition::carry(first.id), Disposition::carry(second.id)],
        };
        assert!(
            matches!(
                k.prepare(&h, unread),
                Err(Fault::Ref { op: 0, index: 0, err: RefError::NotRestored(b) }) if b == block
            ),
            "an unset flag must refuse the refold, and the refusal must name the block"
        );

        let restore = ProposalDef {
            id: ProposalId(3),
            base_view: view,
            ops: vec![Op::Restore { block: k.block_ref(block).expect("the block exists") }],
            dispositions: vec![Disposition::carry(first.id), Disposition::carry(second.id)],
        };
        let prepared = k.prepare(&h, restore).expect("the restore needs no presentation");
        k.accept(&h, &prepared).expect("the restore commits");
        assert!(
            k.state().blocks[&block].restored,
            "the commit records the host's assertion and nothing more"
        );

        let refold = ProposalDef {
            id: ProposalId(4),
            base_view: view,
            ops: vec![Op::Refold {
                block: k.block_ref(block).expect("the block exists"),
                summary: "re-read".to_string(),
                tier: None,
            }],
            dispositions: vec![Disposition::carry(first.id), Disposition::carry(second.id)],
        };
        let prepared = k.prepare(&h, refold).expect("the refold is planned");
        k.accept(&h, &prepared).expect("a declared-restored block refolds");
        assert_eq!(k.state().blocks[&block].refolds, 1, "the summary was replaced in place");
    }

    /// G-03. Load proves structure, not the truth of a provenance: a summary is
    /// never compared with the material it claims to compress, so a durable record
    /// carrying a false summary still loads. What load *does* refuse is a coverage
    /// claim the block's own transitive sources do not support — membership is by
    /// message id, and here it is checked. Both halves are asserted so the narrowed
    /// claim ("structural only; no content comparison") cannot drift back.
    #[test]
    fn load_proves_structure_not_the_truth_of_a_summary() {
        let h = history_of(&["one", "two", "three"]);
        let mut k = Kernel::new(&h);
        let view = k.issue_view(&h).expect("a named view is issued");
        let first = k.view(view).expect("the view exists").msg_ref_at(0).expect("first slot");
        let second = k.view(view).expect("the view exists").msg_ref_at(1).expect("second slot");
        let third = k.view(view).expect("the view exists").msg_ref_at(2).expect("third slot");
        let def = ProposalDef {
            id: ProposalId(1),
            base_view: view,
            ops: vec![Op::Fold {
                sources: vec![first.clone(), second.clone()],
                children: Vec::new(),
                summary: "both rows".to_string(),
                tier: 1,
            }],
            dispositions: vec![Disposition::cover(first.id, 0), Disposition::cover(second.id, 0), Disposition::retain(third.id)],
        };
        let prepared = k.prepare(&h, def).expect("the fold is planned");
        let outcome = k.accept(&h, &prepared).expect("the fold commits");
        let block = match outcome {
            AcceptOutcome::Committed { blocks, .. } => blocks[0],
            other => panic!("the fold must commit, got {other:?}"),
        };

        // A summary that stands for nothing still loads: load never compares text.
        let mut lie = k.state().clone();
        lie.blocks.get_mut(&block).expect("the block is filed").summary = "a summary of nothing".to_string();
        let reloaded = Kernel::from_state(lie).expect("load does not compare a summary with its sources");
        assert_eq!(
            reloaded.state().blocks[&block].summary, "a summary of nothing",
            "the reopened kernel carries the record's summary verbatim"
        );

        // A cover the block's own sources do not support is damage, and is refused.
        let mut forged = k.state().clone();
        assert!(forged.accounting[&third.id].cover.is_none(), "the third message was not covered");
        forged.accounting.get_mut(&third.id).expect("the message is accounted").cover = Some(block);
        let refused = Kernel::from_state(forged).expect_err("a cover outside the block's own material is refused");
        assert_eq!(
            refused,
            Fault::Projection(ProjectionError::CoverNotInBlock { msg: third.id, block }),
            "the refusal names the message and the block whose provenance does not reach it"
        );
    }

    /// The revision counters are names, not numbers: at the end of the space the
    /// kernel panics instead of wrapping, so no commit is ever filed under a
    /// revision the state has already answered to. This drives a real `accept` with
    /// `kernel_rev` already spent, which is the call-site behaviour `publish`
    /// documents — not merely the id type's own test.
    #[test]
    #[should_panic(expected = "identifier space exhausted")]
    fn a_spent_revision_counter_panics_rather_than_reissuing_a_name() {
        let h = history_of(&["one", "two"]);
        let kernel = Kernel::new(&h);
        let mut spent = kernel.state().clone();
        spent.kernel_rev = KernelRev(u64::MAX);
        let mut kernel = Kernel::from_state(spent).expect("the state is structurally sound");

        let view = kernel.issue_view(&h).expect("a projection is issued");
        let first = kernel.view(view).expect("the view is live").msg_ref_at(0).expect("the first item");
        let def = ProposalDef {
            id: ProposalId(1),
            base_view: view,
            ops: vec![Op::Fold {
                sources: vec![first],
                children: Vec::new(),
                summary: "one note".to_string(),
                tier: 1,
            }],
            dispositions: vec![
                Disposition::cover(h.items()[0].id, 0),
                Disposition::carry(h.items()[1].id),
            ],
        };
        let prepared = kernel.prepare(&h, def).expect("the fold is plannable");
        let _ = kernel.accept(&h, &prepared);
    }
}
