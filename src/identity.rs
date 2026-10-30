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
//! then re-identifies it — dropping every capability the dead lifetime issued.
//! Recovery writes nothing: the log it read is left exactly as it was found.

use crate::history::History;
use crate::journal::{Host, Log, RecoverError};
use crate::kernel::{Fault, Kernel};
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
/// caller handed back the very lifetime it claims to have abandoned).
pub fn check(
    point: &RecoveryPoint,
    recovered: &Kernel,
    incarnation: Incarnation,
) -> Result<(), RecoverError> {
    let state = recovered.state();
    if state.store != point.store {
        return Err(RecoverError::ForeignStore { expected: point.store, found: state.store });
    }
    if state.incarnation == incarnation {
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
/// Blocks, accounting, the committed binding and the accepted-proposal ledger
/// survive: they describe *accepted history*, not a capability. Views and render
/// views do not survive: every one of them was issued by a lifetime that is over,
/// so reusing them would hand a dead instruction a live authority. `next_view` is
/// not reset — the recovered cursor is honoured — but view ids issued after the
/// last commit were never durable, so a recovered allocator may legitimately hand
/// out a number the dead lifetime had already used. Unique *authority* comes from
/// the incarnation tag, not from this cursor.
pub fn adopt(kernel: Kernel, incarnation: Incarnation) -> Result<Kernel, RecoverError> {
    let mut state = kernel.state().clone();
    state.incarnation = incarnation;
    state.views.clear();
    state.rendered.clear();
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
    let recovered = Log::recovered_kernel(&log)?;
    check(&point, &recovered, incarnation)?;
    let kernel = adopt(recovered, incarnation)?;
    kernel.check_binding(&history).map_err(|e| RecoverError::InvalidState(Fault::Bind(e)))?;
    Ok(Host { kernel, history, log })
}
