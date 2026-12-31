//! Durable host/kernel binding: an append-only record log with a commit gate,
//! deterministic crash injection, and recovery that never yields a hybrid.
//!
//! This is an in-memory stand-in for a host journal. It models *ordered
//! append-only records with an atomic commit gate*; it does not model fsync,
//! rename ordering, block boundaries, real power loss or cross-process fencing.

use crate::history::History;
use crate::kernel::{AcceptOutcome, Fault, Kernel, Prepared, Reconciliation, State};
use crate::CommitRev;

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
    /// `expected` is `None` when the log has not yet established which revision
    /// this position should hold, and `found` is `None` when the record carries
    /// no revision to compare (a torn or misordered record inside the prefix).
    PayloadMismatch {
        at: usize,
        expected: Option<CommitRev>,
        found: Option<CommitRev>,
    },
    /// Recovered state, or the candidate it was built from, is not self-consistent.
    InvalidState(Fault),
    /// The durable record belongs to a different host namespace.
    ForeignStore { expected: crate::StoreId, found: crate::StoreId },
    /// The recovered durable position is behind a floor the host already observed,
    /// so some later commit is missing: the state is a stale restore, not a
    /// current one.
    RollbackDetected { durable: crate::RollbackSeq, floor: crate::RollbackSeq },
    /// The caller offered the lifetime that issued the recovered capabilities.
    /// Reusing it would make dead instructions live again.
    IdentityReuse { incarnation: crate::Incarnation },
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
    /// The candidate is not a state recovery would accept: its blocks do not form
    /// a coherent provenance graph. The journal is the only copy that survives a
    /// process, so a state refused on the way back in must be refused on the way
    /// out — otherwise the host records a journal it can never open again.
    InvalidState(Fault),
    /// The candidate keeps more presentations than the kernel's lease allows.
    /// Every payload carries the whole retained set, so a state handed straight
    /// to the write gate could otherwise make the durable copy grow without
    /// bound. This is a write-side rule: recovery still *reads* an oversized
    /// payload written before the lease existed and trims it on adoption.
    OversizedPresentation { retained: usize, cap: usize },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostError {
    Rejected(Fault),
    NotDurable(DurabilityError),
}

/// The validity gate both recorders apply, so a second recorder cannot drift
/// from the first.
///
/// Recovery runs `State::check_recoverable` on every state it reads back —
/// provenance plus the projection invariants acceptance guarantees — and a
/// journal is the only copy that survives a process, so a state recovery refuses
/// must never become a durable record. Fail-closed: the gate reports the defect
/// and never repairs the candidate.
pub(crate) fn check_candidate(candidate: &State) -> Result<(), DurabilityError> {
    candidate.check_recoverable().map_err(DurabilityError::InvalidState)?;
    // Recovery tolerates an oversized payload from before the lease existed and
    // trims it on adoption, so this cannot be folded into `check_recoverable`
    // without refusing those journals on the way back in. The write side has no
    // such excuse: a state this host is about to make durable either keeps the
    // lease or is refused.
    let retained = candidate.views.len() + candidate.rendered.len();
    if retained > crate::kernel::MAX_RETAINED_VIEWS {
        return Err(DurabilityError::OversizedPresentation { retained, cap: crate::kernel::MAX_RETAINED_VIEWS });
    }
    Ok(())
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
    /// A payload that its commit decision binds: it became history.
    Committed,
}

/// The committed chain as it is built: the last state that became durable, and the
/// revision that must come next.
///
/// One implementation of the pair rules, used by the in-memory log's recovery and
/// by the streaming scan of a journal file. Both must answer the same question —
/// does this payload pair with the commit beside it, and does it continue the
/// chain — and a second implementation would be a second answer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct CommittedChain {
    last: Option<State>,
    next_rev: Option<u64>,
}

impl CommittedChain {
    pub(crate) fn new() -> CommittedChain {
        CommittedChain::default()
    }

    /// The revision the next commit must name, once one commit exists.
    pub(crate) fn next_rev(&self) -> Option<u64> {
        self.next_rev
    }

    /// The last state that became durable, if any did.
    pub(crate) fn into_state(self) -> Option<State> {
        self.last
    }

    /// Accept `payload` as the state committed at `commit_rev`.
    ///
    /// Two independent checks, in this order: the pair must describe one state (the
    /// payload's own revision is what the commit frame names), and the pair must
    /// continue the chain (revisions are contiguous from the first commit). A
    /// payload whose revision disagrees with its commit is a damaged pair; a pair
    /// that continues from neither is a misordered or duplicated one.
    pub(crate) fn commit(
        &mut self,
        at: usize,
        payload: State,
        commit_rev: CommitRev,
    ) -> Result<(), RecoverError> {
        if payload.commit_rev != commit_rev {
            return Err(mismatch(at, Some(commit_rev), Some(payload.commit_rev)));
        }
        if let Some(n) = self.next_rev {
            if commit_rev.0 != n {
                return Err(mismatch(at, Some(CommitRev(n)), Some(commit_rev)));
            }
        }
        // Every state the log claims committed must be recoverable, not only the
        // newest one: a payload that cannot be turned back into a kernel is damage
        // inside the committed prefix, never something recovery may skip over.
        //
        // The check reads the payload where it lies and the payload is then moved into
        // the chain, so a committed state is validated exactly once and never copied to
        // be asked: the work is O(commits x state), and a copy per commit on top of it
        // was half of the measured cost at the wide leg (24 commits over a 200 000-message
        // state, 28 467 192 bytes: 3889.6 ms of recovery against 106.8 ms for one
        // `from_state`, measured in release).
        Kernel::check_state(&payload).map_err(RecoverError::InvalidState)?;
        self.last = Some(payload);
        self.next_rev = Some(commit_rev.0 + 1);
        Ok(())
    }
}

/// A damaged pair: the payload does not pair with the commit decision beside it.
fn mismatch(at: usize, expected: Option<CommitRev>, found: Option<CommitRev>) -> RecoverError {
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
        let mut chain = CommittedChain::new();
        let mut i = 0usize;
        while i < self.records.len() {
            match self.record_pair(i, &mut chain)? {
                Pair::Uncommitted => break,
                Pair::Committed => i += 2,
            }
        }
        // Every committed payload was validated as it entered the chain, and the state
        // returned here is the last of them: re-asking would copy and re-walk the whole
        // state to learn something already known.
        let state = chain.into_state().ok_or(RecoverError::Empty)?;
        Ok(state)
    }

    /// Classify the records at `i` (and the one after) as a committed pair or an
    /// uncommitted candidate. Damage inside the committed prefix is an error.
    fn record_pair(&self, i: usize, chain: &mut CommittedChain) -> Result<Pair, RecoverError> {
        let rec = &self.records[i];
        if rec.torn {
            // A torn record is only tolerable as part of the tail: either it is
            // the very last record, or its commit decision is (so the pair is an
            // uncommitted candidate). Anything else is damage inside a committed
            // prefix and must fail closed.
            return if self.torn_is_candidate(i) {
                Ok(Pair::Uncommitted)
            } else {
                // Damage inside the prefix: no payload survived, so neither the
                // revision this position should hold nor one it declares is known.
                Err(mismatch(i, None, None))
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
        self.classify_next(i, payload, next, chain)
    }

    /// Classify the record after a payload: either the commit decision that
    /// completes the pair, or an uncommitted candidate, or damage.
    fn classify_next(
        &self,
        i: usize,
        payload: &State,
        next: &Record,
        chain: &mut CommittedChain,
    ) -> Result<Pair, RecoverError> {
        let before = chain.next_rev().map(CommitRev);
        match (&next.kind, next.torn) {
            (Kind::Commit { commit_rev }, false) => {
                chain.commit(i, payload.clone(), *commit_rev)?;
                Ok(Pair::Committed)
            }
            // A torn commit directly after this payload is an uncommitted tail
            // only when nothing follows it.
            (Kind::Commit { .. }, true) if self.records.len() - i == 2 => Ok(Pair::Uncommitted),
            _ => Err(mismatch(i, before, Some(payload.commit_rev))),
        }
    }


    /// True when the torn record at `i` is the uncommitted tail rather than
    /// damage inside the committed prefix. Only the last record can be a tail: a
    /// torn payload with a commit decision after it was committed (the decision
    /// proves it), so its damage must fail closed instead of falling back.
    fn torn_is_candidate(&self, i: usize) -> bool {
        self.records.len() - i == 1
    }
}

/// Durable host + kernel binding. Exactly one committed state exists at a time,
/// and the log's commit order is the only authority on which state that is.
///
/// The fields are public because a host is the trusted assembler of these pieces:
/// it stages proposals, issues views and decides what to show. It is also the one
/// party that can bypass durability, so the supported paths are [`Host::accept`],
/// [`Host::reconcile`] and [`Host::recover`]; calling `kernel.accept` directly
/// commits without a durable record, and replacing `kernel` with a state recovered
/// outside `Host::recover` bypasses identity fencing. Both are host mistakes, not
/// kernel guarantees, and `docs/kernel-v2-contract.md` §5 records the residual.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Host {
    pub kernel: Kernel,
    pub history: History,
    pub log: Log,
}

impl Host {
    /// Bootstrap in the default namespace and lifetime (`StoreId(0)`,
    /// `Incarnation(0)`). Deterministic, so tests and demos can compare states;
    /// a host that needs real fencing uses [`Host::bootstrap_with`].
    pub fn bootstrap(history: History) -> Result<Host, RecoverError> {
        Self::bootstrap_with(crate::StoreId(0), history, crate::Incarnation(0))
    }

    /// Bootstrap a host that declares its namespace and lifetime.
    ///
    /// This is the in-memory entry point that accepts a lifetime without
    /// evidence: a fresh store has no ledger to check it against, so the host is
    /// trusted to use a lifetime this store has never written under.
    /// [`crate::store::DurableHost::bootstrap`] does the same for a file-backed
    /// store. Re-bootstrapping an existing `StoreId` therefore discards its
    /// history rather than continuing it — the kernel cannot see the log that is
    /// being abandoned — and the supported continuation is [`Host::recover`],
    /// which reads it.
    pub fn bootstrap_with(
        store: crate::StoreId,
        history: History,
        incarnation: crate::Incarnation,
    ) -> Result<Host, RecoverError> {
        let kernel = Kernel::with_identity(store, incarnation, &history);
        let mut log = Log::new();
        // No gate here. `Kernel::with_identity` seeds an empty block map and spends
        // only the given incarnation, so this state passes `validate_provenance` by
        // construction and no caller-supplied content reaches it; every candidate a
        // caller can hand over goes through `check_candidate` in `durably_record`.
        // If `with_identity` ever seeded blocks, the skip would stop being safe.
        log.push(Kind::Payload { state: kernel.state().clone() });
        log.push(Kind::Commit { commit_rev: kernel.state().commit_rev });
        Ok(Host { kernel, history, log })
    }

    /// Restart under an explicit identity contract: the record must belong to
    /// `point.store`, the offered lifetime must be fresh, and the durable position
    /// must not be behind `point.rollback_floor`.
    ///
    /// Restart is remapping, not identity reuse. The kernel is a function of
    /// recovered durable records only — the in-memory kernel that may have been
    /// ahead is discarded, not trusted — and every capability the dead lifetime
    /// issued dies with it, including the views the host still holds. A host that
    /// wants continuity re-issues views under the new identity; it does not revive
    /// the old ones.
    ///
    /// The supplied history is checked against the committed binding before the
    /// pair is returned: a host that recovers with a different history than the
    /// one the last commit was bound to would otherwise hold two disagreeing
    /// authorities until its first mutation failed. Recovery reports that as an
    /// invalid state instead.
    pub fn recover(
        point: crate::identity::RecoveryPoint,
        history: History,
        log: Log,
        incarnation: crate::Incarnation,
    ) -> Result<Host, RecoverError> {
        crate::identity::recover(point, history, log, incarnation)
    }

    /// The point a host should persist outside the journal after this state is
    /// durable. It names the namespace and the position, never the lifetime: a
    /// persisted incarnation is exactly the value that must not be reused.
    pub fn recovery_point(&self) -> crate::identity::RecoveryPoint {
        let (store, _) = self.kernel.identity();
        crate::identity::RecoveryPoint {
            store,
            rollback_floor: Some(crate::RollbackSeq(self.kernel.state().commit_rev.0)),
        }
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
        check_candidate(candidate)?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel::Defect;

    /// The in-memory recorder is a second write path, so it carries the same gate.
    /// A state the recovery path would refuse must never enter its log either.
    #[test]
    fn the_in_memory_host_refuses_a_state_recovery_would_reject() {
        let mut host = Host::bootstrap(History::new()).expect("bootstrap");
        let before = host.log.last_commit_rev();
        let mut candidate = host.kernel.state().clone();
        candidate.commit_rev = CommitRev(candidate.commit_rev.0 + 1);
        candidate.spent.remove(&candidate.incarnation);

        let error = host
            .durably_record(&candidate)
            .expect_err("a state recovery would refuse must not be recorded");
        assert_eq!(
            error,
            DurabilityError::InvalidState(Fault::Defect(Defect::LifetimeUnrecorded {
                incarnation: candidate.incarnation
            }))
        );
        assert_eq!(host.log.last_commit_rev(), before, "the log must not move");
    }

    /// The gate is the same function recovery runs, so it catches projection
    /// damage too, not only a broken provenance graph.
    #[test]
    fn the_in_memory_host_refuses_a_projection_recovery_would_reject() {
        use crate::kernel::{Accounted, ProjectionError};
        use crate::BlockId;
        let mut h = History::new();
        h.append("one".to_string());
        h.append("two".to_string());
        let mut host = Host::bootstrap(h).expect("bootstrap");
        let before = host.log.last_commit_rev();

        let mut candidate = host.kernel.state().clone();
        candidate.commit_rev = CommitRev(candidate.commit_rev.0 + 1);
        let msg = candidate.binding.items[0].id;
        candidate
            .accounting
            .insert(msg, Accounted { retain: false, cover: Some(BlockId(7)), omit: None });

        let error = host
            .durably_record(&candidate)
            .expect_err("a dangling cover is refused on recovery, so it must be refused here");
        assert_eq!(
            error,
            DurabilityError::InvalidState(Fault::Projection(ProjectionError::DanglingCover {
                msg,
                block: BlockId(7)
            }))
        );
        assert_eq!(host.log.last_commit_rev(), before, "the log must not move");
    }

    /// A host with two durable commits, so recovery has to walk a committed
    /// prefix rather than a single bootstrap pair.
    fn committed_twice() -> Host {
        use crate::kernel::{Disposition, FoldRange, Op, ProposalDef, RangePoint};
        use crate::ProposalId;

        let mut h = History::new();
        h.append("one".to_string());
        h.append("two".to_string());
        let mut host = Host::bootstrap(h.clone()).expect("bootstrap");
        let view = host.kernel.issue_view(&h).expect("view");
        let (start, end) = {
            let retained = host.kernel.view(view).expect("retained view");
            let start: RangePoint = retained.msg_ref_at(0).expect("start").into();
            let end: RangePoint = retained.msg_ref_at(1).expect("end").into();
            (start, end)
        };
        let def = ProposalDef {
            id: ProposalId(1),
            base_view: view,
            ops: vec![Op::FoldRange {
                range: FoldRange { start, end },
                children: Vec::new(),
                summary: "both rows".to_string(),
                tier: 1,
            }],
            dispositions: h.items().iter().map(|m| Disposition::cover(m.id, 0)).collect(),
        };
        let prepared = host.kernel.prepare(&h, def).expect("prepared");
        let (_, durable) = host.accept(&prepared).expect("accepted");
        assert_eq!(durable, Some(CommitRev(1)), "a second commit landed");
        host
    }

    /// A torn payload with an intact commit decision beside it is damage inside
    /// the committed prefix, not an uncommitted tail: the commit proves the state
    /// was adopted, so falling back to the previous state would silently drop a
    /// commit the log declared durable.
    #[test]
    fn a_torn_committed_payload_is_damage_not_an_uncommitted_tail() {
        let mut log = committed_twice().log;
        assert_eq!(log.records.len(), 4, "two payloads and two commit decisions");
        assert!(matches!(log.records[2].kind, Kind::Payload { .. }));
        log.records[2].torn = true;

        let error = log
            .recover()
            .expect_err("a damaged committed payload must not fall back to the previous state");
        assert_eq!(error, RecoverError::PayloadMismatch { at: 2, expected: None, found: None });
    }

    /// Every state the log claims committed must be recoverable, not only the
    /// last one: an unrecoverable state inside the committed prefix means the
    /// chain holds a commit the kernel could never have produced, and skipping
    /// over it would restore a state behind a damaged decision.
    #[test]
    fn a_damaged_intermediate_committed_state_fails_recovery() {
        let mut log = committed_twice().log;
        match &mut log.records[0].kind {
            Kind::Payload { state } => {
                state.spent.remove(&state.incarnation);
            }
            Kind::Commit { .. } => panic!("record 0 is the bootstrap payload"),
        }

        let error = log
            .recover()
            .expect_err("a committed state recovery would refuse must not be skipped over");
        assert!(matches!(error, RecoverError::InvalidState(_)), "found {error:?}");
    }

    /// What recovery costs at the wide leg: `COMMITS` committed payloads of one
    /// state holding a single block over 200 000 messages. Recovery validates every
    /// committed payload, so the work is O(commits x state), not O(state).
    ///
    /// This is a measurement, not a wall-clock assertion: a timing assertion on a
    /// shared machine is a flake. Run it in release and read the printed figures:
    ///
    ///     cargo test --release --offline --lib -- --ignored --nocapture recovery_cost
    #[test]
    #[ignore = "measurement at the wide leg: 24 commits over a 200 000-message state"]
    fn recovery_cost_at_the_wide_leg() {
        use crate::kernel::{Disposition, FoldRange, Op, ProposalDef, RangePoint};
        use crate::store::encode_state;
        use crate::ProposalId;
        use std::time::Instant;

        const COMMITS: u64 = 24;
        const MESSAGES: usize = 200_000;

        let mut h = History::new();
        for i in 0..MESSAGES {
            h.append(format!("message {i}"));
        }
        let mut host = Host::bootstrap(h.clone()).expect("bootstrap");
        let view = host.kernel.issue_view(&h).expect("view");
        let (start, end) = {
            let retained = host.kernel.view(view).expect("retained view");
            let start: RangePoint = retained.msg_ref_at(0).expect("start").into();
            let end: RangePoint = retained.msg_ref_at(MESSAGES - 1).expect("end").into();
            (start, end)
        };
        let def = ProposalDef {
            id: ProposalId(1),
            base_view: view,
            ops: vec![Op::FoldRange {
                range: FoldRange { start, end },
                children: Vec::new(),
                summary: "the whole window".to_string(),
                tier: 1,
            }],
            dispositions: h.items().iter().map(|m| Disposition::cover(m.id, 0)).collect(),
        };
        let prepared = host.kernel.prepare(&h, def).expect("prepared");
        host.accept(&prepared).expect("accepted");

        let wide = host.kernel.state().clone();
        drop(host);
        let bytes = encode_state(&wide).len();

        let single = Instant::now();
        let _ = Kernel::from_state(wide.clone()).expect("the wide state is recoverable");
        let single = single.elapsed();

        let base = wide.commit_rev.0;
        let mut log = Log::default();
        for step in 1..=COMMITS {
            let rev = CommitRev(base + step);
            let mut payload = wide.clone();
            payload.commit_rev = rev;
            log.records
                .push(Record { seq: 0, torn: false, kind: Kind::Payload { state: payload } });
            log.records.push(Record { seq: 0, torn: false, kind: Kind::Commit { commit_rev: rev } });
        }
        assert_eq!(log.records.len(), COMMITS as usize * 2, "one payload and one decision per commit");

        let started = Instant::now();
        let recovered = log.recover().expect("recovery");
        let recovery = started.elapsed();

        assert_eq!(recovered.commit_rev, CommitRev(base + COMMITS), "recovery lands on the last commit");
        println!(
            "commits={COMMITS} state_bytes={bytes} recovery_ms={:.1} single_from_state_ms={:.1} ratio={:.1}",
            recovery.as_secs_f64() * 1000.0,
            single.as_secs_f64() * 1000.0,
            recovery.as_secs_f64() / single.as_secs_f64(),
        );
    }
}
