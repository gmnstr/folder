//! Discovery: a description of what the current projection discloses.
//!
//! The kernel's reference types are instructions. Holding a [`MsgRef`] or a
//! [`BlockRef`] is the authorisation to propose an operation, and their authority
//! comes from the state they name being recorded as accepted: a message ref names
//! a presented view, and a block ref names a block the kernel itself would still
//! describe. This module issues neither: it answers with [`Found`] values, a plain
//! description — store, lifetime, epoch, revisions and the target's own identity
//! token. C1 says identity alone authorises nothing.
//!
//! That is a statement about what *asking* does, not an access-control boundary.
//! A caller holding `&Kernel` can already obtain a `BlockRef` for any live block
//! through [`Kernel::block_ref`], and a block hit's [`Target::Block`] carries the
//! fields a block ref needs — with one difference. Its `anchor` is the position the
//! projection emitted the summary at, the token a reader actually saw, not the
//! provenance anchor `Kernel::block_ref` reports. The two coincide while the
//! summary stands at the first message the block covers and diverge as soon as a
//! withdrawn cover moves it, so a ref assembled from a hit is honoured only while
//! the projection still emits the summary where the hit quoted it, and meets
//! `RefError::AnchorMoved` once it moves. A caller that needs a reference takes
//! `Kernel::block_ref`, which always reports the provenance anchor; a hit stays a
//! description. Discovery grants nothing there that the kernel had not already
//! given. A message hit is different in kind: it carries no view, so a `MsgRef`
//! fabricated from one names a view that was never recorded and fails
//! [`RefError::UnknownView`]. The tests `a_hit_does_not_validate_as_a_capability`,
//! `a_block_hit_is_a_description_of_a_capability_not_a_sandbox` and
//! `a_block_hit_anchor_is_an_emission_slot_not_a_provenance_anchor` pin that
//! difference, including the case where the two anchors disagree.
//!
//! Reads go through [`Kernel::render`], a pure function of accepted state, and
//! through [`retrieval::block`]. They deliberately avoid `issue_view` /
//! `issue_render_view`: those write into `state.views` / `state.rendered`, so
//! asking a question would change accepted state and a hit would be a capability
//! minted by the act of searching.
//!
//! Freshness is a separate question with a separate answer ([`recheck`]). A hit
//! records the revisions it was taken under, but those revisions are not the
//! freshness test: an append advances `history_rev` and `kernel_rev` without
//! making any older material stale. `recheck` re-derives what the projection
//! discloses now and reports the specific way a hit has aged. See
//! `docs/discovery-contract.md` for the scopes, disclosure rules and the
//! freshness vocabulary this module implements.
//!
//! [`MsgRef`]: crate::kernel::MsgRef
//! [`BlockRef`]: crate::kernel::BlockRef
//! [`RefError::UnknownView`]: crate::kernel::RefError::UnknownView

use crate::history::History;
use crate::kernel::{
    BindError, Block, BlockStatus, Kernel, OmitReason, ProjectionError, Rendered, Retirement, State,
};
use crate::retrieval::{self, Depth};
use crate::{BlockId, Epoch, HistoryRev, Incarnation, KernelRev, MsgId, Seq, StoreId};

/// How many hits a query returns unless the caller asks for more.
pub const DEFAULT_LIMIT: usize = 64;

/// Which disclosure a query asks for. See `docs/discovery-contract.md` §2.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// Exactly what the current projection shows: verbatim message text and the
    /// summary text of active blocks.
    Visible,
    /// The material one tier beneath one named block, while that block is active
    /// and bound to the current history. Requires the block in the query: a
    /// search never widens itself into source text.
    BehindSummary(BlockId),
    /// Retired, invalidated and historical material. Deferred: every query in
    /// this scope is refused, so no withdrawn text can be disclosed by accident.
    Retired,
}

/// A discovery query: which scope, which literal pattern, how many hits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Query {
    pub scope: Scope,
    pub text: String,
    pub limit: usize,
}

impl Query {
    fn new(scope: Scope, text: impl Into<String>) -> Query {
        Query { scope, text: text.into(), limit: DEFAULT_LIMIT }
    }

    /// Search the current projection.
    pub fn visible(text: impl Into<String>) -> Query {
        Query::new(Scope::Visible, text)
    }

    /// Search the material behind `block`, which the caller names explicitly.
    pub fn behind_summary(block: BlockId, text: impl Into<String>) -> Query {
        Query::new(Scope::BehindSummary(block), text)
    }

    /// Ask for historical disclosure. Refused in this slice.
    pub fn retired(text: impl Into<String>) -> Query {
        Query::new(Scope::Retired, text)
    }

    /// Cap the number of returned hits.
    pub fn with_limit(mut self, limit: usize) -> Query {
        self.limit = limit;
        self
    }
}

/// Why a query was refused. A refusal discloses nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// An empty pattern would match everything; ask for something.
    EmptyQuery,
    /// The host's history diverged from the accepted binding, so no projection of
    /// it can be described as current.
    Unbound(BindError),
    /// The accepted state cannot be rendered: an accounting defect, or an epoch
    /// that has not been reconciled yet.
    Unrenderable(ProjectionError),
    /// The scope is not supported in this slice.
    Unsupported { scope: Scope },
    /// The named block is not in accepted state.
    Unknown { block: BlockId },
    /// The named block is retired: its id is burned and its material is no longer
    /// accounted for in the current epoch.
    Unavailable { block: BlockId, retirement: Retirement },
    /// The named block is accepted but the current projection does not show it. An
    /// explicit retain withdraws a message's coverage without retiring its block,
    /// so the block survives as accepted state while the renderer prints the
    /// message verbatim instead of a summary. Reading behind a summary that is not
    /// shown would disclose material the current projection does not stand for.
    NotDisclosed { block: BlockId },
    /// The accepted block has no anchor to describe it by. This is an invariant
    /// break, not a disclosure verdict: a fold with neither sources nor children is
    /// refused as `Defect::EmptySources`, and `State::check_recoverable` re-checks
    /// accepted state, so every block in accepted state stands somewhere. The
    /// variant exists so inspection cannot quietly substitute a token no block
    /// stands at.
    Unanchored { block: BlockId },
}

/// `render` refuses a history that diverges from the accepted binding with
/// `ProjectionError::Bind`. Discovery already names that case `Unbound` when its
/// own binding fence notices it, so the divergence keeps one meaning whichever
/// layer caught it instead of surfacing as two different refusals.
fn unbound_or_unrenderable(error: ProjectionError) -> Error {
    match error {
        ProjectionError::Bind(error) => Error::Unbound(error),
        other => Error::Unrenderable(other),
    }
}

/// The freshness counterpart of [`unbound_or_unrenderable`]: a divergence is
/// `Unbound`, and only a genuine render failure is `Unverifiable`.
fn freshness_of_unrenderable(error: ProjectionError) -> Freshness {
    match error {
        ProjectionError::Bind(error) => Freshness::Unbound(error),
        other => Freshness::Unverifiable(other),
    }
}

/// How a hit relates to the current projection at the moment it was taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// Message text the projection shows verbatim.
    Current,
    /// A summary standing for material the projection does not show.
    Summarised,
    /// Source material disclosed because the caller named its block.
    Source,
}

/// What the hit identifies, in the store's own vocabulary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Message { id: MsgId, seq: Seq },
    Block {
        id: BlockId,
        /// The order token the projection emitted this block's summary at: the
        /// position a reader saw. It is not the block's provenance anchor — the
        /// number [`Kernel::block_ref`] reports — and the two diverge once a
        /// withdrawn cover moves the summary off the first message the block covers.
        anchor: Seq,
        /// The block's `refolds` count when the hit was taken.
        summary_version: u32,
    },
}

/// Where a hit was taken from. A description, not a capability: it names no view,
/// and identity alone authorises nothing (contract C1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Address {
    pub store: StoreId,
    pub incarnation: Incarnation,
    pub epoch: Epoch,
    pub history_rev: HistoryRev,
    pub kernel_rev: KernelRev,
    pub target: Target,
}

/// What a block stands for, reported with the hit instead of after a second call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Provenance {
    pub tier: u8,
    /// Every message the block transitively stands for.
    pub covers: Vec<MsgId>,
    /// The blocks it consumed.
    pub children: Vec<BlockId>,
    /// Retrieval depths the kernel supports for this block, shallowest first —
    /// [`Depth::OneTierUp`] then [`Depth::Full`]. This is what *could* be read, not
    /// what this hit disclosed: a `Status::Summarised` hit disclosed only the
    /// summary, and a `Status::Source` hit one tier. `depths` is the same for every
    /// block because `retrieval::block` implements both and refuses only retired
    /// blocks, which are never described by a hit.
    pub depths: Vec<Depth>,
}

/// One disclosure, described.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub scope: Scope,
    pub status: Status,
    pub address: Address,
    /// Exactly the bytes the hit stands for, and what [`recheck`] compares.
    pub text: String,
    /// `None` for message hits: a message has no block provenance.
    pub provenance: Option<Provenance>,
}

/// The hits of one query, and whether the limit cut them short.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hits {
    pub found: Vec<Found>,
    pub truncated: bool,
}

/// One block's structural status, described without disclosing what it does not.
///
/// See `docs/discovery-contract.md` §7. This is a description of accepted state and
/// the current projection, not a capability and not a read of the material.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Inspection {
    /// Who says it, which generation, and which block — no view (§3).
    pub address: Address,
    /// Whether the projection shows this block's summary, or has no slot for it.
    pub disclosure: Disclosure,
    /// The block's tier rung.
    pub tier: u8,
    /// Every message the block transitively stands for.
    pub covers: Vec<MsgId>,
    /// The blocks it consumed.
    pub children: Vec<BlockId>,
    /// Retrieval depths that remain available, shallowest first. Reported as
    /// capability, never performed.
    pub depths: Vec<Depth>,
    /// The summary hit, present exactly when [`Disclosure::Shown`] holds. `None`
    /// means the projection does not show this block, so there is no described text
    /// to carry — structure survives, material does not.
    pub hit: Option<Found>,
}

/// Which generation a structural status describes. No target and no view (§3, §8).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StatusAddress {
    /// The host namespace the kernel is bound to.
    pub store: StoreId,
    /// The host lifetime the kernel was recovered into.
    pub incarnation: Incarnation,
    /// The history generation the accepted state was reconciled against.
    pub epoch: Epoch,
    /// The history revision the accepted state is bound to.
    pub history_rev: HistoryRev,
    /// The kernel revision this status describes.
    pub kernel_rev: KernelRev,
}

/// How the accepted blocks stand against the current projection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BlockCounts {
    /// Accepted blocks whose summary the projection prints.
    pub shown: usize,
    /// Accepted blocks with no slot in the projection — structure without material.
    pub hidden: usize,
    /// Blocks retired by unfolding.
    pub retired_unfolded: usize,
    /// Blocks retired by being consumed into a parent.
    pub retired_consumed: usize,
    /// Blocks retired by being split into frontier parts.
    ///
    /// Counted apart from consumption because the two say different things about
    /// where the material went: a consumed block lives on inside one named parent,
    /// a decomposed block lives on inside the parts its own decomposition named.
    pub retired_decomposed: usize,
    /// Blocks retired because a rewrite invalidated their provenance.
    ///
    /// They are kept as tombstones rather than deleted, so they still stand in the
    /// block table, but they never render and nothing may copy or consume them.
    pub retired_invalidated: usize,
}

/// The shape of the current projection and the block table (§8).
///
/// Counts, not contents: the status names no block's text, so it reports the same
/// structure a `&Kernel` holder could derive and nothing more.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StructuralStatus {
    /// Who says it, and which generation it describes.
    pub address: StatusAddress,
    /// Slots the projection produces: verbatim messages plus summaries.
    pub projection_slots: usize,
    /// Accepted blocks, split by how the projection treats them.
    pub blocks: BlockCounts,
    /// Accepted blocks per tier rung, ascending. A rung with no block is absent.
    pub tiers: Vec<(u8, usize)>,
}

/// How the projection shows a message now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Disclosure {
    /// Verbatim text: retained, or beyond the binding.
    Shown,
    /// Represented by a block that is not showing its text inline.
    Summarised(BlockId),
    /// Omitted under an explicit rule.
    Omitted(OmitReason),
    /// Not part of the current projection at all. An active block whose coverage
    /// was withdrawn by an explicit retain is accepted state, not current display:
    /// its messages are printed verbatim and no summary slot stands for it.
    Hidden,
}

/// Why a hit no longer describes the current projection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StaleReason {
    /// The history has a different epoch, so the hit's epoch no longer interprets.
    Rewrite { expected: Epoch, found: Epoch },
    /// The same identity now carries different bytes.
    ContentChanged(MsgId),
    /// The same identity now stands at a different order token. Like
    /// `ContentChanged`, this is a host-divergence guard: within one epoch the
    /// crate's own history API cannot move an order token, but a host-supplied
    /// history can disagree with the one the kernel is bound to.
    Reordered { id: MsgId, was: Seq, now: Seq },
    /// A refold replaced the summary the hit quoted. The anchor did not move, so
    /// only the summary version exposes it.
    SummaryReplaced { block: BlockId, was: u32, now: u32 },
    /// The block no longer stands at the same position or for the same text.
    MaterialChanged { block: BlockId },
}

/// Why a hit describes material that no longer exists as such.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Invalidation {
    /// Retirement is terminal: the block is provenance, not projection.
    Retired { block: BlockId, retirement: Retirement },
    /// The identity is absent from the history or the block from accepted state.
    /// Absence is reported, never resolved to a neighbour.
    Absent { target: Target },
}

/// What [`recheck`] concludes about a hit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Freshness {
    /// Same identity, same order token, same disclosed text, same status.
    Fresh,
    /// The material is intact but the projection now shows it differently. A
    /// message that became a summary is not stale.
    DisclosedDifferently(Disclosure),
    Stale(StaleReason),
    Invalidated(Invalidation),
    /// The hit cannot be judged against this pair: the accepted projection does not
    /// render, so neither "shown" nor "hidden" is established. A render failure is
    /// not evidence about disclosure.
    Unverifiable(ProjectionError),
    /// The hit cannot be called current against this pair: the host's history no
    /// longer binds to the kernel. A block hit quotes accepted-state material — a
    /// summary or the sources recorded when the block was folded — and the
    /// disclosure a message hit reports also rests on accepted state, so a broken
    /// pairing leaves neither current. A divergence at the hit's own identity is
    /// still `ContentChanged`: those bytes are the history's, and that verdict is
    /// reached first.
    Unbound(BindError),
    /// The hit belongs to another store or another host lifetime, so it cannot be
    /// resolved here at all (C1: an incarnation is never reused).
    Foreign { witness: (StoreId, Incarnation), kernel: (StoreId, Incarnation) },
}

/// Answer `query` against the current accepted projection. Reads only.
pub fn search(kernel: &Kernel, history: &History, query: &Query) -> Result<Hits, Error> {
    if query.text.is_empty() {
        return Err(Error::EmptyQuery);
    }
    // The deferred scope is refused before any state is read, so widening a query
    // can never reach withdrawn material.
    if matches!(query.scope, Scope::Retired) {
        return Err(Error::Unsupported { scope: query.scope });
    }
    // A host whose history diverged has no "current" projection to describe. The
    // binding is checked before rendering: `render` refuses a stale epoch on its
    // own, but a prefix that changed without advancing the epoch only shows here.
    kernel.check_binding(history).map_err(Error::Unbound)?;
    // One rendered projection answers both scopes: what `Visible` discloses, and
    // whether the block a `BehindSummary` query names is the summary the
    // projection actually shows.
    let rendered = kernel.render(history).map_err(unbound_or_unrenderable)?;
    let needle = query.text.to_lowercase();
    let matches = |text: &str| text.to_lowercase().contains(&needle);
    let mut found: Vec<Found> = Vec::new();
    if let Scope::BehindSummary(block) = query.scope {
        let named = kernel.state().blocks.get(&block).ok_or(Error::Unknown { block })?;
        if let BlockStatus::Retired(retirement) = &named.status {
            return Err(Error::Unavailable { block, retirement: retirement.clone() });
        }
        // Active is not the same as shown. A block whose last coverage was
        // withdrawn by an explicit retain is still accepted state, but the
        // projection prints its messages verbatim and no summary stands for it.
        let anchor = summary_slot(&rendered, block).ok_or(Error::NotDisclosed { block })?;
        let retrieved = retrieval::block(kernel, history, block, Depth::OneTierUp)
            .ok_or(Error::Unknown { block })?;
        let text = retrieved.text();
        if matches(&text) {
            found.push(block_found(kernel, named, anchor, Scope::BehindSummary(block), Status::Source, text));
        }
    } else {
        // `Retired` was refused above, so this arm is `Visible`.
        let state = kernel.state();
        for item in &rendered {
            match item {
                Rendered::Message { msg, seq, content } => {
                    if matches(content) {
                        found.push(Found {
                            scope: Scope::Visible,
                            status: Status::Current,
                            address: Address {
                                store: state.store,
                                incarnation: state.incarnation,
                                epoch: state.epoch,
                                history_rev: state.history_rev,
                                kernel_rev: state.kernel_rev,
                                target: Target::Message { id: *msg, seq: *seq },
                            },
                            text: content.clone(),
                            provenance: None,
                        });
                    }
                }
                Rendered::Summary { block, summary, at, .. } => {
                    if matches(summary) {
                        let named = state.blocks.get(block).ok_or(Error::Unknown { block: *block })?;
                        found.push(block_found(kernel, named, *at, Scope::Visible, Status::Summarised, summary.clone()));
                    }
                }
            }
        }
    }
    let truncated = found.len() > query.limit;
    found.truncate(query.limit);
    Ok(Hits { found, truncated })
}

/// Describe one accepted block: its status, what it stands for, and whatever the
/// current projection discloses about it.
///
/// `block` is the id a block hit carries. The fences run in the order
/// [`recheck`] uses — retired, render, binding — and nothing is read out before
/// they pass, so an `Err` never carries structure or text. A block whose coverage an
/// explicit retain withdrew is accepted state the projection does not show: the
/// structure is still reported, the summary is not.
pub fn inspect(kernel: &Kernel, history: &History, block: BlockId) -> Result<Inspection, Error> {
    let state = kernel.state();
    let Some(named) = state.blocks.get(&block) else {
        return Err(Error::Unknown { block });
    };
    if let BlockStatus::Retired(retirement) = &named.status {
        return Err(Error::Unavailable { block, retirement: retirement.clone() });
    }
    let rendered = kernel.render(history).map_err(unbound_or_unrenderable)?;
    kernel.check_binding(history).map_err(Error::Unbound)?;
    let shown = summary_slot(&rendered, block);
    // The projection emitted a position only if it shows the summary, and that
    // position is the one a hit must quote. When it shows nothing there is no slot to
    // quote, so the block's own first transitive source stands in — the number
    // `Kernel::block_ref` reports about provenance, explicitly not a position. That
    // lookup cannot fail for accepted state: a block with neither sources, children
    // nor copies is refused as `Defect::EmptySources`, and `State::check_recoverable`
    // re-checks accepted state, so a missing anchor is reported rather than defaulted
    // to a token no block stands at.
    let anchor = match shown.or_else(|| kernel.block_anchor(block)) {
        Some(token) => token,
        None => return Err(Error::Unanchored { block }),
    };
    let hit = shown.map(|token| {
        block_found(kernel, named, token, Scope::Visible, Status::Summarised, named.summary.clone())
    });
    let (store, incarnation) = kernel.identity();
    Ok(Inspection {
        address: Address {
            store,
            incarnation,
            epoch: state.epoch,
            history_rev: state.history_rev,
            kernel_rev: state.kernel_rev,
            target: Target::Block { id: block, anchor, summary_version: named.refolds },
        },
        disclosure: if hit.is_some() { Disclosure::Shown } else { Disclosure::Hidden },
        tier: named.tier,
        covers: kernel.transitive_sources(block).into_iter().collect(),
        children: named.children.clone(),
        // Depths describe what the *current projection* makes available, not what
        // the block table could serve. A block the projection does not show is
        // refused by `Scope::BehindSummary` with `Error::NotDisclosed`, so naming a
        // depth here would advertise a read the disclosure rules refuse.
        depths: if hit.is_some() { vec![Depth::OneTierUp, Depth::Full] } else { Vec::new() },
        hit,
    })
}

/// Describe the shape of the current projection and the block table. Reads only.
///
/// See `docs/discovery-contract.md` §8. Rendering comes first, so an unreconciled
/// rewrite is `Unrenderable(StaleEpoch)` rather than a status of a projection the
/// kernel has not re-examined; a history that still renders but no longer binds is
/// `Unbound`. Neither refusal carries a count.
pub fn status(kernel: &Kernel, history: &History) -> Result<StructuralStatus, Error> {
    let rendered = kernel.render(history).map_err(unbound_or_unrenderable)?;
    kernel.check_binding(history).map_err(Error::Unbound)?;
    let state = kernel.state();
    let mut blocks = BlockCounts::default();
    let mut tiers: Vec<(u8, usize)> = Vec::new();
    for block in state.blocks.values() {
        match &block.status {
            BlockStatus::Active => {
                // Same test `inspect` uses: shown means the projection emitted a
                // summary slot, not that the block is accepted.
                if summary_slot(&rendered, block.id).is_some() {
                    blocks.shown += 1;
                } else {
                    blocks.hidden += 1;
                }
                match tiers.iter_mut().find(|(tier, _)| *tier == block.tier) {
                    Some((_, count)) => *count += 1,
                    None => tiers.push((block.tier, 1)),
                }
            }
            // Retirements are counted, never described: no summary, no cover set,
            // no child list (contract §8, D6/D9).
            BlockStatus::Retired(Retirement::Unfolded) => blocks.retired_unfolded += 1,
            BlockStatus::Retired(Retirement::Consumed(_)) => blocks.retired_consumed += 1,
            BlockStatus::Retired(Retirement::Decomposed { .. }) => blocks.retired_decomposed += 1,
            BlockStatus::Retired(Retirement::Invalidated) => blocks.retired_invalidated += 1,
        }
    }
    tiers.sort_unstable();
    Ok(StructuralStatus {
        address: StatusAddress {
            store: state.store,
            incarnation: state.incarnation,
            epoch: state.epoch,
            history_rev: state.history_rev,
            kernel_rev: state.kernel_rev,
        },
        projection_slots: rendered.len(),
        blocks,
        tiers,
    })
}

/// Re-establish whether `hit` still describes the current projection.
///
/// The revisions recorded in the hit are *not* the test: an append advances them
/// and makes nothing stale. Checks run in the kernel's own order — store,
/// lifetime, epoch, identity, disclosure — so the first failing fence names the
/// reason.
pub fn recheck(kernel: &Kernel, history: &History, hit: &Found) -> Freshness {
    let (store, incarnation) = kernel.identity();
    if hit.address.store != store || hit.address.incarnation != incarnation {
        return Freshness::Foreign {
            witness: (hit.address.store, hit.address.incarnation),
            kernel: (store, incarnation),
        };
    }
    if hit.address.epoch != history.epoch() {
        return Freshness::Stale(StaleReason::Rewrite {
            expected: hit.address.epoch,
            found: history.epoch(),
        });
    }
    match hit.address.target {
        Target::Message { id, seq } => {
            let Some(message) = history.get(id) else {
                return Freshness::Invalidated(Invalidation::Absent { target: hit.address.target });
            };
            if message.seq != seq {
                return Freshness::Stale(StaleReason::Reordered { id, was: seq, now: message.seq });
            }
            if message.content != hit.text {
                return Freshness::Stale(StaleReason::ContentChanged(id));
            }
            // A divergence at this hit's own identity is `ContentChanged` above,
            // because the bytes the hit quoted are the history's. Anywhere else in
            // the prefix still breaks the pairing the projection was accepted
            // against, and the disclosure this hit reports comes from that accepted
            // state — so the hit is not fresh against a history the kernel no
            // longer binds to. An append leaves the prefix intact and stays fresh.
            if let Err(error) = kernel.check_binding(history) {
                return Freshness::Unbound(error);
            }
            match disclosure(kernel.state(), id) {
                Disclosure::Shown => Freshness::Fresh,
                other => Freshness::DisclosedDifferently(other),
            }
        }
        Target::Block { id, anchor, summary_version } => {
            let state = kernel.state();
            let Some(block) = state.blocks.get(&id) else {
                return Freshness::Invalidated(Invalidation::Absent { target: hit.address.target });
            };
            if let BlockStatus::Retired(retirement) = &block.status {
                return Freshness::Invalidated(Invalidation::Retired { block: id, retirement: retirement.clone() });
            }
            if block.refolds != summary_version {
                return Freshness::Stale(StaleReason::SummaryReplaced {
                    block: id,
                    was: summary_version,
                    now: block.refolds,
                });
            }
            // The hit quotes the token the projection emitted for this summary. A
            // projection that cannot be rendered is not the same as one that no
            // longer shows the block: reporting `Hidden` there would assert a
            // disclosure fact the kernel never established, so the failure keeps its
            // own verdict instead of collapsing into "not shown".
            let rendered = match kernel.render(history) {
                Ok(rendered) => rendered,
                Err(error) => return freshness_of_unrenderable(error),
            };
            // A block hit quotes material the kernel kept when it accepted the
            // fold, not bytes it re-read from the history. That makes it current
            // only while the history still binds to the kernel: if the host's
            // prefix diverged, an explicit retain withdrew nothing and the summary
            // is unchanged, so without this fence the hit would be called fresh
            // precisely when no "current" projection exists to be fresh against.
            if let Err(error) = kernel.check_binding(history) {
                return Freshness::Unbound(error);
            }
            // A hit only describes the projection while the projection still stands
            // for that block. A withdrawn cover leaves the block accepted and inert:
            // the material is printed verbatim, so nothing is disclosed "behind" it.
            let Some(shown) = summary_slot(&rendered, id) else {
                return Freshness::DisclosedDifferently(Disclosure::Hidden);
            };
            // The anchor is compared against the token this projection emits. It is
            // a disclosure position, not the block's provenance: withdrawing a cover
            // moves the summary to the next covered message, and a hit that quoted
            // the earlier slot is stale rather than silently re-pointed.
            if shown != anchor {
                return Freshness::Stale(StaleReason::MaterialChanged { block: id });
            }
            // A summary hit quoted the summary; a source hit quoted the material
            // one tier beneath it. Either way the hit is stale once the bytes it
            // named are no longer the bytes that stand there.
            let now = match hit.scope {
                Scope::BehindSummary(_) => retrieval::block(kernel, history, id, Depth::OneTierUp).map(|r| r.text()),
                _ => Some(block.summary.clone()),
            };
            match now {
                Some(text) if text == hit.text => Freshness::Fresh,
                _ => Freshness::Stale(StaleReason::MaterialChanged { block: id }),
            }
        }
    }
}

/// The position the projection itself gave the block's summary, if the projection
/// shows one. A summary is emitted at the first message it currently covers, so that
/// — not the block's provenance anchor — is the token a hit must quote: it is the
/// order token the model actually saw, and it moves when the covered set moves.
fn summary_slot(rendered: &[Rendered], block: BlockId) -> Option<Seq> {
    rendered.iter().find_map(|item| match item {
        Rendered::Summary { block: shown, at, .. } if *shown == block => Some(*at),
        _ => None,
    })
}

fn block_found(kernel: &Kernel, block: &Block, anchor: Seq, scope: Scope, status: Status, text: String) -> Found {
    let (store, incarnation) = kernel.identity();
    let state = kernel.state();
    Found {
        scope,
        status,
        address: Address {
            store,
            incarnation,
            epoch: state.epoch,
            history_rev: state.history_rev,
            kernel_rev: state.kernel_rev,
            target: Target::Block {
                id: block.id,
                anchor,
                summary_version: block.refolds,
            },
        },
        text,
        provenance: Some(Provenance {
            tier: block.tier,
            covers: kernel.transitive_sources(block.id).into_iter().collect(),
            children: block.children.clone(),
            depths: vec![Depth::OneTierUp, Depth::Full],
        }),
    }
}

/// What the projection discloses for one message. A message beyond the binding has
/// no accounting entry and is rendered verbatim, so absence of an entry is `Shown`.
fn disclosure(state: &State, id: MsgId) -> Disclosure {
    match state.accounting.get(&id) {
        None => Disclosure::Shown,
        Some(accounted) => match (accounted.retain, accounted.cover, accounted.omit) {
            (_, _, Some(reason)) => Disclosure::Omitted(reason),
            (true, _, _) => Disclosure::Shown,
            (false, Some(block), None) => Disclosure::Summarised(block),
            (false, None, None) => Disclosure::Shown,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::{Authored, History};
    use crate::kernel::{
        AcceptOutcome, BindError, BlockRef, BlockStatus, Disposition, FoldRange, MsgRef, Op,
        ProposalDef, RefError,
    };
    use crate::{ProposalId, ViewId};

    // -----------------------------------------------------------------------
    // helpers
    // -----------------------------------------------------------------------

    fn history(texts: &[&str]) -> History {
        let mut h = History::new();
        for text in texts {
            h.append(*text);
        }
        h
    }

    fn carry_all(h: &History) -> Vec<Disposition> {
        h.items().iter().map(|m| Disposition::carry(m.id)).collect()
    }

    /// Fold `span` (inclusive indices) into one block, covering exactly that span.
    fn fold(kernel: &mut Kernel, h: &History, proposal: u64, span: (usize, usize), summary: &str) -> BlockId {
        fold_at_tier(kernel, h, proposal, span, summary, 1)
    }

    /// The same fold, at an explicit tier, so a fixture can build more than one rung.
    fn fold_at_tier(
        kernel: &mut Kernel,
        h: &History,
        proposal: u64,
        span: (usize, usize),
        summary: &str,
        tier: u8,
    ) -> BlockId {
        let view = kernel.issue_view(h).expect("view");
        let op = {
            let issued = kernel.view(view).expect("issued view");
            Op::FoldRange {
                range: FoldRange {
                    start: issued.msg_ref_at(span.0).expect("start ref").into(),
                    end: issued.msg_ref_at(span.1).expect("end ref").into(),
                },
                children: vec![],
                summary: summary.to_string(),
                tier,
            }
        };
        let dispositions: Vec<Disposition> = h
            .items()
            .iter()
            .enumerate()
            .map(|(i, m)| {
                if (span.0..=span.1).contains(&i) {
                    Disposition::cover(m.id, 0)
                } else {
                    Disposition::retain(m.id)
                }
            })
            .collect();
        let blocks = commit(kernel, h, proposal, view, vec![op], dispositions);
        blocks.first().copied().expect("one block")
    }

    /// Commit one block-action proposal that keeps every current disposition.
    fn act(kernel: &mut Kernel, h: &History, proposal: u64, op: Op) {
        let view = kernel.issue_view(h).expect("view");
        let _ = commit(kernel, h, proposal, view, vec![op], carry_all(h));
    }

    fn commit(
        kernel: &mut Kernel,
        h: &History,
        proposal: u64,
        view: ViewId,
        ops: Vec<Op>,
        dispositions: Vec<Disposition>,
    ) -> Vec<BlockId> {
        let def = ProposalDef { id: ProposalId(proposal), base_view: view, ops, dispositions };
        let prepared = kernel.prepare(h, def).expect("prepared");
        match kernel.accept(h, &prepared).expect("accepted") {
            AcceptOutcome::Committed { blocks, .. } => blocks,
            other => panic!("expected a commit, got {other:?}"),
        }
    }

    fn restore(kernel: &mut Kernel, h: &History, proposal: u64, block: BlockId) {
        let r = kernel.block_ref(block).expect("live block");
        act(kernel, h, proposal, Op::Restore { block: r });
    }

    fn unfold(kernel: &mut Kernel, h: &History, proposal: u64, block: BlockId) {
        let r = kernel.block_ref(block).expect("live block");
        act(kernel, h, proposal, Op::Unfold { block: r });
    }

    fn refold(kernel: &mut Kernel, h: &History, proposal: u64, block: BlockId, summary: &str) {
        let r = kernel.block_ref(block).expect("live block");
        act(kernel, h, proposal, Op::Refold { block: r, summary: summary.to_string(), tier: None });
    }

    /// Two messages folded into one block, with a third still visible.
    fn folded() -> (History, Kernel, BlockId) {
        let h = history(&["alpha request", "beta answer", "gamma aside"]);
        let mut k = Kernel::new(&h);
        let block = fold(&mut k, &h, 1, (0, 1), "pair of notes");
        (h, k, block)
    }

    // -----------------------------------------------------------------------
    // empty and boundary results
    // -----------------------------------------------------------------------

    #[test]
    fn an_empty_projection_has_nothing_to_disclose() {
        let h = History::new();
        let k = Kernel::new(&h);
        let hits = search(&k, &h, &Query::visible("anything")).expect("search");
        assert!(hits.found.is_empty());
        assert!(!hits.truncated);
    }

    #[test]
    fn an_empty_pattern_is_refused() {
        let h = history(&["alpha"]);
        let k = Kernel::new(&h);
        assert_eq!(search(&k, &h, &Query::visible("")).unwrap_err(), Error::EmptyQuery);
    }

    #[test]
    fn the_current_projection_discloses_text_it_shows() {
        let h = history(&["alpha request", "beta answer"]);
        let k = Kernel::new(&h);
        let hits = search(&k, &h, &Query::visible("BETA")).expect("search");
        assert_eq!(hits.found.len(), 1, "case-insensitive literal match");
        let hit = &hits.found[0];
        assert_eq!(hit.scope, Scope::Visible);
        assert_eq!(hit.status, Status::Current);
        assert_eq!(hit.text, "beta answer");
        assert_eq!(hit.address.target, Target::Message { id: h.items()[1].id, seq: h.items()[1].seq });
        assert!(hit.provenance.is_none(), "a message has no block provenance");
    }

    #[test]
    fn matching_is_deterministic() {
        let (h, k, _) = folded();
        let upper = search(&k, &h, &Query::visible("PAIR")).expect("search");
        let lower = search(&k, &h, &Query::visible("pair")).expect("search");
        assert_eq!(upper, lower);
        assert_eq!(search(&k, &h, &Query::visible("pair")).expect("search"), lower);
    }

    #[test]
    fn the_limit_truncates_and_says_so() {
        let mut h = History::new();
        for i in 0..5 {
            h.append(format!("message {i}"));
        }
        let k = Kernel::new(&h);
        let hits = search(&k, &h, &Query::visible("message").with_limit(2)).expect("search");
        assert_eq!(hits.found.len(), 2);
        assert!(hits.truncated, "a cut list must not claim completeness");
        let all = search(&k, &h, &Query::visible("message")).expect("search");
        assert_eq!(all.found.len(), 5);
        assert!(!all.truncated);
    }

    // -----------------------------------------------------------------------
    // disclosure boundaries
    // -----------------------------------------------------------------------

    #[test]
    fn a_covered_message_is_not_disclosed_by_the_current_scope() {
        let (h, k, _) = folded();
        let hits = search(&k, &h, &Query::visible("alpha")).expect("search");
        assert!(hits.found.is_empty(), "the summary stands for the message; its text is not current");
        let summaries = search(&k, &h, &Query::visible("pair of notes")).expect("search");
        assert_eq!(summaries.found.len(), 1);
        assert_eq!(summaries.found[0].status, Status::Summarised);
        assert_eq!(summaries.found[0].text, "pair of notes");
    }

    #[test]
    fn the_material_behind_a_summary_needs_an_explicit_request() {
        let (h, k, block) = folded();
        let hits = search(&k, &h, &Query::behind_summary(block, "alpha")).expect("search");
        assert_eq!(hits.found.len(), 1);
        let hit = &hits.found[0];
        assert_eq!(hit.scope, Scope::BehindSummary(block));
        assert_eq!(hit.status, Status::Source);
        assert_eq!(hit.text, "alpha request\nbeta answer", "one tier up, verbatim, in order");
        let provenance = hit.provenance.as_ref().expect("block provenance");
        assert_eq!(provenance.tier, 1);
        assert_eq!(provenance.covers, vec![h.items()[0].id, h.items()[1].id]);
        assert_eq!(provenance.depths, vec![Depth::OneTierUp, Depth::Full]);
    }

    #[test]
    fn the_scope_decides_what_a_pattern_can_reach() {
        let (h, k, block) = folded();
        // The summary text is not the source text.
        assert!(search(&k, &h, &Query::behind_summary(block, "pair of notes")).expect("search").found.is_empty());
        // And a message outside the block stays visible while the block's do not.
        assert_eq!(search(&k, &h, &Query::visible("gamma")).expect("search").found.len(), 1);
    }

    #[test]
    fn historical_material_is_deferred_not_disclosed() {
        let (h, k, _) = folded();
        assert_eq!(
            search(&k, &h, &Query::retired("alpha")).unwrap_err(),
            Error::Unsupported { scope: Scope::Retired }
        );
    }

    #[test]
    fn a_retired_block_is_unavailable_behind_its_summary() {
        let (h, mut k, block) = folded();
        unfold(&mut k, &h, 2, block);
        assert_eq!(
            search(&k, &h, &Query::behind_summary(block, "alpha")).unwrap_err(),
            Error::Unavailable { block, retirement: Retirement::Unfolded }
        );
        // The text is current again, and the summary that stood for it is gone.
        assert!(search(&k, &h, &Query::visible("pair of notes")).expect("search").found.is_empty());
        assert_eq!(search(&k, &h, &Query::visible("alpha")).expect("search").found.len(), 1);
    }

    #[test]
    fn an_unknown_block_is_named_not_guessed() {
        let (h, k, _) = folded();
        assert_eq!(search(&k, &h, &Query::behind_summary(BlockId(99), "alpha")).unwrap_err(), Error::Unknown { block: BlockId(99) });
    }

    #[test]
    fn restoring_a_block_leaves_it_disclosable_behind_its_summary() {
        // Discriminates the hypothesis that a restored block is not "currently
        // disclosed". Restoration is only the eligibility flag a refold needs; the
        // renderer keeps printing the summary, so the material stays behind it.
        let (h, mut k, block) = folded();
        restore(&mut k, &h, 2, block);
        assert!(k.state().blocks.get(&block).expect("block").restored);
        let hits = search(&k, &h, &Query::behind_summary(block, "alpha")).expect("search");
        assert_eq!(hits.found.len(), 1);
        assert_eq!(hits.found[0].status, Status::Source);
    }

    #[test]
    fn a_block_the_projection_no_longer_shows_discloses_nothing() {
        // Discriminates: "accepted and active" is not "currently disclosed". An
        // explicit retain withdraws a message's coverage without retiring its
        // block, so the block survives as accepted state while the renderer prints
        // the messages verbatim. Reading one tier beneath a summary the projection
        // does not show would disclose material the projection no longer stands for.
        let (h, mut k, block) = folded();
        let shown = search(&k, &h, &Query::behind_summary(block, "alpha")).expect("search");
        assert_eq!(shown.found.len(), 1);
        assert_eq!(shown.found[0].status, Status::Source);

        let view = k.issue_view(&h).expect("view");
        let withdrawn: Vec<Disposition> = h.items().iter().map(|m| Disposition::retain(m.id)).collect();
        let blocks = commit(&mut k, &h, 2, view, vec![], withdrawn);
        assert!(blocks.is_empty(), "a disposition-only commit allocates no block");

        let still = k.state().blocks.get(&block).expect("block survives").status.clone();
        assert_eq!(still, BlockStatus::Active, "the block is accepted state, not retired");
        let visible = search(&k, &h, &Query::visible("alpha")).expect("search");
        assert_eq!(visible.found.len(), 1, "the projection prints the text verbatim");
        assert_eq!(visible.found[0].status, Status::Current);
        assert_eq!(
            search(&k, &h, &Query::behind_summary(block, "alpha")).unwrap_err(),
            Error::NotDisclosed { block }
        );
        assert_eq!(recheck(&k, &h, &shown.found[0]), Freshness::DisclosedDifferently(Disclosure::Hidden));
    }

    // -----------------------------------------------------------------------
    // freshness
    // -----------------------------------------------------------------------

    #[test]
    fn an_append_does_not_make_a_hit_stale() {
        let h = history(&["alpha request"]);
        let k = Kernel::new(&h);
        let hit = search(&k, &h, &Query::visible("alpha")).expect("search").found.remove(0);
        let mut h = h;
        h.append("delta follow-up");
        assert!(k.state().history_rev < h.rev(), "the revision moved under the hit");
        assert_eq!(recheck(&k, &h, &hit), Freshness::Fresh);
    }

    #[test]
    fn folding_a_message_changes_what_is_disclosed_not_what_it_is() {
        let h = history(&["alpha request", "beta answer"]);
        let k = Kernel::new(&h);
        let hit = search(&k, &h, &Query::visible("alpha")).expect("search").found.remove(0);
        let mut k = k;
        let block = fold(&mut k, &h, 1, (0, 1), "pair of notes");
        assert_eq!(recheck(&k, &h, &hit), Freshness::DisclosedDifferently(Disclosure::Summarised(block)));
    }

    #[test]
    fn unfolding_brings_the_text_and_the_hit_back() {
        let h = history(&["alpha request", "beta answer"]);
        let mut k = Kernel::new(&h);
        let hit = search(&k, &h, &Query::visible("alpha")).expect("search").found.remove(0);
        let block = fold(&mut k, &h, 1, (0, 1), "pair of notes");
        unfold(&mut k, &h, 2, block);
        assert_eq!(recheck(&k, &h, &hit), Freshness::Fresh);
    }

    #[test]
    fn a_refold_supersedes_a_summary_hit() {
        let (h, mut k, block) = folded();
        let hit = search(&k, &h, &Query::visible("pair of notes")).expect("search").found.remove(0);
        restore(&mut k, &h, 2, block);
        refold(&mut k, &h, 3, block, "a better pair");
        match recheck(&k, &h, &hit) {
            Freshness::Stale(StaleReason::SummaryReplaced { block: named, was, now }) => {
                assert_eq!(named, block);
                assert_eq!(was, 0);
                assert!(now > was, "the summary version advanced");
            }
            other => panic!("expected a superseded summary, got {other:?}"),
        }
    }

    #[test]
    fn a_retired_block_invalidates_its_hits() {
        let (h, mut k, block) = folded();
        let hit = search(&k, &h, &Query::visible("pair of notes")).expect("search").found.remove(0);
        unfold(&mut k, &h, 2, block);
        assert_eq!(
            recheck(&k, &h, &hit),
            Freshness::Invalidated(Invalidation::Retired { block, retirement: Retirement::Unfolded })
        );
    }

    #[test]
    fn a_rewrite_stales_a_hit_by_epoch_before_anything_else() {
        let h = history(&["alpha request", "beta answer"]);
        let k = Kernel::new(&h);
        let hit = search(&k, &h, &Query::visible("alpha")).expect("search").found.remove(0);
        let mut rewritten = h.clone();
        let carried: Vec<Authored> = rewritten.carry_all();
        rewritten.rewrite(&carried).expect("rewritten");
        assert_ne!(h.epoch(), rewritten.epoch());
        assert_eq!(
            recheck(&k, &rewritten, &hit),
            Freshness::Stale(StaleReason::Rewrite { expected: h.epoch(), found: rewritten.epoch() })
        );
    }

    #[test]
    fn a_hit_rechecked_against_a_history_that_never_held_it_is_absent() {
        let h = history(&["alpha request"]);
        let k = Kernel::new(&h);
        let hit = search(&k, &h, &Query::visible("alpha")).expect("search").found.remove(0);
        let elsewhere = History::new();
        assert_eq!(
            recheck(&k, &elsewhere, &hit),
            Freshness::Invalidated(Invalidation::Absent { target: hit.address.target })
        );
    }

    #[test]
    fn a_hit_quoted_from_a_diverged_history_is_stale_not_fresh() {
        let h = history(&["alpha request"]);
        let k = Kernel::new(&h);
        let hit = search(&k, &h, &Query::visible("alpha")).expect("search").found.remove(0);
        let mut diverged = h.clone();
        assert!(diverged.inject_host_content_deviation(MsgId(1), "alpha reply"));
        assert_eq!(diverged.rev(), h.rev());
        assert_eq!(recheck(&k, &diverged, &hit), Freshness::Stale(StaleReason::ContentChanged(MsgId(1))));
    }

    #[test]
    fn a_message_hit_is_not_fresh_against_a_history_that_diverged_elsewhere() {
        let h = history(&["alpha request", "beta answer"]);
        let k = Kernel::new(&h);
        let hit = search(&k, &h, &Query::visible("alpha")).expect("search").found.remove(0);
        let mut diverged = h.clone();
        assert!(diverged.inject_host_content_deviation(MsgId(2), "beta reply"));
        assert_eq!(diverged.rev(), h.rev());
        assert_eq!(recheck(&k, &diverged, &hit), Freshness::Unbound(BindError::PrefixDiverged { at: 1 }));
    }

    #[test]
    fn a_hit_from_another_lifetime_is_foreign() {
        let h = history(&["alpha request"]);
        let k = Kernel::new(&h);
        let hit = search(&k, &h, &Query::visible("alpha")).expect("search").found.remove(0);
        let other = Kernel::with_identity(StoreId(9), Incarnation(4), &h);
        assert_eq!(
            recheck(&other, &h, &hit),
            Freshness::Foreign { witness: (StoreId(0), Incarnation(0)), kernel: (StoreId(9), Incarnation(4)) }
        );
    }

    // -----------------------------------------------------------------------
    // no mutation, no capability
    // -----------------------------------------------------------------------

    #[test]
    fn discovery_is_a_read() {
        let (h, k, block) = folded();
        let before = k.state().clone();
        let _ = search(&k, &h, &Query::visible("pair"));
        let hit = search(&k, &h, &Query::visible("pair")).expect("search").found.remove(0);
        let _ = search(&k, &h, &Query::behind_summary(block, "alpha")).expect("search");
        let _ = recheck(&k, &h, &hit);
        assert_eq!(&before, k.state(), "searching and rechecking changed accepted state");
    }

    #[test]
    fn no_view_is_minted_by_asking() {
        let (h, k, block) = folded();
        let before = k.state().next_view;
        let _ = search(&k, &h, &Query::visible("pair")).expect("search");
        let _ = search(&k, &h, &Query::behind_summary(block, "alpha")).expect("search");
        assert_eq!(k.state().next_view, before, "a query must not issue a view");
    }

    #[test]
    fn a_hit_does_not_validate_as_a_capability() {
        let (h, k, _) = folded();
        let hit = search(&k, &h, &Query::visible("gamma")).expect("search").found.remove(0);
        let Target::Message { id, seq } = hit.address.target else { panic!("message hit") };
        // The strongest thing a caller can build from a hit: the same seven fields,
        // with the one field the hit does not carry — a recorded view — invented. The
        // id invented here is the one the kernel would mint next, so the failure is
        // not an artifact of a stale number.
        let unwarranted = ViewId(k.state().next_view);
        let fabricated = MsgRef {
            store: hit.address.store,
            incarnation: hit.address.incarnation,
            epoch: hit.address.epoch,
            view: unwarranted,
            id,
            seq,
            content: hit.text.clone(),
        };
        assert_eq!(k.validate_ref(&h, &fabricated), Err(RefError::UnknownView(unwarranted)));
    }

    #[test]
    fn a_block_hit_is_a_description_of_a_capability_not_a_sandbox() {
        // The honest limit of "a hit confers nothing": the block fields a hit carries
        // are the same fields `Kernel::block_ref` gives to any holder of `&Kernel`, so
        // assembling them does produce a ref the kernel honours while the block is
        // live. Discovery guarantees that asking mints nothing — not that accepted
        // state hides anything from a caller who already holds the kernel.
        let (h, mut k, block) = folded();
        let hit = search(&k, &h, &Query::visible("pair of notes")).expect("search").found.remove(0);
        let Target::Block { id: named, anchor, summary_version } = hit.address.target else {
            panic!("block hit")
        };
        let assembled = BlockRef {
            store: hit.address.store,
            incarnation: hit.address.incarnation,
            epoch: hit.address.epoch,
            block: named,
            anchor,
            summary_version,
        };
        assert_eq!(k.validate_block_ref(&assembled), Ok(named));
        let view = k.issue_view(&h).expect("view");
        let op = Op::Unfold { block: k.block_ref(block).expect("live block") };
        commit(&mut k, &h, 2, view, vec![op], carry_all(&h));
        // Retirement is what makes the assembly inert, and the hit says so first.
        assert_eq!(k.validate_block_ref(&assembled), Err(RefError::RetiredBlock(named)));
        assert_eq!(recheck(&k, &h, &hit), Freshness::Invalidated(Invalidation::Retired { block: named, retirement: Retirement::Unfolded }));
    }

    #[test]
    fn a_block_hit_anchor_is_an_emission_slot_not_a_provenance_anchor() {
        // A hit quotes where the projection emitted the summary, not where the block
        // starts. The test above only meets the two anchors agreeing; withdrawing the
        // first covered message's cover moves the summary slot, and the same assembly
        // is then refused rather than silently re-pointed at the provenance anchor.
        // This is the narrowed claim: a hit is a description whose anchor is a
        // disclosure position, and only `Kernel::block_ref` reports provenance.
        let (h, mut k, block) = folded();
        let mut dispositions = carry_all(&h);
        dispositions[0] = Disposition::retain(h.items()[0].id);
        let view = k.issue_view(&h).expect("view");
        // No ops: the only change is that alpha's cover is withdrawn by the retain.
        commit(&mut k, &h, 2, view, Vec::new(), dispositions);

        let hit = search(&k, &h, &Query::visible("pair of notes")).expect("search").found.remove(0);
        let Target::Block { anchor, summary_version, .. } = hit.address.target else {
            panic!("block hit")
        };
        let provenance = k.block_ref(block).expect("the block is still live");
        assert_ne!(
            anchor, provenance.anchor,
            "withdrawing the first message's cover moves the summary slot off the provenance anchor"
        );
        assert_eq!(anchor, h.items()[1].seq, "the summary now stands at the next covered message");

        let assembled = BlockRef {
            store: hit.address.store,
            incarnation: hit.address.incarnation,
            epoch: hit.address.epoch,
            block,
            anchor,
            summary_version,
        };
        assert_eq!(
            k.validate_block_ref(&assembled),
            Err(RefError::AnchorMoved { block, expected: anchor, found: provenance.anchor }),
            "a ref assembled from a moved hit is refused, not re-pointed"
        );
        assert_eq!(k.validate_block_ref(&provenance), Ok(block), "block_ref keeps the block reachable");
    }

    #[test]
    fn a_diverged_host_is_refused_before_anything_is_disclosed() {
        let h = history(&["alpha request"]);
        let k = Kernel::new(&h);
        let mut diverged = h.clone();
        assert!(diverged.inject_host_content_deviation(h.items()[0].id, "tampered"));
        assert_eq!(diverged.rev(), h.rev(), "same epoch and revision, different bytes");
        assert!(matches!(
            search(&k, &diverged, &Query::visible("alpha")),
            Err(Error::Unbound(BindError::PrefixDiverged { .. }))
        ));
    }

    #[test]
    fn an_unreconciled_rewrite_is_refused() {
        let h = history(&["alpha request"]);
        let k = Kernel::new(&h);
        let mut rewritten = h.clone();
        let carried: Vec<Authored> = rewritten.carry_all();
        rewritten.rewrite(&carried).expect("rewritten");
        assert!(matches!(
            search(&k, &rewritten, &Query::visible("alpha")),
            Err(Error::Unbound(BindError::EpochDiverged { .. }))
        ));
    }

    #[test]
    fn a_summary_hit_moves_when_its_first_cover_is_withdrawn() {
        // The anchor a hit quotes is the slot the projection emits the summary at,
        // not the block's provenance. Withdrawing the cover of the first message
        // sends that message back to verbatim and stands the summary at the next
        // covered message, so the old address no longer names a position the block
        // occupies — and saying so is the honest answer, because the model that read
        // the hit saw a summary standing at the earlier token.
        let (h, mut k, block) = folded();
        let hit = search(&k, &h, &Query::visible("pair of notes")).expect("search").found.remove(0);

        let view = k.issue_view(&h).expect("view");
        let partial: Vec<Disposition> = h
            .items()
            .iter()
            .map(|m| if m.id == MsgId(1) { Disposition::retain(m.id) } else { Disposition::carry(m.id) })
            .collect();
        let blocks = commit(&mut k, &h, 2, view, vec![], partial);
        assert!(blocks.is_empty(), "a disposition-only commit allocates no block");
        assert_eq!(k.state().blocks.get(&block).expect("block survives").status, BlockStatus::Active);

        let after = search(&k, &h, &Query::visible("pair of notes")).expect("search");
        assert_eq!(after.found.len(), 1, "the summary is still shown");
        assert_eq!(
            after.found[0].address.target,
            Target::Block { id: block, anchor: Seq(2), summary_version: 0 },
            "the hit reports the slot the summary is actually emitted at"
        );
        assert_eq!(
            recheck(&k, &h, &hit),
            Freshness::Stale(StaleReason::MaterialChanged { block }),
            "the withdrawn cover moved the disclosure, so the old token is stale"
        );

        let verbatim = search(&k, &h, &Query::visible("alpha")).expect("search");
        assert_eq!(verbatim.found.len(), 1);
        assert_eq!(verbatim.found[0].status, Status::Current, "the withdrawn cover prints verbatim");
    }

    #[test]
    fn a_projection_that_cannot_be_rendered_is_not_reported_as_hidden() {
        // A host that rewrote history and has not reconciled yet: the hit's epoch
        // matches the history it is rechecked against, so the epoch fence above does
        // not answer, but the kernel's accepted projection still describes the
        // previous epoch and nothing can be rendered from the pair. "Hidden" would
        // assert a disclosure the kernel never established.
        let (h, k, _) = folded();
        let mut hit = search(&k, &h, &Query::visible("pair of notes")).expect("search").found.remove(0);
        let mut rewritten = h.clone();
        let carried: Vec<Authored> = rewritten.carry_all();
        rewritten.rewrite(&carried).expect("rewritten");
        hit.address.epoch = rewritten.epoch();
        assert_eq!(
            recheck(&k, &rewritten, &hit),
            Freshness::Unverifiable(ProjectionError::StaleEpoch {
                expected: k.state().epoch,
                found: rewritten.epoch(),
            })
        );
    }

    #[test]
    fn a_summary_hit_is_not_fresh_against_a_diverged_history() {
        // The summary bytes are the kernel's own record of the fold, so nothing in
        // the projection moves when the host's history diverges. Reporting `Fresh`
        // there would call a hit current against a pair that no longer binds.
        let (h, k, block) = folded();
        let hit = search(&k, &h, &Query::behind_summary(block, "alpha")).expect("search").found.remove(0);
        let mut diverged = h.clone();
        assert!(diverged.inject_host_content_deviation(MsgId(1), "alpha reply"));
        assert_eq!(diverged.rev(), h.rev(), "the host diverged without advancing the revision");
        assert_eq!(
            recheck(&k, &diverged, &hit),
            Freshness::Unbound(BindError::PrefixDiverged { at: 0 })
        );
    }

    #[test]
    fn a_behind_summary_hit_is_not_fresh_against_a_diverged_history() {
        // Same defect through the other scope: a source hit quotes the sources the
        // kernel recorded at fold time, which are not re-read from the history.
        let (h, k, block) = folded();
        let hit = search(&k, &h, &Query::behind_summary(block, "beta")).expect("search").found.remove(0);
        assert_eq!(hit.status, Status::Source);
        let mut diverged = h.clone();
        assert!(diverged.inject_host_content_deviation(MsgId(2), "beta retort"));
        assert_eq!(
            recheck(&k, &diverged, &hit),
            Freshness::Unbound(BindError::PrefixDiverged { at: 1 })
        );
    }

    #[test]
    fn an_append_still_leaves_a_summary_hit_fresh() {
        // The binding fence must not turn ordinary growth into a verdict: an append
        // leaves the prefix intact, so the hit stays current.
        let (h, k, block) = folded();
        let hit = search(&k, &h, &Query::behind_summary(block, "alpha")).expect("search").found.remove(0);
        let mut grown = h.clone();
        grown.append("delta tail");
        assert_eq!(recheck(&k, &grown, &hit), Freshness::Fresh);
    }

    #[test]
    fn a_summary_hit_quotes_the_anchor_the_projection_shows() {
        // The anchor in a block hit is the order token the render plan emitted for
        // that summary, read from the projection rather than looked up a second way
        // that could disagree with, or fail for, a block that plainly exists.
        let (h, k, block) = folded();
        let rendered = k.render(&h).expect("render");
        let expected = rendered
            .iter()
            .find_map(|item| match item {
                Rendered::Summary { block: shown, at, .. } if *shown == block => Some(*at),
                _ => None,
            })
            .expect("the summary is shown");
        let visible = search(&k, &h, &Query::visible("pair of notes")).expect("search");
        let behind = search(&k, &h, &Query::behind_summary(block, "alpha")).expect("search");
        for hit in visible.found.iter().chain(behind.found.iter()) {
            assert_eq!(
                hit.address.target,
                Target::Block { id: block, anchor: expected, summary_version: 0 },
                "a hit must quote the token the projection showed"
            );
        }
    }

    #[test]
    fn two_blocks_that_share_an_anchor_are_disclosed_at_distinct_positions() {
        // Provenance order is not a position. Two blocks may begin at the same
        // message, and discovery must still report where each one is printed, so a
        // caller that saw two hits can tell them apart without reading the renderer.
        let h = history(&["alpha", "beta", "gamma", "delta", "epsilon", "zeta"]);
        let mut k = Kernel::new(&h);

        // A stands for the first and third messages and starts at the first.
        let view = k.issue_view(&h).expect("view");
        let sources: Vec<MsgRef> =
            [0usize, 2].iter().map(|&i| k.view(view).unwrap().msg_ref_at(i).unwrap()).collect();
        let dispositions: Vec<Disposition> = h
            .items()
            .iter()
            .enumerate()
            .map(|(i, m)| if i == 0 || i == 2 { Disposition::cover(m.id, 0) } else { Disposition::retain(m.id) })
            .collect();
        let op = Op::Fold { sources, children: vec![], summary: "shared anchor one".to_string(), tier: 1 };
        let a = commit(&mut k, &h, 1, view, vec![op], dispositions)[0];

        // Withdrawing the first message leaves A anchored where it was and printing
        // at the third message instead.
        let view = k.issue_view(&h).expect("view");
        let dispositions: Vec<Disposition> = h
            .items()
            .iter()
            .enumerate()
            .map(|(i, m)| if i == 0 { Disposition::retain(m.id) } else { Disposition::carry(m.id) })
            .collect();
        commit(&mut k, &h, 2, view, vec![], dispositions);

        // B folds the first two messages, so it begins at the same message A does.
        let view = k.issue_view(&h).expect("view");
        let sources: Vec<MsgRef> =
            [0usize, 1].iter().map(|&i| k.view(view).unwrap().msg_ref_at(i).unwrap()).collect();
        let dispositions: Vec<Disposition> = h
            .items()
            .iter()
            .enumerate()
            .map(|(i, m)| match i {
                0 | 1 => Disposition::cover(m.id, 0),
                2 => Disposition::carry(m.id),
                _ => Disposition::retain(m.id),
            })
            .collect();
        let op = Op::Fold { sources, children: vec![], summary: "shared anchor two".to_string(), tier: 1 };
        let b = commit(&mut k, &h, 3, view, vec![op], dispositions)[0];

        let rendered = k.render(&h).expect("render");
        let shown = |block: BlockId| {
            rendered
                .iter()
                .find_map(|item| match item {
                    Rendered::Summary { block: other, at, .. } if *other == block => Some(*at),
                    _ => None,
                })
                .expect("the summary is shown")
        };
        assert_eq!(shown(a), h.items()[2].seq, "A prints where it now covers");
        assert_eq!(shown(b), h.items()[0].seq, "B prints where it now covers");

        let hits = search(&k, &h, &Query::visible("shared anchor")).expect("search");
        let mut anchors: Vec<(BlockId, Seq)> = hits
            .found
            .iter()
            .map(|hit| match &hit.address.target {
                Target::Block { id, anchor, .. } => (*id, *anchor),
                other => panic!("expected a block hit, got {other:?}"),
            })
            .collect();
        anchors.sort_by_key(|(_, anchor)| anchor.0);
        assert_eq!(
            anchors,
            vec![(b, h.items()[0].seq), (a, h.items()[2].seq)],
            "one shared provenance anchor, two distinct emitted positions"
        );
        let shown_a = shown(a);
        let shown_b = shown(b);
        assert_eq!(
            inspect(&k, &h, a).expect("inspection").address.target,
            Target::Block { id: a, anchor: shown_a, summary_version: 0 }
        );
        assert_eq!(
            inspect(&k, &h, b).expect("inspection").address.target,
            Target::Block { id: b, anchor: shown_b, summary_version: 0 }
        );
    }

    /// A child folded into a parent: the child is retired as `Consumed(parent)`.
    fn nested() -> (History, Kernel, BlockId, BlockId) {
        let h = history(&["alpha open", "beta detail", "gamma detail", "delta close", "epsilon tail"]);
        let mut k = Kernel::new(&h);
        let child = fold(&mut k, &h, 1, (1, 2), "pair of details");
        let view = k.issue_view(&h).expect("view");
        let refs: Vec<_> =
            [0usize, 3, 4].iter().map(|&i| k.view(view).unwrap().msg_ref_at(i).unwrap()).collect();
        let dispositions: Vec<Disposition> = h
            .items()
            .iter()
            .enumerate()
            .map(|(i, m)| if (1..=2).contains(&i) { Disposition::carry(m.id) } else { Disposition::cover(m.id, 0) })
            .collect();
        let op = Op::Fold { sources: refs, children: vec![child], summary: "rolled up".to_string(), tier: 2 };
        let blocks = commit(&mut k, &h, 2, view, vec![op], dispositions);
        (h, k, child, blocks[0])
    }

    #[test]
    fn an_inspection_that_the_projection_shows_carries_the_summary_hit() {
        let (h, k, block) = folded();
        let inspection = inspect(&k, &h, block).expect("inspection");
        assert_eq!(inspection.disclosure, Disclosure::Shown);
        assert_eq!(inspection.tier, 1);
        assert_eq!(inspection.covers, vec![MsgId(1), MsgId(2)]);
        assert_eq!(inspection.children, Vec::new());
        assert_eq!(inspection.depths, vec![Depth::OneTierUp, Depth::Full]);
        let hit = inspection.hit.clone().expect("a shown block carries its hit");
        assert_eq!(hit.status, Status::Summarised);
        assert_eq!(hit.text, "pair of notes");
        assert_eq!(
            inspection.address.target,
            Target::Block { id: block, anchor: Seq(1), summary_version: 0 },
            "the anchor is the block's first source and the version is its refold count"
        );
        assert_eq!(hit.address, inspection.address);
    }

    #[test]
    fn a_block_the_projection_does_not_show_is_inspected_without_its_summary() {
        let (h, mut k, block) = folded();
        let view = k.issue_view(&h).expect("view");
        let withdrawn: Vec<Disposition> = h.items().iter().map(|m| Disposition::retain(m.id)).collect();
        let blocks = commit(&mut k, &h, 2, view, vec![], withdrawn);
        assert!(blocks.is_empty(), "a disposition-only commit allocates no block");
        let inspection = inspect(&k, &h, block).expect("inspection");
        assert_eq!(inspection.disclosure, Disclosure::Hidden);
        assert_eq!(inspection.hit, None);
        assert_eq!(inspection.covers, vec![MsgId(1), MsgId(2)], "structure survives, material does not");
        assert_eq!(inspection.tier, 1, "the tier is structure, not material");
        assert_eq!(
            inspection.depths,
            Vec::new(),
            "no depth is reachable for a block the search path refuses"
        );
        assert_eq!(
            inspection.address.target,
            Target::Block { id: block, anchor: Seq(1), summary_version: 0 },
            "the anchor is the block's own first source, never a default token"
        );
    }

    #[test]
    fn an_inspection_quotes_the_slot_while_one_is_emitted() {
        let h = history(&["alpha request", "beta answer", "gamma aside", "delta close"]);
        let mut k = Kernel::new(&h);
        let block = fold(&mut k, &h, 1, (0, 2), "three notes");

        let shown = inspect(&k, &h, block).expect("inspection");
        assert_eq!(
            shown.address.target,
            Target::Block { id: block, anchor: Seq(1), summary_version: 0 },
            "the summary stands at its first covered message"
        );

        // Withdraw only the first cover: the block is still shown, one slot later.
        let view = k.issue_view(&h).expect("view");
        let partial: Vec<Disposition> = h
            .items()
            .iter()
            .map(|m| if m.id == MsgId(1) { Disposition::retain(m.id) } else { Disposition::carry(m.id) })
            .collect();
        commit(&mut k, &h, 2, view, vec![], partial);

        let moved = inspect(&k, &h, block).expect("inspection");
        assert_eq!(moved.disclosure, Disclosure::Shown);
        assert_eq!(
            moved.address.target,
            Target::Block { id: block, anchor: Seq(2), summary_version: 0 },
            "a shown block is reported where the projection emits it, not where its provenance starts"
        );
    }

    #[test]
    fn an_inspection_keeps_the_anchor_when_the_projection_stops_showing_the_block() {
        // The fallback this pins is only reachable while nothing is emitted; the
        // companion test above pins the slot a shown block quotes.
        let (h, mut k, block) = folded();
        let shown = inspect(&k, &h, block).expect("inspection");
        let view = k.issue_view(&h).expect("view");
        let withdrawn: Vec<Disposition> = h.items().iter().map(|m| Disposition::retain(m.id)).collect();
        commit(&mut k, &h, 2, view, vec![], withdrawn);
        let hidden = inspect(&k, &h, block).expect("inspection");
        assert_eq!(hidden.disclosure, Disclosure::Hidden);
        assert_eq!(
            hidden.address.target, shown.address.target,
            "the anchor names where the block stands, so losing the slot does not move it"
        );
    }

    #[test]
    fn inspecting_a_block_that_is_not_accepted_names_it() {
        let (h, k, _block) = folded();
        assert_eq!(inspect(&k, &h, BlockId(99)), Err(Error::Unknown { block: BlockId(99) }));
    }

    #[test]
    fn a_retired_block_is_reported_as_a_retirement_not_as_material() {
        let (h, mut k, block) = folded();
        unfold(&mut k, &h, 2, block);
        assert_eq!(
            inspect(&k, &h, block),
            Err(Error::Unavailable { block, retirement: Retirement::Unfolded })
        );
    }

    #[test]
    fn a_consumed_child_reports_its_parent_as_its_retirement() {
        let (h, k, child, parent) = nested();
        assert_eq!(
            inspect(&k, &h, child),
            Err(Error::Unavailable { block: child, retirement: Retirement::Consumed(parent) })
        );
    }

    #[test]
    fn a_parent_records_the_child_it_consumed() {
        let (h, k, child, parent) = nested();
        let inspection = inspect(&k, &h, parent).expect("inspection");
        assert_eq!(inspection.children, vec![child]);
        assert_eq!(inspection.tier, 2);
        assert_eq!(
            inspection.covers,
            vec![MsgId(1), MsgId(2), MsgId(3), MsgId(4), MsgId(5)],
            "coverage is recorded transitively"
        );
    }

    #[test]
    fn inspection_is_a_read_that_mints_nothing() {
        let (h, k, block) = folded();
        let before = k.state().clone();
        let next_view = k.state().next_view;
        let inspection = inspect(&k, &h, block).expect("inspection");
        assert!(inspection.hit.is_some());
        assert_eq!(*k.state(), before);
        assert_eq!(k.state().next_view, next_view, "asking mints no view id");
    }

    #[test]
    fn an_inspection_hit_ages_like_any_other_hit() {
        let (h, mut k, block) = folded();
        let hit = inspect(&k, &h, block).expect("inspection").hit.expect("a shown block carries its hit");
        assert_eq!(recheck(&k, &h, &hit), Freshness::Fresh);
        restore(&mut k, &h, 2, block);
        refold(&mut k, &h, 3, block, "pair of notes, revised");
        assert_eq!(
            recheck(&k, &h, &hit),
            Freshness::Stale(StaleReason::SummaryReplaced { block, was: 0, now: 1 })
        );
    }

    #[test]
    fn inspection_refuses_a_history_that_does_not_bind() {
        let (h, k, block) = folded();
        let mut diverged = h.clone();
        assert!(diverged.inject_host_content_deviation(MsgId(1), "alpha reply"));
        assert_eq!(diverged.rev(), h.rev());
        assert_eq!(inspect(&k, &diverged, block), Err(Error::Unbound(BindError::PrefixDiverged { at: 0 })));
    }

    #[test]
    fn an_unreconciled_rewrite_cannot_be_inspected() {
        let (h, k, block) = folded();
        let carried = h.carry_all();
        let mut rewritten = h.clone();
        rewritten.rewrite(&carried).expect("rewritten");
        assert_eq!(
            inspect(&k, &rewritten, block),
            Err(Error::Unrenderable(ProjectionError::StaleEpoch {
                expected: Epoch(1),
                found: rewritten.epoch(),
            }))
        );
    }

    #[test]
    fn a_status_describes_the_rendered_projection() {
        let (h, k, _block) = folded();
        let reported = status(&k, &h).expect("status");
        assert_eq!(reported.projection_slots, 2, "one summary and the message after it");
        assert_eq!(
            reported.blocks,
            BlockCounts { shown: 1, hidden: 0, retired_unfolded: 0, retired_consumed: 0, retired_decomposed: 0, retired_invalidated: 0 }
        );
        assert_eq!(reported.tiers, vec![(1, 1)]);
        let (store, incarnation) = k.identity();
        assert_eq!(
            reported.address,
            StatusAddress {
                store,
                incarnation,
                epoch: Epoch(1),
                history_rev: h.rev(),
                kernel_rev: k.state().kernel_rev,
            },
            "the status names the generation it counted, not the one it was asked in"
        );
    }

    #[test]
    fn an_empty_projection_has_nothing_to_count() {
        let h = History::new();
        let k = Kernel::new(&h);
        let reported = status(&k, &h).expect("status");
        assert_eq!(reported.projection_slots, 0);
        assert_eq!(reported.blocks, BlockCounts::default());
        assert!(reported.tiers.is_empty(), "no rung is invented for an absent tier");
    }

    #[test]
    fn a_hidden_block_is_counted_as_structure_not_material() {
        let (h, mut k, _block) = folded();
        let view = k.issue_view(&h).expect("view");
        let retained: Vec<Disposition> = h.items().iter().map(|m| Disposition::retain(m.id)).collect();
        assert!(commit(&mut k, &h, 2, view, vec![], retained).is_empty());
        let reported = status(&k, &h).expect("status");
        assert_eq!(
            reported.blocks,
            BlockCounts { shown: 0, hidden: 1, retired_unfolded: 0, retired_consumed: 0, retired_decomposed: 0, retired_invalidated: 0 }
        );
        assert_eq!(reported.projection_slots, 3, "the withdrawn block prints its messages verbatim");
        assert_eq!(reported.tiers, vec![(1, 1)], "a hidden block is still accepted structure");
    }

    #[test]
    fn a_consumed_child_is_counted_retired_not_listed_as_a_block() {
        let (h, k, _parent, _child) = nested();
        let reported = status(&k, &h).expect("status");
        assert_eq!(reported.projection_slots, 1, "everything sits inside the parent summary");
        assert_eq!(
            reported.blocks,
            BlockCounts { shown: 1, hidden: 0, retired_unfolded: 0, retired_consumed: 1, retired_decomposed: 0, retired_invalidated: 0 }
        );
        assert_eq!(reported.tiers, vec![(2, 1)], "the consumed child's rung is gone with it");
    }

    #[test]
    fn an_unfolded_block_retires_its_rung() {
        let (h, mut k, block) = folded();
        unfold(&mut k, &h, 2, block);
        let reported = status(&k, &h).expect("status");
        assert_eq!(reported.projection_slots, 3, "unfolding brings the messages back");
        assert_eq!(
            reported.blocks,
            BlockCounts { shown: 0, hidden: 0, retired_unfolded: 1, retired_consumed: 0, retired_decomposed: 0, retired_invalidated: 0 }
        );
        assert!(reported.tiers.is_empty());
    }

    #[test]
    fn the_tiers_are_reported_in_ascending_order_not_creation_order() {
        // The blocks are created deepest-first, so `BTreeMap<BlockId, Block>` visits
        // tier 2 before tier 1: passing without the sort would report the rungs in
        // the order they were allocated.
        let h = history(&["alpha", "beta", "gamma", "delta"]);
        let mut k = Kernel::new(&h);
        let deeper = fold_at_tier(&mut k, &h, 1, (2, 3), "second rung", 2);
        let view = k.issue_view(&h).expect("view");
        let op = {
            let issued = k.view(view).expect("issued view");
            Op::FoldRange {
                range: FoldRange {
                    start: issued.msg_ref_at(0).expect("start ref").into(),
                    end: issued.msg_ref_at(1).expect("end ref").into(),
                },
                children: vec![],
                summary: "first rung".to_string(),
                tier: 1,
            }
        };
        // The deeper block keeps its coverage: carrying is what stops a second fold
        // from silently withdrawing the summary the first one already stands for.
        let dispositions: Vec<Disposition> = h
            .items()
            .iter()
            .enumerate()
            .map(|(i, m)| if i <= 1 { Disposition::cover(m.id, 0) } else { Disposition::carry(m.id) })
            .collect();
        let shallower = commit(&mut k, &h, 2, view, vec![op], dispositions);
        assert_eq!(shallower.len(), 1);
        assert_ne!(shallower[0], deeper);

        let reported = status(&k, &h).expect("status");
        assert_eq!(reported.projection_slots, 2, "two summaries, no verbatim message");
        assert_eq!(
            reported.blocks,
            BlockCounts { shown: 2, hidden: 0, retired_unfolded: 0, retired_consumed: 0, retired_decomposed: 0, retired_invalidated: 0 }
        );
        assert_eq!(reported.tiers, vec![(1, 1), (2, 1)], "rungs ascend, one block each");
    }

    #[test]
    fn status_refuses_a_history_that_does_not_bind() {
        let (h, k, _block) = folded();
        let mut diverged = h.clone();
        assert!(diverged.inject_host_content_deviation(MsgId(1), "alpha reply"));
        assert_eq!(diverged.rev(), h.rev());
        assert_eq!(status(&k, &diverged), Err(Error::Unbound(BindError::PrefixDiverged { at: 0 })));
    }

    #[test]
    fn an_unreconciled_rewrite_has_no_status() {
        let (h, k, _block) = folded();
        let carried = h.carry_all();
        let mut rewritten = h.clone();
        rewritten.rewrite(&carried).expect("rewritten");
        assert_eq!(
            status(&k, &rewritten),
            Err(Error::Unrenderable(ProjectionError::StaleEpoch {
                expected: Epoch(1),
                found: rewritten.epoch(),
            }))
        );
    }

    #[test]
    fn status_is_a_read_that_mints_nothing() {
        let (h, k, _block) = folded();
        let before = k.state().clone();
        let next_view = k.state().next_view;
        let _ = status(&k, &h).expect("status");
        assert_eq!(*k.state(), before, "status reads accepted state and changes none of it");
        assert_eq!(k.state().next_view, next_view, "asking mints no view id");
    }
}
