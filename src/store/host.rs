//! The durable host: [`crate::journal::Host`] with the log replaced by a file.
//!
//! The protocol is unchanged — one committed state at a time, the commit order is
//! the only authority — so this type exists to answer a narrower question: which
//! order do the *steps* have to happen in for that protocol to survive a crash?
//! Three rules, each of which is the difference between a refusal and a lie:
//!
//! * The kernel is staged, never mutated in place. An accept that fails — for any
//!   reason, including a store failure — leaves the in-memory kernel at the last
//!   durable revision, so the process and the file never disagree about what is
//!   durable.
//! * Only the next revision may become durable. Two different states claiming one
//!   revision would make the file's order meaningless, so the gate refuses a
//!   candidate that does not follow the last durable one.
//! * Recovery never writes. It reads the file, hands the records to the identity
//!   contract, and only then opens for append; a recovery path that repaired the
//!   file first could destroy the evidence it was deciding about.
//!
//! [`DurableHost`] deliberately does not wrap [`crate::journal::Host`]. Routing
//! through it would keep a second, in-memory log that is either the same as the
//! file (redundant state that can drift) or authoritative (a second durability
//! authority), and neither is a good answer for a type whose job is to make the
//! file the log.

use std::path::Path;

use crate::history::History;
use crate::identity::RecoveryPoint;
use crate::journal::{DurabilityError, RecoverError};
use crate::kernel::{AcceptOutcome, Fault, Kernel, Prepared, Reconciliation, State};
use crate::{CommitRev, Incarnation, RollbackSeq, StoreId};

use super::file::{Compaction, Journal};
use super::floor::{FloorError, FloorFile};
use super::StoreError;

/// A host whose log is a journal file.
///
/// The fields are public for the same reason `Host`'s are: a host assembles and
/// decides. The supported paths are [`DurableHost::accept`],
/// [`DurableHost::reconcile`] and [`DurableHost::recover`]; appending to
/// `journal` directly would write a state the kernel never accepted, and replacing
/// `kernel` by hand would bypass both the durability gate and identity fencing.
pub struct DurableHost {
    pub journal: Journal,
    pub kernel: Kernel,
    pub history: History,
}

/// Why a durable accept or reconcile did not happen.
///
/// [`Rejected`](DurableError::Rejected) is the kernel saying no to the proposal,
/// [`NotDurable`](DurableError::NotDurable) is the commit gate refusing a
/// revision, and [`Store`](DurableError::Store) is the file refusing to hold the
/// bytes. The third is new relative to `HostError` because there was no file to
/// fail before; keeping it separate means a caller can retry I/O without
/// re-preparing a proposal the kernel already accepted once.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DurableError {
    Rejected(Fault),
    NotDurable(DurabilityError),
    Store(StoreError),
}

impl From<Fault> for DurableError {
    fn from(fault: Fault) -> DurableError {
        DurableError::Rejected(fault)
    }
}

impl From<DurabilityError> for DurableError {
    fn from(error: DurabilityError) -> DurableError {
        DurableError::NotDurable(error)
    }
}

impl From<StoreError> for DurableError {
    fn from(error: StoreError) -> DurableError {
        DurableError::Store(error)
    }
}

impl std::fmt::Display for DurableError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DurableError::Rejected(fault) => write!(f, "proposal rejected: {:?}", fault),
            DurableError::NotDurable(error) => write!(f, "not durable: {:?}", error),
            DurableError::Store(error) => write!(f, "{}", error),
        }
    }
}

impl std::error::Error for DurableError {}

impl DurableHost {
    /// Create the journal file and commit the bootstrap state as its first pair.
    ///
    /// The journal is created before the kernel is built, and the pair is only
    /// written once the kernel exists, so a crash in between leaves a
    /// preamble-only file. Recovering that file is
    /// [`crate::journal::RecoverError::Empty`] — the fail-closed answer, because a
    /// bootstrap that never committed is indistinguishable from one that never
    /// ran. The caller decides whether to try again; this type does not guess.
    pub fn bootstrap(
        path: &Path,
        store: StoreId,
        history: History,
        incarnation: Incarnation,
    ) -> Result<DurableHost, StoreError> {
        let mut journal = Journal::create(path, store)?;
        let kernel = Kernel::with_identity(store, incarnation, &history);
        // No gate here. `Kernel::with_identity` seeds an empty block map and spends
        // only the given incarnation, so this state passes `validate_provenance` by
        // construction; every candidate a caller can hand over passes
        // `journal::check_candidate` in `durably_record`. If `with_identity` ever
        // seeded blocks, the skip would stop being safe.
        journal.append(kernel.state())?;
        Ok(DurableHost { journal, kernel, history })
    }

    /// Recover from the file under an explicit identity contract.
    ///
    /// The identity work is delegated to [`crate::identity::recover`] rather than
    /// repeated here: store namespace, lifetime freshness, rollback floor and the
    /// history binding are one contract, and a second implementation of it would
    /// be a second answer to the same question.
    ///
    /// Nothing is written before the host is returned. The file is read, the
    /// records become a `Log`, the identity contract decides, and only then is the
    /// file opened for appending — and opening for append does not modify a byte.
    pub fn recover(
        path: &Path,
        point: RecoveryPoint,
        history: History,
        incarnation: Incarnation,
    ) -> Result<DurableHost, super::OpenError> {
        // The streamed scan keeps one state, not the whole history: a store with a
        // million commits recovers in the memory one state needs.
        let latest = Journal::read_latest(path, point.store)?;
        let state = latest.state.ok_or(RecoverError::Empty)?;
        let kernel = crate::identity::recover_state(point, &history, state, incarnation)?;
        let journal = Journal::open_for_append(path, kernel.state().store)?;
        Ok(DurableHost { journal, kernel, history })
    }

    /// Replace the journal with a single committed pair holding the current state.
    ///
    /// Compaction moves bytes, not state: the kernel keeps the exact state it
    /// already holds, the revision does not move, and the rollback floor keeps its
    /// value. What changes is how much history has to be read to reach that state.
    ///
    /// Refused when the journal is poisoned or when its durable tip is not the
    /// state the kernel holds (`StoreError::NotTheTip`): a checkpoint of any other
    /// state would either drop an acknowledged commit or claim a revision the file
    /// never made durable.
    pub fn compact(&mut self) -> Result<Compaction, DurableError> {
        let tip = self.kernel.state().clone();
        Ok(self.journal.compact(&tip)?)
    }

    /// The point to persist outside the journal now that this state is durable.
    ///
    /// Same answer as [`crate::journal::Host::recovery_point`]: namespace plus
    /// position, never the lifetime, because a persisted incarnation is the one
    /// value that must not be reused.
    ///
    /// What it reports is the position that is durable *now*, so handing it back to
    /// [`DurableHost::recover`] re-derives the fence from the state it judges and
    /// can never report a rollback. The value is usable as a fence only once it is
    /// written outside the journal — [`DurableHost::persist_floor`] — because that
    /// copy survives the restore that removes the commits it counted.
    pub fn recovery_point(&self) -> RecoveryPoint {
        RecoveryPoint {
            store: self.journal.store(),
            rollback_floor: Some(self.floor_value()),
        }
    }

    /// Write the current durable position to `floor`.
    ///
    /// Only meaningful after a commit, which is why it is not called from
    /// [`DurableHost::accept`] itself: the floor protects against a stale restore,
    /// and a floor ahead of the journal would refuse a restore that lost nothing.
    /// Because `kernel` is only replaced after the append succeeded, the value
    /// written here is always one the file already holds.
    pub fn persist_floor(&self, floor: &FloorFile) -> Result<RollbackSeq, FloorError> {
        if floor.store() != self.journal.store() {
            return Err(FloorError::ForeignStore { expected: self.journal.store(), found: floor.store() });
        }
        let seq = self.floor_value();
        floor.advance(seq)?;
        Ok(seq)
    }

    /// The durability gate: refuse anything but the next revision, then append the
    /// pair. Only after the file holds both frames does the caller publish the
    /// staged kernel.
    pub fn durably_record(&mut self, candidate: &State) -> Result<CommitRev, DurableError> {
        let last = self.journal.last_commit_rev().ok_or(DurabilityError::NoCommittedState)?;
        let next = last.0 + 1;
        if candidate.commit_rev.0 != next {
            return Err(DurabilityError::NotNextCommit { last: last.0, candidate: candidate.commit_rev.0 }.into());
        }
        // Recovery validates the graph it reads back (`State::validate_provenance`),
        // so the write side must apply the same rule: a state recovery refuses must
        // never become the only durable copy. Both recorders share the gate.
        crate::journal::check_candidate(candidate)?;
        Ok(self.journal.append(candidate)?)
    }

    /// Accept, then persist. `None` means nothing new became durable.
    ///
    /// Mirrors [`crate::journal::Host::accept`] step for step, including the
    /// `debug_assert` on a state change that moved no revision: a mutation that
    /// forgot to bump the revision would skip the durability gate silently, and
    /// that is a bug to catch in tests, not a case to handle at runtime.
    pub fn accept(&mut self, prepared: &Prepared) -> Result<(AcceptOutcome, Option<CommitRev>), DurableError> {
        let before = self.kernel.state().commit_rev;
        let mut staged = self.kernel.clone();
        let outcome = staged.accept(&self.history, prepared)?;
        if staged.state().commit_rev == before {
            debug_assert!(
                staged.state() == self.kernel.state(),
                "accept changed the state without advancing the commit revision"
            );
            return Ok((outcome, None));
        }
        let durable = self.durably_record(staged.state())?;
        self.kernel = staged;
        Ok((outcome, Some(durable)))
    }

    /// Reconcile an explicit rewrite and persist the resulting binding.
    ///
    /// A rejection (the history has not opened a new epoch) is a kernel decision,
    /// not a durability failure, so nothing is written and the caller sees
    /// `None` — the same shape as `Host::reconcile`.
    pub fn reconcile(&mut self) -> Result<(Reconciliation, Option<CommitRev>), DurableError> {
        let mut staged = self.kernel.clone();
        let outcome = staged.reconcile(&self.history);
        if matches!(outcome, Reconciliation::Rejected(_)) {
            return Ok((outcome, None));
        }
        let durable = self.durably_record(staged.state())?;
        self.kernel = staged;
        Ok((outcome, Some(durable)))
    }

    fn floor_value(&self) -> RollbackSeq {
        RollbackSeq(self.kernel.state().commit_rev.0)
    }
}
