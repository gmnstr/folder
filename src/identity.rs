//! Recovery identity: what a restored state may claim about being current.
//!
//! Two questions were historically answered by one value, and that is the defect
//! this module removes. A capability must be rejected when it belongs to a
//! lifetime that is over (uniqueness), and a host must be able to tell that the
//! state it recovered is older than something it already observed (monotonicity).
//! A single per-recovery counter cannot do both: deriving uniqueness from
//! remembered state lets a self-consistent restore resurrect instructions that
//! were already abandoned, because the restored record agrees with itself.
//!
//! So the identity is split along the line of what evidence each question needs:
//!
//! * [`StoreId`] names the host namespace. Two stores never share capabilities.
//! * [`Incarnation`] names one host lifetime. It is supplied by the host, never
//!   derived, never incremented, and never persisted for reuse.
//! * [`RollbackSeq`] is a monotone durable position with an externally supplied
//!   floor. It is the only value allowed to be compared for freshness.
//!
//! The rule that follows, and the one every check below encodes: nothing that
//! must be unique may be restored, and nothing that must be restored may be
//! treated as evidence of freshness. Recovery therefore adopts the recovered
//! compatibility state verbatim, checks it against the caller's floor, and only
//! then re-identifies it — fencing every capability the dead lifetime issued
//! without deleting any of them. Recovery writes nothing: the log it read is left
//! exactly as it was found.

use crate::history::History;
use crate::journal::{Host, Log, RecoverError};
use crate::kernel::{Fault, Kernel, State};
use crate::{Incarnation, RollbackSeq, StoreId};

/// What a host persists outside the journal to be able to say, after a restart,
/// which state it is willing to accept. The floor is optional because a host that
/// only wants fencing (never stale capabilities) does not need monotonicity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecoveryPoint {
    pub store: StoreId,
    pub rollback_floor: Option<RollbackSeq>,
}

impl RecoveryPoint {
    pub fn new(store: StoreId, rollback_floor: Option<RollbackSeq>) -> RecoveryPoint {
        RecoveryPoint { store, rollback_floor }
    }

    /// A point that fences on identity only.
    pub fn fencing_only(store: StoreId) -> RecoveryPoint {
        RecoveryPoint { store, rollback_floor: None }
    }
}

/// Decide whether the recovered state may be adopted into `incarnation`.
///
/// Order matters and is the same order capability validation uses: store, then
/// lifetime, then position. A foreign store is reported before anything else
/// because nothing inside it is ours to reason about; an identity reuse is
/// reported before the floor because reuse is the stronger contradiction (the
/// caller handed back a lifetime this store has already abandoned, so the
/// capabilities that lifetime issued would validate again).
///
/// The check is against every lifetime the recovered state has recorded as spent,
/// not only the one it is currently wearing. Comparing with `state.incarnation`
/// alone would accept an older lifetime after one intervening recovery, which is
/// exactly the revival A8 and I1 forbid.
///
/// [`recover`] can only run this check after the log has yielded a state, so a
/// foreign log that is also structurally invalid reports its shape failure
/// ([`RecoverError::InvalidState`]) rather than [`RecoverError::ForeignStore`].
/// That is a statement about the record, not about authority: no capability is
/// decided until this check has passed.
pub fn check(
    point: &RecoveryPoint,
    recovered: &Kernel,
    incarnation: Incarnation,
) -> Result<(), RecoverError> {
    let state = recovered.state();
    if state.store != point.store {
        return Err(RecoverError::ForeignStore { expected: point.store, found: state.store });
    }
    if state.spent.contains(&incarnation) {
        return Err(RecoverError::IdentityReuse { incarnation });
    }
    if let Some(floor) = point.rollback_floor {
        if state.commit_rev.0 < floor.0 {
            return Err(RecoverError::RollbackDetected {
                durable: RollbackSeq(state.commit_rev.0),
                floor,
            });
        }
    }
    Ok(())
}

/// Re-identify recovered state into a fresh lifetime.
///
/// Blocks, accounting, the committed binding, the accepted-proposal ledger and the
/// views themselves survive: they describe *accepted history*, not a capability.
/// The views stay loadable (recovery spec I10) but every `MsgRef` and `BlockRef`
/// inside them carries the dead lifetime, and `check_scope` runs before epoch,
/// view or content, so the refs fail `WrongIncarnation` while the view record stays
/// inspectable. `next_view` is not reset — the recovered cursor is honoured — but
/// view ids issued after the last commit were never durable, so a recovered
/// allocator may legitimately hand out a number the dead lifetime had already used.
/// Unique *authority* comes from the incarnation tag, not from this cursor.
///
/// Deliberately not public: adopting a lifetime is only safe after [`check`] has
/// refused every lifetime the store has spent, and this function cannot tell a
/// fresh lifetime from a spent one without the caller's [`RecoveryPoint`]. Making
/// it reachable would let any holder of a [`Kernel`] put a spent tag back on it and
/// revive that lifetime's capabilities, which is what A8 and I13 forbid; [`recover`]
/// is the supported way in.
///
/// The privacy is load-bearing and nothing else pins it, so this doctest does: it
/// compiles only while the function stays unexported.
///
/// ```compile_fail
/// let _adopt = folder_core::identity::adopt;
/// ```
fn adopt(kernel: Kernel, incarnation: Incarnation) -> Result<Kernel, RecoverError> {
    let mut state = kernel.state().clone();
    state.incarnation = incarnation;
    state.spent.insert(incarnation);
    Kernel::from_state(state).map_err(RecoverError::InvalidState)
}

/// Recover a host from durable records under an explicit identity contract.
///
/// The recovered record is the only authority: the returned kernel is rebuilt from
/// it, never merged with whatever the caller still had in memory.
pub fn recover(
    point: RecoveryPoint,
    history: History,
    log: Log,
    incarnation: Incarnation,
) -> Result<Host, RecoverError> {
    let state = log.recover()?;
    let kernel = recover_state(point, &history, state, incarnation)?;
    Ok(Host { kernel, history, log })
}

/// The identity half of recovery, from a state the store already recovered.
///
/// Split out because a file-backed host never builds a [`Log`]: it streams the
/// journal and adopts the last committed state directly. Both paths must run the
/// same checks in the same order, so they share this function rather than
/// reimplementing "adopt, but only after fencing" beside each other.
pub(crate) fn recover_state(
    point: RecoveryPoint,
    history: &History,
    state: State,
    incarnation: Incarnation,
) -> Result<Kernel, RecoverError> {
    let recovered = Kernel::from_state(state).map_err(RecoverError::InvalidState)?;
    check(&point, &recovered, incarnation)?;
    let kernel = adopt(recovered, incarnation)?;
    kernel.check_binding(history).map_err(|e| RecoverError::InvalidState(Fault::Bind(e)))?;
    Ok(kernel)
}
