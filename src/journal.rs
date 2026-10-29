//! Durable host/kernel binding: an append-only record log with a commit gate,
//! deterministic crash injection, and recovery that never yields a hybrid.
//!
//! This is an in-memory stand-in for a host journal. It models *ordered
//! append-only records with an atomic commit gate*; it does not model fsync,
//! rename ordering, block boundaries, real power loss or cross-process fencing.

use crate::history::History;
use crate::kernel::{AcceptOutcome, Fault, Kernel, Prepared, Reconciliation, RecoveryPoint, State};
use crate::{CommitRev, Incarnation, StoreId};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Candidate accepted state, written before the commit decision.
    Payload { state: State },
    /// Commit decision for the immediately preceding payload record.
    Commit { commit_rev: CommitRev },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub seq: u32,
    /// A record whose bytes were only partly appended before power loss.
    pub torn: bool,
    pub kind: Kind,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Log {
    pub records: Vec<Record>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecoverError {
    /// A commit decision without a preceding payload.
    OrphanCommit { at: usize, commit_rev: CommitRev },
    /// Payload/commit revision mismatch (e.g. payloads swapped between records).
    PayloadMismatch { at: usize, expected: CommitRev, found: CommitRev },
    /// Recovered state, or the candidate it was built from, is not self-consistent.
    InvalidState(Fault),
    /// The durable records belong to a different store than the caller's point.
    ForeignStore { expected: StoreId, found: StoreId },
    /// The recovered incarnation is below the floor the host persisted outside the
    /// log: an older log was restored over a newer one (rollback, backup restore).
    IncarnationRegressed { durable: Incarnation, floor: Incarnation },
    /// Nothing at all survived.
    Empty,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DurabilityError {
    /// No durable state exists to bind to.
    NoCommittedState,
    /// The candidate's commit revision does not follow the durable one, so two
    /// different states would claim the same revision.
    NotNextCommit { last: u64, candidate: u64 },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostError {
    Rejected(Fault),
    NotDurable(DurabilityError),
}

impl From<Fault> for HostError {
    fn from(f: Fault) -> HostError {
        HostError::Rejected(f)
    }
}

/// One record pair as classified by recovery.
enum Pair {
    /// A payload with no commit decision: an uncommitted candidate.
    Uncommitted,
    Committed { state: State, rev: u64 },
}

/// A damaged pair: the payload does not pair with the commit decision beside it.
fn mismatch(at: usize, expected: CommitRev, found: CommitRev) -> RecoverError {
    RecoverError::PayloadMismatch { at, expected, found }
}

impl From<DurabilityError> for HostError {
    fn from(d: DurabilityError) -> HostError {
        HostError::NotDurable(d)
    }
}

impl Log {
    pub fn new() -> Log {
        Log { records: Vec::new() }
    }

    pub fn last_commit_rev(&self) -> Option<CommitRev> {
        self.records.iter().rev().find_map(|r| match r.kind {
            Kind::Commit { commit_rev } => Some(commit_rev),
            Kind::Payload { .. } => None,
        })
    }

    pub fn push(&mut self, kind: Kind) -> usize {
        let seq = self.records.len() as u32;
        self.records.push(Record { seq, torn: false, kind });
        self.records.len() - 1
    }

    /// Simulate power loss after `n` records reached the medium.
    pub fn truncate_to(&mut self, n: usize) {
        let n = n.min(self.records.len());
        self.records.truncate(n);
    }

    /// Simulate a partly-written record at the *end* of the log.
    pub fn tear_last(&mut self) {
        if let Some(r) = self.records.last_mut() {
            r.torn = true;
        }
    }

    pub fn tear_at(&mut self, index: usize) {
        if let Some(r) = self.records.get_mut(index) {
            r.torn = true;
        }
    }

    pub fn remove(&mut self, index: usize) -> Option<Record> {
        if index < self.records.len() {
            Some(self.records.remove(index))
        } else {
            None
        }
    }

    pub fn swap_kind(&mut self, i: usize, j: usize) {
        assert_ne!(i, j);
        let (lo, hi) = if i < j { (i, j) } else { (j, i) };
        let (a, b) = self.records.split_at_mut(hi);
        std::mem::swap(&mut a[lo].kind, &mut b[0].kind);
    }

    /// Recover the last completely committed state.
    ///
    /// A torn record or a commit-less payload at the *tail* is an uncommitted
    /// candidate and is discarded. A torn record anywhere else, a payload that
    /// does not pair with its commit, or a commit with no payload is a damaged
    /// committed prefix: recovery fails closed instead of falling back.
    pub fn recover(&self) -> Result<State, RecoverError> {
        let mut last: Option<State> = None;
        let mut next_rev: Option<u64> = None;
        let mut i = 0usize;
        while i < self.records.len() {
            match self.record_pair(i, next_rev)? {
                Pair::Uncommitted => break,
                Pair::Committed { state, rev } => {
                    last = Some(state);
                    next_rev = Some(rev + 1);
                    i += 2;
                }
            }
        }
        let state = last.ok_or(RecoverError::Empty)?;
        Kernel::from_state(state.clone()).map_err(RecoverError::InvalidState)?;
        Ok(state)
    }

    /// Classify the records at `i` (and the one after) as a committed pair or an
    /// uncommitted candidate. Damage inside the committed prefix is an error.
    fn record_pair(&self, i: usize, next_rev: Option<u64>) -> Result<Pair, RecoverError> {
        let rec = &self.records[i];
        if rec.torn {
            // A torn record is only tolerable as part of the tail: either it is
            // the very last record, or its commit decision is (so the pair is an
            // uncommitted candidate). Anything else is damage inside a committed
            // prefix and must fail closed.
            return if self.torn_is_candidate(i) {
                Ok(Pair::Uncommitted)
            } else {
                Err(mismatch(i, CommitRev(next_rev.unwrap_or(0)), CommitRev(next_rev.unwrap_or(0))))
            };
        }
        let payload = match &rec.kind {
            Kind::Payload { state } => state,
            Kind::Commit { commit_rev } => {
                return Err(RecoverError::OrphanCommit { at: i, commit_rev: *commit_rev })
            }
        };
        let next = match self.records.get(i + 1) {
            // Payload alone at the end: the commit decision never landed.
            None => return Ok(Pair::Uncommitted),
            Some(next) => next,
        };
        self.classify_next(i, payload, next, next_rev)
    }

    /// Classify the record after a payload: either the commit decision that
    /// completes the pair, or an uncommitted candidate, or damage.
    fn classify_next(
        &self,
        i: usize,
        payload: &State,
        next: &Record,
        next_rev: Option<u64>,
    ) -> Result<Pair, RecoverError> {
        let before = CommitRev(next_rev.unwrap_or(payload.commit_rev.0));
        match (&next.kind, next.torn) {
            (Kind::Commit { commit_rev }, false) => {
                self.committed_pair(i, payload, *commit_rev, next_rev)
            }
            // A torn commit directly after this payload is an uncommitted tail
            // only when nothing follows it.
            (Kind::Commit { .. }, true) if self.records.len() - i == 2 => Ok(Pair::Uncommitted),
            _ => Err(mismatch(i, before, payload.commit_rev)),
        }
    }

    /// The payload and the commit decision must describe the same state, and
    /// commit revisions must be contiguous.
    fn committed_pair(
        &self,
        i: usize,
        payload: &State,
        commit_rev: CommitRev,
        next_rev: Option<u64>,
    ) -> Result<Pair, RecoverError> {
        if payload.commit_rev != commit_rev {
            return Err(mismatch(i, commit_rev, payload.commit_rev));
        }
        if let Some(n) = next_rev {
            if commit_rev.0 != n {
                return Err(mismatch(i, CommitRev(n), commit_rev));
            }
        }
        Ok(Pair::Committed { state: payload.clone(), rev: commit_rev.0 })
    }

    /// True when the torn record at `i` is the uncommitted tail rather than
    /// damage inside the committed prefix.
    fn torn_is_candidate(&self, i: usize) -> bool {
        let rest = self.records.len() - i;
        rest == 1 || (rest == 2 && matches!(self.records[i + 1].kind, Kind::Commit { .. }))
    }

    pub fn recovered_kernel(&self) -> Result<Kernel, RecoverError> {
        let state = self.recover()?;
        Kernel::from_state(state).map_err(RecoverError::InvalidState)
    }
}

/// Refuse recovered bytes that do not belong to this host, before any of them is
/// adopted.
///
/// The recovered records cannot testify about their own identity: a log restored
/// from another store, or an *older* log restored over this one, agrees with
/// itself in every counter it carries. Only the persisted point can tell.
fn check_recovery_identity(point: RecoveryPoint, state: &State) -> Result<(), RecoverError> {
    if state.store != point.store {
        return Err(RecoverError::ForeignStore { expected: point.store, found: state.store });
    }
    if state.incarnation < point.incarnation_floor {
        return Err(RecoverError::IncarnationRegressed {
            durable: state.incarnation,
            floor: point.incarnation_floor,
        });
    }
    Ok(())
}

/// Durable host + kernel binding. Exactly one committed state exists at a time,
/// and the log's commit order is the only authority on which state that is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Host {
    pub kernel: Kernel,
    pub history: History,
    pub log: Log,
}

impl Host {
    pub fn bootstrap(store: StoreId, history: History) -> Result<Host, RecoverError> {
        let kernel = Kernel::new(store, &history);
        let mut log = Log::new();
        log.push(Kind::Payload { state: kernel.state().clone() });
        log.push(Kind::Commit { commit_rev: kernel.state().commit_rev });
        Ok(Host { kernel, history, log })
    }

    /// Restart: the kernel is a function of recovered durable records only. The
    /// in-memory kernel that may have been ahead is discarded, not trusted.
    ///
    /// Identity is checked against the caller's `RecoveryPoint` before anything is
    /// adopted, because the recovered bytes cannot testify about themselves:
    ///
    /// - records from another store are a wiring error, not a stale capability;
    /// - records whose incarnation sits below the persisted floor are an *older*
    ///   log restored over this one. Every counter inside them agrees with itself,
    ///   so only the floor can detect it.
    ///
    /// The recovered kernel then always opens a *new* incarnation, so capabilities
    /// minted before the crash are fenced even where their view ids are reused.
    ///
    /// The supplied history is checked against the committed binding before the
    /// pair is returned: a host that recovers with a different history than the
    /// one the last commit was bound to would otherwise hold two disagreeing
    /// authorities until its first mutation failed. Recovery reports that as an
    /// invalid state instead.
    pub fn recover(point: RecoveryPoint, history: History, log: Log) -> Result<Host, RecoverError> {
        let state = log.recover()?;
        check_recovery_identity(point, &state)?;
        Self::adopt(state, history, log, point)
    }

    /// Load recovered bytes that already agree with `point`, check them against
    /// the running history, and open the next incarnation.
    fn adopt(state: State, history: History, log: Log, point: RecoveryPoint) -> Result<Host, RecoverError> {
        let mut kernel = Kernel::from_state(state).map_err(RecoverError::InvalidState)?;
        kernel.check_binding(&history).map_err(|e| RecoverError::InvalidState(Fault::Bind(e)))?;
        kernel.fence(point);
        Ok(Host { kernel, history, log })
    }

    /// The point this host would report *now*: the store and the incarnation the
    /// running kernel is in.
    ///
    /// It is only safe for the host to persist what a later recovery accepts:
    /// this value is backed by the log only after a commit has recorded the
    /// incarnation — either [`Host::persist_fence`] or any accepted proposal.
    /// Persisting it earlier makes the floor outrun the log, and the next
    /// recovery cannot tell that restart from a rollback.
    pub fn recovery_point(&self) -> RecoveryPoint {
        RecoveryPoint { store: self.kernel.state().store, incarnation_floor: self.kernel.state().incarnation }
    }

    /// Make the incarnation this host opened at recovery durable, and return the
    /// point that is now recorded in the log.
    ///
    /// Recovery bumps the incarnation in memory only. Until something writes it,
    /// a second restart from the same log opens the *same* incarnation again and
    /// reissues the same view ids, so a capability abandoned at the first restart
    /// validates again — the identity repeats itself. Recording the bump here is
    /// what makes `(incarnation, view id)` unique across restarts.
    ///
    /// The returned point is the one the host must persist outside the log; it is
    /// derived from the state that just became durable, not from the caller, so a
    /// host cannot obtain a persist-worthy point that is not already in the log.
    /// A host that accepts work immediately after recovery needs no fence: a
    /// commit records the whole state, incarnation included.
    pub fn persist_fence(&mut self) -> Result<RecoveryPoint, HostError> {
        let mut next = self.kernel.state().clone();
        next.kernel_rev = next.kernel_rev.next();
        next.commit_rev = next.commit_rev.next();
        self.durably_record(&next)?;
        self.kernel = Kernel::from_state(next)?;
        Ok(self.recovery_point())
    }

    /// The durability gate. The caller mutates a staged kernel copy and publishes
    /// it only after this returns `Ok`, so only after both records are appended
    /// does the binding become durable. A failed gate therefore leaves both the
    /// durable binding and the in-memory kernel untouched, and restart yields
    /// exactly one complete state.
    fn durably_record(&mut self, candidate: &State) -> Result<CommitRev, DurabilityError> {
        let last = self.log.last_commit_rev().ok_or(DurabilityError::NoCommittedState)?;
        let next = last.0 + 1;
        if candidate.commit_rev.0 != next {
            return Err(DurabilityError::NotNextCommit { last: last.0, candidate: candidate.commit_rev.0 });
        }
        self.log.push(Kind::Payload { state: candidate.clone() });
        self.log.push(Kind::Commit { commit_rev: CommitRev(next) });
        Ok(CommitRev(next))
    }

    /// Accept, then persist. `None` means nothing new became durable.
    ///
    /// All-or-nothing across both layers: the kernel accepts into a staged copy
    /// and is only published once the durability gate has appended its records,
    /// so a gate failure can never leave the in-memory kernel a commit ahead of
    /// the log.
    pub fn accept(&mut self, prepared: &Prepared) -> Result<(AcceptOutcome, Option<CommitRev>), HostError> {
        let before = self.kernel.state().commit_rev;
        let mut staged = self.kernel.clone();
        let outcome = staged.accept(&self.history, prepared)?;
        // Nothing to record when the change moved no revision: a duplicate
        // receipt or a no-op. This rests on one invariant — every state-mutating
        // accept advances `commit_rev` exactly once — so it is asserted here
        // rather than assumed, because a mutation that forgot to bump it would
        // silently skip the durability gate.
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
    /// A rejection (the history has not
    /// opened a new epoch) is reported as such and writes nothing to the journal:
    /// it is not a durability failure.
    pub fn reconcile(&mut self) -> Result<(Reconciliation, Option<CommitRev>), HostError> {
        let mut staged = self.kernel.clone();
        let outcome = staged.reconcile(&self.history);
        if matches!(outcome, Reconciliation::Rejected(_)) {
            return Ok((outcome, None));
        }
        let durable = self.durably_record(staged.state())?;
        self.kernel = staged;
        Ok((outcome, Some(durable)))
    }
}
