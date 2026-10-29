//! Executable conformance tests for the transactional prototype.
//!
//! One file, one binary, no filesystem access: everything runs in memory, so the
//! compiled test binary can be executed directly by a reviewer without cargo.

use acp_txn::history::{Authored, GroupError, History};
use acp_txn::journal::{DurabilityError, Host, HostError, Kind, RecoverError};
use acp_txn::kernel::{
    AcceptOutcome, BindError, Binding, Defect, Disposition, Fault, Kernel, OmitReason, Op, Prepared,
    Accounted, ProjectionError, ProposalDef, RecoveryPoint, RefError, ReconcileReject, Reconciliation, State,
    View, ViewError,
};
use acp_txn::{BlockId, CommitRev, Epoch, GroupId, Incarnation, KernelRev, MsgId, ProposalId, Seq, StoreId, ViewId};

// ---------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------

fn hist(n: usize) -> History {
    let mut h = History::new();
    for i in 0..n {
        h.append(format!("message {}", i + 1));
    }
    h
}

/// The store every test runs in unless it is deliberately crossing a boundary.
fn store() -> StoreId {
    StoreId(1)
}

/// A second store, distinct from `store()` and equal to it in every other way.
fn other_store() -> StoreId {
    StoreId(2)
}

/// The recovery point a host bootstrapped at `store()` must have persisted: the
/// store it owns and no incarnation used yet. Recovery always opens a *new*
/// incarnation, so the same point is valid for any number of restarts of the
/// same durable log.
fn point() -> RecoveryPoint {
    RecoveryPoint::first(store())
}

fn retain_all(h: &History) -> Vec<Disposition> {
    h.items().iter().map(|m| Disposition::retain(m.id)).collect()
}

fn fold(view: &View, ids: &[MsgId], children: Vec<BlockId>, summary: &str) -> Op {
    Op::Fold {
        sources: ids.iter().map(|i| view.msg_ref(*i).expect("ref")).collect(),
        children,
        summary: summary.to_string(),
        tier: 1,
    }
}

/// Dispositions that cover exactly `covered` with op index 0 and retain the rest.
fn cover_with(h: &History, covered: &[MsgId]) -> Vec<Disposition> {
    h.items()
        .iter()
        .map(|m| if covered.contains(&m.id) { Disposition::cover(m.id, 0) } else { Disposition::retain(m.id) })
        .collect()
}

fn def(id: u64, base: ViewId, ops: Vec<Op>, dispositions: Vec<Disposition>) -> ProposalDef {
    ProposalDef { id: ProposalId(id), base_view: base, ops, dispositions }
}

fn snapshot(k: &Kernel) -> State {
    k.state().clone()
}

/// Issue a view and prepare a candidate that folds `ids` with the given
/// dispositions. Every fold test opens with this shape; keeping it in one place
/// is what stops the suite from re-deriving the same six lines.
fn fold_candidate(host: &mut Host, h: &History, proposal: u64, ids: &[MsgId], dispositions: Vec<Disposition>) -> Prepared {
    let v = host.kernel.issue_view(h).unwrap();
    let ops = vec![fold(host.kernel.view(v).unwrap(), ids, vec![], "s")];
    host.kernel.prepare(h, def(proposal, v, ops, dispositions)).unwrap()
}

/// Bootstrap `n` messages and accept one fold over `ids` that covers exactly them.
fn accepted_fold(n: usize, ids: &[MsgId]) -> (History, Host) {
    let h = hist(n);
    let mut host = Host::bootstrap(store(), h.clone()).unwrap();
    let p = fold_candidate(&mut host, &h, 1, ids, cover_with(&h, ids));
    host.accept(&p).unwrap();
    (h, host)
}

/// Bootstrap a kernel at `store()` over `n` messages and prepare (without
/// accepting) the single fold that covers exactly `ids`. Most single-commit
/// tests open with this shape, so it has one spelling here.
fn folded(n: usize, ids: &[MsgId]) -> (History, Kernel, ViewId, Prepared) {
    let h = hist(n);
    let mut k = Kernel::new(store(), &h);
    let v = k.issue_view(&h).unwrap();
    let ops = vec![fold(k.view(v).unwrap(), ids, vec![], "s")];
    let p = k.prepare(&h, def(1, v, ops, cover_with(&h, ids))).unwrap();
    (h, k, v, p)
}

/// Accept one fold over `ids`, covering exactly them, on the host that is already running.
fn accept_fold(host: &mut Host, h: &History, proposal: u64, ids: &[MsgId]) {
    let p = fold_candidate(host, h, proposal, ids, cover_with(h, ids));
    host.accept(&p).unwrap();
}

// ---------------------------------------------------------------------------
// history: append and rewrite semantics
// ---------------------------------------------------------------------------

#[test]
fn append_advances_revision_and_preserves_identity_content_and_order() {
    let mut h = hist(3);
    let before: Vec<(MsgId, Seq, String)> =
        h.items().iter().map(|m| (m.id, m.seq, m.content.clone())).collect();
    let rev = h.rev();
    h.append("message 4");

    assert_eq!(h.rev(), rev.next(), "append must advance the history revision");
    for (i, (id, seq, content)) in before.iter().enumerate() {
        let m = &h.items()[i];
        assert_eq!((m.id, m.seq, m.content.clone()), (*id, *seq, content.clone()));
    }
    assert_eq!(h.items()[3].seq, Seq(4));
    assert_eq!(h.epoch(), Epoch(1), "append must not open a new epoch");
}

#[test]
fn rewrite_opens_new_epoch_and_reassigns_order_tokens() {
    let mut h = hist(3);
    let ids: Vec<MsgId> = h.items().iter().map(|m| m.id).collect();
    let epoch = h.epoch();
    let rev = h.rev();

    // Move the first message to the end, keeping its identity and content.
    let authored = vec![Authored::carry(&h.items()[1]), Authored::carry(&h.items()[2]), Authored::carry(&h.items()[0])];
    h.rewrite(&authored).unwrap();

    assert_eq!(h.epoch(), epoch.next(), "rewrite must open a new epoch");
    assert_eq!(h.rev(), rev.next());
    assert_eq!(h.items()[2].id, ids[0], "identity survives a reorder");
    assert_eq!(h.items()[2].seq, Seq(3), "order token follows the new position");
}

// ---------------------------------------------------------------------------
// preparation is pure; accounting is complete
// ---------------------------------------------------------------------------

#[test]
fn prepare_mutates_nothing() {
    let mut h = hist(4);
    let mut k = Kernel::new(store(), &h);
    let v = k.issue_view(&h).unwrap();
    let before = snapshot(&k);
    let ids = vec![MsgId(1), MsgId(2)];
    let _ = k.prepare(&h, def(1, v, vec![fold(k.view(v).unwrap(), &ids, vec![], "s")], cover_with(&h, &ids))).unwrap();
    assert_eq!(snapshot(&k), before, "prepare must not allocate, advance or publish");
    h.append("message 5");
    let _ = k.prepare(&h, def(2, v, vec![fold(k.view(v).unwrap(), &[MsgId(1)], vec![], "s")], cover_with(&h, &[MsgId(1)])));
    assert_eq!(snapshot(&k), before, "a rejected prepare must not mutate either");
}

#[test]
fn fold_is_accepted_and_records_exact_provenance() {
    let h = hist(5);
    let mut k = Kernel::new(store(), &h);
    let v = k.issue_view(&h).unwrap();
    let ids = vec![MsgId(2), MsgId(3), MsgId(4)];
    let ops = vec![fold(k.view(v).unwrap(), &ids, vec![], "folded")];
    let p = k.prepare(&h, def(1, v, ops, cover_with(&h, &ids))).unwrap();

    let outcome = k.accept(&h, &p).unwrap();
    let AcceptOutcome::Committed { kernel_rev, commit_rev, blocks, .. } = outcome else {
        panic!("expected commit, got {:?}", outcome)
    };
    assert_eq!(kernel_rev, KernelRev(1));
    assert_eq!(commit_rev, CommitRev(1));

    let block = k.state().blocks.get(&blocks[0]).unwrap();
    let recorded: Vec<(MsgId, Seq, String)> =
        block.sources.iter().map(|s| (s.id, s.seq, s.content.clone())).collect();
    let expected: Vec<(MsgId, Seq, String)> =
        h.items()[1..4].iter().map(|m| (m.id, m.seq, m.content.clone())).collect();
    assert_eq!(recorded, expected, "a block must record the exact sources it consumed");
    assert_eq!(k.state().binding.items, h.items().to_vec());
    assert_eq!(k.state().history_rev, h.rev());
}

#[test]
fn unaccounted_message_is_rejected() {
    let h = hist(3);
    let mut k = Kernel::new(store(), &h);
    let v = k.issue_view(&h).unwrap();
    let ops = vec![fold(k.view(v).unwrap(), &[MsgId(1), MsgId(2)], vec![], "s")];
    let mut dispositions = cover_with(&h, &[MsgId(1), MsgId(2)]);
    dispositions.pop(); // drop message 3 entirely

    let err = k.prepare(&h, def(1, v, ops, dispositions)).unwrap_err();
    assert_eq!(err, Fault::Defect(Defect::Unaccounted(MsgId(3))));
    assert!(k.state().blocks.is_empty());
}

#[test]
fn omission_requires_an_explicit_reason_and_retained_pinning_is_allowed() {
    let h = hist(3);
    let mut k = Kernel::new(store(), &h);
    let v = k.issue_view(&h).unwrap();
    let ops = vec![fold(k.view(v).unwrap(), &[MsgId(2), MsgId(3)], vec![], "s")];

    let mut unreasoned = cover_with(&h, &[MsgId(2), MsgId(3)]);
    unreasoned[0] = Disposition::omit(MsgId(1), OmitReason::Unspecified);
    assert_eq!(
        k.prepare(&h, def(1, v, ops.clone(), unreasoned)).unwrap_err(),
        Fault::Defect(Defect::OmittedWithoutReason(MsgId(1)))
    );

    let mut reasoned = cover_with(&h, &[MsgId(2), MsgId(3)]);
    reasoned[0] = Disposition::omit(MsgId(1), OmitReason::PolicyBudget);
    assert!(k.prepare(&h, def(2, v, ops.clone(), reasoned)).is_ok());

    // Covered *and* retained: pinned material that a block also accounts for.
    let mut pinned = cover_with(&h, &[MsgId(2), MsgId(3)]);
    pinned[0] = Disposition::pinned_cover(MsgId(1), 0);
    let wide_ops = vec![fold(k.view(v).unwrap(), &[MsgId(1), MsgId(2), MsgId(3)], vec![], "s")];
    assert!(
        k.prepare(&h, def(3, v, wide_ops, pinned)).is_ok(),
        "covered-but-retained must be a legal disposition"
    );
}

#[test]
fn cover_must_be_reachable_from_the_declared_block() {
    let h = hist(3);
    let mut k = Kernel::new(store(), &h);
    let v = k.issue_view(&h).unwrap();
    let ops = vec![fold(k.view(v).unwrap(), &[MsgId(1)], vec![], "s")];
    let mut dispositions = cover_with(&h, &[MsgId(1)]);
    dispositions[1] = Disposition::cover(MsgId(2), 0); // op 0 does not cover message 2

    assert_eq!(
        k.prepare(&h, def(1, v, ops, dispositions)).unwrap_err(),
        Fault::Defect(Defect::CoverNotInSources { msg: MsgId(2), index: 0 })
    );
}

#[test]
fn duplicate_and_group_splitting_dispositions_are_rejected() {
    let mut h = History::new();
    let g = GroupId(7);
    h.append_grouped(vec![("tool call".to_string(), Some(g)), ("tool result".to_string(), Some(g))]).unwrap();
    h.append("unrelated");
    let mut k = Kernel::new(store(), &h);
    let v = k.issue_view(&h).unwrap();

    let ops = vec![fold(k.view(v).unwrap(), &[MsgId(1), MsgId(2), MsgId(3)], vec![], "s")];
    let mut duplicated = cover_with(&h, &[MsgId(1), MsgId(2), MsgId(3)]);
    duplicated.push(Disposition::retain(MsgId(3))); // second disposition for message 3
    assert_eq!(
        k.prepare(&h, def(1, v, ops.clone(), duplicated)).unwrap_err(),
        Fault::Defect(Defect::DuplicateDisposition(MsgId(3)))
    );

    // Folding only one half of an indivisible group must be rejected, not trimmed.
    let split = vec![fold(k.view(v).unwrap(), &[MsgId(1)], vec![], "s")];
    let split_disp = cover_with(&h, &[MsgId(1)]);
    assert_eq!(
        k.prepare(&h, def(2, v, split, split_disp)).unwrap_err(),
        Fault::Defect(Defect::GroupSplit { op: 0, group: g, missing: MsgId(2) })
    );
}

#[test]
fn missing_dependency_and_empty_sources_are_rejected() {
    let h = hist(2);
    let mut k = Kernel::new(store(), &h);
    let v = k.issue_view(&h).unwrap();
    let ids = vec![MsgId(1)];
    let ops = vec![fold(k.view(v).unwrap(), &ids, vec![BlockId(99)], "s")];
    assert_eq!(
        k.prepare(&h, def(1, v, ops, cover_with(&h, &ids))).unwrap_err(),
        Fault::Defect(Defect::MissingDependency { op: 0, missing: BlockId(99) })
    );

    let empty = vec![Op::Fold { sources: vec![], children: vec![], summary: "s".into(), tier: 1 }];
    assert_eq!(
        k.prepare(&h, def(2, v, empty, retain_all(&h))).unwrap_err(),
        Fault::Defect(Defect::EmptySources { op: 0 })
    );
}

#[test]
fn batch_is_all_or_nothing() {
    let h = hist(4);
    let mut k = Kernel::new(store(), &h);
    let v = k.issue_view(&h).unwrap();
    let prior = k.state().commit_rev;

    // Second op names an identity that does not exist: the whole batch fails.
    let mut bad_ref = k.view(v).unwrap().msg_ref(MsgId(1)).unwrap();
    bad_ref.id = MsgId(404);
    let ops = vec![
        fold(k.view(v).unwrap(), &[MsgId(1), MsgId(2)], vec![], "first"),
        Op::Fold { sources: vec![bad_ref], children: vec![], summary: "second".into(), tier: 1 },
    ];
    let dispositions = vec![
        Disposition::cover(MsgId(1), 0),
        Disposition::cover(MsgId(2), 0),
        Disposition::cover(MsgId(3), 1),
        Disposition::retain(MsgId(4)),
    ];

    assert!(matches!(
        k.prepare(&h, def(1, v, ops, dispositions)),
        Err(Fault::Ref { op: 1, index: 0, err: RefError::NotInView { .. } })
    ));
    assert_eq!(k.state().commit_rev, prior);
    assert!(k.state().blocks.is_empty(), "no block may survive a rejected batch");
    assert_eq!(k.state().kernel_rev, KernelRev(0), "a rejected batch advances nothing");
}

// ---------------------------------------------------------------------------
// append safety vs candidate freshness
// ---------------------------------------------------------------------------

#[test]
fn an_unrelated_append_invalidates_the_prepared_candidate_but_not_the_reference() {
    let mut h = hist(3);
    let mut k = Kernel::new(store(), &h);
    let v = k.issue_view(&h).unwrap();
    let ids = vec![MsgId(1), MsgId(2)];
    let d = def(1, v, vec![fold(k.view(v).unwrap(), &ids, vec![], "s")], cover_with(&h, &ids));
    let prepared: Prepared = k.prepare(&h, d.clone()).unwrap();
    let prepared_rev = prepared.proposal.history_rev;
    let before = snapshot(&k);

    h.append("unrelated turn");
    let current_rev = h.rev();
    assert_ne!(prepared_rev, current_rev);

    // The already-resolved reference still identifies exactly one item.
    let r = k.view(v).unwrap().msg_ref(MsgId(1)).unwrap();
    assert_eq!(k.validate_ref(&h, &r), Ok(()));

    // The candidate prepared against the old revision must not be accepted.
    assert_eq!(
        k.accept(&h, &prepared).unwrap_err(),
        Fault::StaleHistory { expected: prepared_rev, found: current_rev }
    );
    assert_eq!(snapshot(&k), before, "a stale candidate leaves state untouched");

    // Re-preparation against the current revision succeeds, and the old
    // reference is still a valid selection.
    let reprepared = k.prepare(&h, def(1, v, vec![fold(k.view(v).unwrap(), &ids, vec![], "s")], cover_with(&h, &ids))).unwrap();
    assert!(matches!(k.accept(&h, &reprepared), Ok(AcceptOutcome::Committed { .. })));
}

#[test]
fn rewritten_epoch_rejects_old_references() {
    let mut h = hist(3);
    let mut k = Kernel::new(store(), &h);
    let v = k.issue_view(&h).unwrap();
    let r = k.view(v).unwrap().msg_ref(MsgId(1)).unwrap();

    let authored = h.carry_all();
    h.rewrite(&authored).unwrap();

    assert!(matches!(k.validate_ref(&h, &r), Err(RefError::WrongEpoch { .. })));
    let ids = vec![MsgId(1)];
    let err = k.prepare(&h, def(1, v, vec![fold(k.view(v).unwrap(), &ids, vec![], "s")], cover_with(&h, &ids)));
    assert_eq!(err, Err(Fault::Bind(BindError::EpochDiverged { kernel: Epoch(1), history: Epoch(2) })));
}

#[test]
fn truncated_history_cannot_certify_deletion() {
    let (h, mut k, v, p) = folded(5, &[MsgId(4), MsgId(5)]);
    k.accept(&h, &p).unwrap();
    let before = snapshot(&k);

    // A restored window that simply lacks the tail: same epoch, same revision
    // numbering, three of five items. Absence is not evidence of deletion.
    let mut shorter = History::new();
    shorter.append("message 1");
    shorter.append("message 2");
    shorter.append("message 3");
    assert_eq!(shorter.epoch(), h.epoch());

    assert_eq!(
        k.check_binding(&shorter).unwrap_err(),
        BindError::Truncated { kernel_len: 5, history_len: 3 }
    );
    assert_eq!(
        k.prepare(&shorter, def(2, v, vec![fold(k.view(v).unwrap(), &[MsgId(1)], vec![], "s")], retain_all(&shorter)))
            .unwrap_err(),
        Fault::Bind(BindError::Truncated { kernel_len: 5, history_len: 3 })
    );
    assert_eq!(snapshot(&k), before, "a rejected window changes no accepted state");

    // A truncated window *plus* a declared rewrite is a different story: the
    // rewrite must still prove each retained source, so the block is invalidated
    // rather than silently re-bound to a shorter basis.
    let mut rewritten_window = History::new();
    rewritten_window.append("message 1");
    rewritten_window.append("message 2");
    rewritten_window.append("message 3");
    let authored = rewritten_window.carry_all();
    rewritten_window.rewrite(&authored).unwrap();
    let Reconciliation::Reconciled { kept, invalidated, .. } = k.reconcile(&rewritten_window) else { panic!() };
    assert!(kept.is_empty(), "sources missing from the window cannot be re-proved");
    assert_eq!(invalidated.len(), 1);
}

// ---------------------------------------------------------------------------
// view identity
// ---------------------------------------------------------------------------

#[test]
fn two_views_over_one_history_do_not_alias_even_with_colliding_display_slots() {
    let h = hist(4);
    let mut k = Kernel::new(store(), &h);
    let a = k.issue_filtered_view(&h, &[MsgId(1), MsgId(3)]).unwrap();
    let b = k.issue_filtered_view(&h, &[MsgId(2)]).unwrap();
    assert_ne!(a, b);

    let va = k.view(a).unwrap();
    let vb = k.view(b).unwrap();
    assert_eq!(va.slot_label(0), "m00001", "display slots are view-local");
    assert_eq!(vb.slot_label(0), "m00001");
    assert_eq!(va.history_rev, vb.history_rev);

    let ra = va.msg_ref_at(0).unwrap();
    assert_eq!(ra.id, MsgId(1));
    assert_eq!(vb.msg_ref_at(0).unwrap().id, MsgId(2));

    // A reference from view A cannot select view B's item at the same ordinal.
    let mut retargeted = ra.clone();
    retargeted.view = b;
    assert_eq!(k.validate_ref(&h, &retargeted), Err(RefError::NotInView { view: b, id: MsgId(1) }));

    // Nor can a reference claim a different order token or content than presented.
    let mut wrong_seq = ra.clone();
    wrong_seq.seq = Seq(9);
    assert_eq!(k.validate_ref(&h, &wrong_seq), Err(RefError::ViewOrderMismatch { view: a, id: MsgId(1) }));

    let mut wrong_content = ra.clone();
    wrong_content.content = "message 1 ".to_string();
    assert_eq!(k.validate_ref(&h, &wrong_content), Err(RefError::ViewContentMismatch { view: a, id: MsgId(1) }));

    let mut wrong_epoch = ra.clone();
    wrong_epoch.epoch = Epoch(2);
    assert!(matches!(k.validate_ref(&h, &wrong_epoch), Err(RefError::WrongEpoch { .. })));

    // A selection outside the presenting view is not silently snapped to a neighbour.
    let mut outside = ra.clone();
    outside.id = MsgId(4);
    assert_eq!(k.validate_ref(&h, &outside), Err(RefError::NotInView { view: a, id: MsgId(4) }));
}

#[test]
fn unknown_view_is_not_resolvable_by_display_string() {
    let h = hist(2);
    let mut k = Kernel::new(store(), &h);
    let v = k.issue_view(&h).unwrap();
    let mut r = k.view(v).unwrap().msg_ref_at(0).unwrap();
    r.view = ViewId(99);
    assert_eq!(k.validate_ref(&h, &r), Err(RefError::UnknownView(ViewId(99))));

    assert_eq!(
        k.prepare(&h, def(1, ViewId(99), vec![], retain_all(&h))).unwrap_err(),
        Fault::Defect(Defect::UnknownBaseView(ViewId(99)))
    );
}

#[test]
fn identity_alone_does_not_authorise_changed_content() {
    let mut h = hist(3);
    let mut k = Kernel::new(store(), &h);
    let v = k.issue_view(&h).unwrap();
    let ids = vec![MsgId(1)];
    let prepared = k.prepare(&h, def(1, v, vec![fold(k.view(v).unwrap(), &ids, vec![], "s")], cover_with(&h, &ids))).unwrap();

    // Host defect: bytes change behind an unchanged identity, no rewrite declared.
    assert!(h.inject_host_content_deviation(MsgId(1), "tampered"));

    let err = k.accept(&h, &prepared).unwrap_err();
    assert!(
        matches!(err, Fault::Bind(BindError::PrefixDiverged { at: 0 })),
        "identity must not carry content authority, got {:?}",
        err
    );
    assert!(k.state().blocks.is_empty());
}

// ---------------------------------------------------------------------------
// commit revision, duplication, no-op
// ---------------------------------------------------------------------------

#[test]
fn duplicate_acceptance_returns_the_receipt_without_reapplying() {
    let (h, mut k, _v, p) = folded(3, &[MsgId(1), MsgId(2)]);

    let first = k.accept(&h, &p).unwrap();
    let AcceptOutcome::Committed { commit_rev, kernel_rev, blocks, .. } = first else { panic!() };
    let after = snapshot(&k);

    let again = k.accept(&h, &p).unwrap();
    assert_eq!(again, AcceptOutcome::Duplicate { commit_rev });
    assert_eq!(snapshot(&k), after, "a repeat must not advance or allocate");
    assert_eq!(k.state().kernel_rev, kernel_rev);
    assert_eq!(k.state().blocks.len(), blocks.len());
}

#[test]
fn competing_proposals_from_one_base_commit_cannot_both_apply() {
    let h = hist(4);
    let mut k = Kernel::new(store(), &h);
    let v = k.issue_view(&h).unwrap();
    let vw = k.view(v).unwrap();

    let a_ids = vec![MsgId(1), MsgId(2)];
    let b_ids = vec![MsgId(2), MsgId(3)];
    let pa = k.prepare(&h, def(1, v, vec![fold(vw, &a_ids, vec![], "a")], cover_with(&h, &a_ids))).unwrap();
    let pb = k.prepare(&h, def(2, v, vec![fold(vw, &b_ids, vec![], "b")], cover_with(&h, &b_ids))).unwrap();
    assert_eq!(pa.proposal.kernel_rev, pb.proposal.kernel_rev, "both descend from one commit");
    assert_eq!(pa.proposal.history_rev, pb.proposal.history_rev);

    let AcceptOutcome::Committed { commit_rev, blocks, .. } = k.accept(&h, &pa).unwrap() else { panic!() };
    let after = snapshot(&k);

    assert_eq!(
        k.accept(&h, &pb).unwrap_err(),
        Fault::StaleKernel { expected: KernelRev(0), found: KernelRev(1) }
    );
    assert_eq!(snapshot(&k), after, "the loser must not allocate or mutate anything");
    assert_eq!(k.state().blocks.len(), blocks.len());

    // The winner's receipt is still available and still behaves like a receipt.
    assert_eq!(k.accept(&h, &pa).unwrap(), AcceptOutcome::Duplicate { commit_rev });
}

#[test]
fn a_reused_proposal_token_for_a_different_candidate_is_rejected() {
    let h = hist(3);
    let mut k = Kernel::new(store(), &h);
    let v = k.issue_view(&h).unwrap();
    let vw = k.view(v).unwrap().clone();
    let ids = vec![MsgId(1)];
    let p = k.prepare(&h, def(1, v, vec![fold(&vw, &ids, vec![], "first")], cover_with(&h, &ids))).unwrap();
    k.accept(&h, &p).unwrap();

    let other = k.prepare(&h, def(1, v, vec![fold(&vw, &[MsgId(1), MsgId(2)], vec![], "other")], cover_with(&h, &[MsgId(1), MsgId(2)]))).unwrap();
    assert_eq!(k.accept(&h, &other).unwrap_err(), Fault::TokenReused(ProposalId(1)));
}

#[test]
fn no_op_acceptance_does_not_advance_any_revision() {
    let h = hist(2);
    let mut k = Kernel::new(store(), &h);
    let v = k.issue_view(&h).unwrap();
    let p = k.prepare(&h, def(1, v, vec![], retain_all(&h))).unwrap();
    let before = snapshot(&k);
    assert_eq!(k.accept(&h, &p).unwrap(), AcceptOutcome::NoOp);
    assert_eq!(snapshot(&k), before);
}

// ---------------------------------------------------------------------------
// rewrite reconciliation
// ---------------------------------------------------------------------------

fn kernel_with_block(h: &mut History, ids: &[MsgId]) -> (Kernel, ViewId, BlockId) {
    let mut k = Kernel::new(store(), &h);
    let v = k.issue_view(h).unwrap();
    let ops = vec![fold(k.view(v).unwrap(), ids, vec![], "folded")];
    let p = k.prepare(h, def(1, v, ops, cover_with(h, ids))).unwrap();
    let AcceptOutcome::Committed { blocks, .. } = k.accept(h, &p).unwrap() else { panic!() };
    (k, v, blocks[0])
}

#[test]
fn identity_preserving_rewrite_keeps_blocks_under_explicit_reconciliation() {
    let mut h = hist(4);
    let ids = vec![MsgId(1), MsgId(2)];
    let (mut k, _v, block) = kernel_with_block(&mut h, &ids);

    let authored = h.carry_all();
    h.rewrite(&authored).unwrap();

    let Reconciliation::Reconciled { from, to, kept, invalidated, commit_rev } = k.reconcile(&h) else {
        panic!("expected reconciliation")
    };
    assert_eq!((from, to), (Epoch(1), Epoch(2)));
    assert_eq!(kept, vec![block]);
    assert!(invalidated.is_empty());
    assert_eq!(commit_rev, CommitRev(2));
    assert_eq!(k.state().blocks[&block].epoch, Epoch(2), "kept blocks must be re-epoch'd");
    assert!(k.state().views.is_empty(), "old view capabilities must not survive a rewrite");

    // The surviving block is still a usable dependency.
    let v = k.issue_view(&h).unwrap();
    let more = vec![MsgId(3), MsgId(4)];
    let ops = vec![fold(k.view(v).unwrap(), &more, vec![block], "outer")];
    assert!(k.prepare(&h, def(2, v, ops, cover_with(&h, &more))).is_ok());
}

#[test]
fn reconcile_without_a_new_epoch_is_rejected() {
    let mut h = hist(3);
    let (mut k, _, _) = kernel_with_block(&mut h, &[MsgId(1)]);
    assert_eq!(
        k.reconcile(&h),
        Reconciliation::Rejected(ReconcileReject::NotARewrite { kernel_epoch: Epoch(1), history_epoch: Epoch(1) })
    );
}

#[test]
fn changed_content_under_an_unchanged_identity_invalidates_the_block() {
    let mut h = hist(3);
    let (mut k, _, block) = kernel_with_block(&mut h, &[MsgId(1), MsgId(2)]);

    let mut authored = h.carry_all();
    authored[0].content = "rewritten message".to_string(); // same id, same position
    h.rewrite(&authored).unwrap();

    let Reconciliation::Reconciled { kept, invalidated, .. } = k.reconcile(&h) else { panic!() };
    assert!(kept.is_empty());
    assert_eq!(invalidated, vec![block]);
    assert!(k.state().blocks.is_empty(), "raw id equality must not preserve dependent state");
}

#[test]
fn reordering_preserved_identities_invalidates_the_block() {
    let mut h = hist(3);
    let (mut k, _, block) = kernel_with_block(&mut h, &[MsgId(1), MsgId(2)]);

    let authored = vec![Authored::carry(&h.items()[1]), Authored::carry(&h.items()[0]), Authored::carry(&h.items()[2])];
    h.rewrite(&authored).unwrap();

    let Reconciliation::Reconciled { kept, invalidated, .. } = k.reconcile(&h) else { panic!() };
    assert!(kept.is_empty());
    assert_eq!(invalidated, vec![block]);
}

#[test]
fn inserting_unrelated_content_between_retained_sources_invalidates_the_block() {
    // The block's provenance is an exact ordered identity list, not an interval.
    // Inserting x between the retained neighbours a and b leaves both byte
    // identical and still in relative order, and the kernel still refuses to
    // migrate the block: the accepted binding included order tokens, and the
    // kernel does not infer interval or relaxed-set semantics on the caller's
    // behalf. Migration requires an explicit new proposal.
    let mut h = hist(3);
    let (mut k, _v, block) = kernel_with_block(&mut h, &[MsgId(1), MsgId(2)]);

    let authored = vec![
        Authored::carry(&h.items()[0]),
        Authored { carry: None, content: "inserted".to_string(), group: None },
        Authored::carry(&h.items()[1]),
        Authored::carry(&h.items()[2]),
    ];
    h.rewrite(&authored).unwrap();

    let Reconciliation::Reconciled { kept, invalidated, .. } = k.reconcile(&h) else { panic!() };
    assert!(kept.is_empty(), "insertion between retained sources must not be inferred as compatible");
    assert_eq!(invalidated, vec![block]);
}

#[test]
fn changed_group_membership_invalidates_the_block() {
    let mut h = History::new();
    let g = GroupId(1);
    h.append_grouped(vec![("call".to_string(), Some(g)), ("result".to_string(), Some(g))]).unwrap();
    h.append("plain");
    let (mut k, _v, block) = kernel_with_block(&mut h, &[MsgId(1), MsgId(2)]);

    // A third member joins the group; the block's sources are byte identical.
    let authored = vec![
        Authored::carry(&h.items()[0]),
        Authored::carry(&h.items()[1]),
        Authored { carry: None, content: "extra member".to_string(), group: Some(g) },
        Authored::carry(&h.items()[2]),
    ];
    h.rewrite(&authored).unwrap();

    let Reconciliation::Reconciled { kept, invalidated, .. } = k.reconcile(&h) else { panic!() };
    assert!(kept.is_empty(), "group structure is part of the binding");
    assert_eq!(invalidated, vec![block]);
}

#[test]
fn a_published_group_cannot_be_extended_by_appending() {
    let mut h = History::new();
    let g = GroupId(3);
    h.append_grouped(vec![("call".to_string(), Some(g)), ("result".to_string(), Some(g))]).unwrap();
    h.append("plain");
    let (k, v, block) = kernel_with_block(&mut h, &[MsgId(1), MsgId(2)]);

    // The host API refuses to extend an already published group.
    assert_eq!(
        h.append_grouped(vec![("late member".to_string(), Some(g))]).unwrap_err(),
        GroupError::GroupExtended(g)
    );

    // A host that bypasses the API still cannot smuggle the extension past the
    // binding check: group membership is part of the immutable source binding,
    // so this append is not append-safe.
    h.inject_host_group_extension(g, "late member");
    assert_eq!(
        k.check_binding(&h).unwrap_err(),
        BindError::GroupExtended { group: g, bound: 2, found: 3 }
    );
    assert_eq!(
        k.prepare(&h, def(2, v, vec![], retain_all(&h))).unwrap_err(),
        Fault::Bind(BindError::GroupExtended { group: g, bound: 2, found: 3 })
    );
    assert!(k.state().blocks.contains_key(&block), "accepted state stays untouched");
}

#[test]
fn appending_unrelated_history_leaves_a_complete_group_binding_valid() {
    let mut h = History::new();
    let g = GroupId(4);
    h.append_grouped(vec![("call".to_string(), Some(g)), ("result".to_string(), Some(g))]).unwrap();
    let (k, v, _) = kernel_with_block(&mut h, &[MsgId(1), MsgId(2)]);

    h.append("next turn");
    assert_eq!(k.check_binding(&h), Ok(()), "a new unrelated item is append-safe");
    let r = k.view(v).unwrap().msg_ref(MsgId(1)).unwrap();
    assert_eq!(k.validate_ref(&h, &r), Ok(()));

    let ids = vec![MsgId(1), MsgId(2)];
    assert!(k.prepare(&h, def(2, v, vec![fold(k.view(v).unwrap(), &ids, vec![], "again")], cover_with(&h, &ids))).is_ok());
}

#[test]
fn aba_rewrite_back_to_identical_bytes_resurrects_nothing() {
    let mut h = hist(3);
    let mut k = Kernel::new(store(), &h);
    let v1 = k.issue_view(&h).unwrap();
    let old_ref = k.view(v1).unwrap().msg_ref(MsgId(1)).unwrap();
    let ids = vec![MsgId(1), MsgId(2)];
    let p = k.prepare(&h, def(1, v1, vec![fold(k.view(v1).unwrap(), &ids, vec![], "s")], cover_with(&h, &ids))).unwrap();
    k.accept(&h, &p).unwrap();

    // epoch 1 -> 2 with different bytes
    let original = h.carry_all();
    let mut changed = original.clone();
    changed[0].content = "different".to_string();
    h.rewrite(&changed).unwrap();
    k.reconcile(&h);

    // epoch 2 -> 3 back to the exact original bytes: classic ABA
    let mut restored = h.carry_all();
    restored[0].content = original[0].content.clone();
    h.rewrite(&restored).unwrap();
    k.reconcile(&h);

    assert_eq!(h.items()[0].content, original[0].content);
    assert_eq!(h.epoch(), Epoch(3));
    assert!(matches!(k.validate_ref(&h, &old_ref), Err(RefError::WrongEpoch { .. })));
    assert_eq!(k.view(v1), None, "an earlier view capability is not revived by ABA");
    assert_eq!(
        k.prepare(&h, def(2, v1, vec![], retain_all(&h))).unwrap_err(),
        Fault::Defect(Defect::UnknownBaseView(v1))
    );

    let v2 = k.issue_view(&h).unwrap();
    assert_ne!(v2, v1, "view ids are never handed out twice within a state");
    assert_eq!(k.state().blocks.len(), 0, "the invalidated block was not revived");
}

// ---------------------------------------------------------------------------
// nested provenance
// ---------------------------------------------------------------------------

#[test]
fn transitive_coverage_crosses_child_blocks() {
    let h = hist(4);
    let mut k = Kernel::new(store(), &h);
    let v = k.issue_view(&h).unwrap();
    let vw = k.view(v).unwrap().clone();

    let inner = vec![MsgId(1), MsgId(2)];
    let p1 = k.prepare(&h, def(1, v, vec![fold(&vw, &inner, vec![], "inner")], cover_with(&h, &inner))).unwrap();
    let AcceptOutcome::Committed { blocks, .. } = k.accept(&h, &p1).unwrap() else { panic!() };
    let inner_block = blocks[0];

    let outer = vec![MsgId(3), MsgId(4)];
    let ops = vec![fold(&vw, &outer, vec![inner_block], "outer")];
    // Messages 1 and 2 are accounted for only through the child block.
    let dispositions = vec![
        Disposition::cover(MsgId(1), 0),
        Disposition::cover(MsgId(2), 0),
        Disposition::cover(MsgId(3), 0),
        Disposition::cover(MsgId(4), 0),
    ];
    let p2 = k.prepare(&h, def(2, v, ops, dispositions)).unwrap();
    let AcceptOutcome::Committed { blocks, .. } = k.accept(&h, &p2).unwrap() else { panic!() };
    let outer_block = blocks[0];

    assert_eq!(
        k.state().blocks[&outer_block].children,
        vec![inner_block],
        "child provenance must be recorded, not flattened away"
    );
    let derived: Vec<MsgId> = k.transitive_sources(outer_block).into_iter().collect();
    assert_eq!(derived, vec![MsgId(1), MsgId(2), MsgId(3), MsgId(4)]);

    // Consuming a child does not discard it.
    assert!(k.state().blocks.contains_key(&inner_block));
    assert!(k.state().validate_provenance().is_ok());
}

// ---------------------------------------------------------------------------
// host binding, crash injection and recovery
// ---------------------------------------------------------------------------

fn committed_host(commits: usize) -> Host {
    let mut h = hist(5);
    let mut host = Host::bootstrap(store(), h.clone()).unwrap();
    for i in 0..commits {
        h = host.history.clone();
        let v = host.kernel.issue_view(&h).unwrap();
        let ids = vec![MsgId(5 - i as u64)];
        let ops = vec![fold(host.kernel.view(v).unwrap(), &ids, vec![], "s")];
        let p = host.kernel.prepare(&h, def(i as u64 + 1, v, ops, retain_all(&h))).unwrap();
        host.accept(&p).unwrap();
    }
    host
}

#[test]
fn accept_commits_durably_and_advances_the_log_once() {
    let h = hist(3);
    let mut host = Host::bootstrap(store(), h.clone()).unwrap();
    assert_eq!(host.log.records.len(), 2, "bootstrap writes one payload/commit pair");

    let v = host.kernel.issue_view(&h).unwrap();
    let ids = vec![MsgId(1)];
    let p = host.kernel.prepare(&h, def(1, v, vec![fold(host.kernel.view(v).unwrap(), &ids, vec![], "s")], cover_with(&h, &ids))).unwrap();
    let (outcome, durable) = host.accept(&p).unwrap();
    assert!(matches!(outcome, AcceptOutcome::Committed { commit_rev: CommitRev(1), .. }));
    assert_eq!(durable, Some(CommitRev(1)));
    assert_eq!(host.log.records.len(), 4);

    // The durable record carries exactly the state that was accepted.
    let State { commit_rev, blocks, .. } = host.kernel.state().clone();
    let recorded = match &host.log.records[2].kind {
        Kind::Payload { state } => state.clone(),
        _ => panic!("payload expected"),
    };
    assert_eq!(recorded.commit_rev, commit_rev);
    assert_eq!(recorded.blocks.len(), blocks.len());
    assert_eq!(recorded.binding, host.kernel.state().binding);
}

#[test]
fn crash_at_every_record_boundary_recovers_exactly_one_complete_state() {
    let mut host = Host::bootstrap(store(), hist(4)).unwrap();
    for n in 0..3u64 {
        let h = host.history.clone();
        let v = host.kernel.issue_view(&h).unwrap();
        let ids = vec![MsgId(n + 1)];
        let ops = vec![fold(host.kernel.view(v).unwrap(), &ids, vec![], "s")];
        let p = host.kernel.prepare(&h, def(n + 1, v, ops, cover_with(&h, &ids))).unwrap();
        host.accept(&p).unwrap();
    }
    let h = host.history.clone();
    let full = host.log.clone();
    let total = full.records.len();
    assert_eq!(total, 8);

    for boundary in 0..=total {
        let mut log = full.clone();
        log.truncate_to(boundary);
        let recovered = Host::recover(point(), h.clone(), log.clone());

        // Records are payload/commit pairs; the bootstrap pair is commit 0, so a
        // prefix of `boundary` records has commit revision boundary/2 - 1.
        let expected_commit = (boundary / 2).saturating_sub(1) as u64;
        match recovered {
            Ok(restarted) => {
                assert_eq!(
                    restarted.kernel.state().commit_rev,
                    CommitRev(expected_commit),
                    "boundary {} recovered an unexpected commit revision",
                    boundary
                );
                let st = restarted.kernel.state();
                assert_eq!(
                    st.blocks.len() as u64,
                    expected_commit,
                    "the recovered binding must be complete, never a hybrid"
                );
                assert_eq!(st.kernel_rev, KernelRev(expected_commit));
                assert_eq!(st.history_rev, h.rev());
                assert_eq!(st.binding, Binding::of(&h));
                assert!(st.validate_provenance().is_ok());
                // Idempotent: recovering the same log twice yields the same state.
                let again = Host::recover(point(), h.clone(), log.clone()).unwrap();
                assert_eq!(again.kernel.state(), st);
                // And the recovered kernel continues to work.
                let mut again_kernel = again.kernel;
                let v = again_kernel.issue_view(&h).unwrap();
                let ids = vec![MsgId(1)];
                let ops = vec![fold(again_kernel.view(v).unwrap(), &ids, vec![], "s")];
                let p = again_kernel.prepare(&h, def(100 + boundary as u64, v, ops, cover_with(&h, &ids))).unwrap();
                let AcceptOutcome::Committed { commit_rev, .. } = again_kernel.accept(&h, &p).unwrap() else { panic!() };
                assert_eq!(commit_rev, CommitRev(expected_commit + 1));
            }
            Err(RecoverError::Empty) => {
                assert!(boundary < 2, "boundary {} must not be empty", boundary);
            }
            Err(other) => panic!("boundary {} failed to recover: {:?}", boundary, other),
        }
    }
}

#[test]
fn torn_tail_is_an_uncommitted_candidate_and_is_discarded() {
    let host = committed_host(1);
    let mut log = host.log.clone();
    assert_eq!(log.records.len(), 4);

    log.tear_last(); // the commit record itself is half written
    let restarted = Host::recover(point(), host.history.clone(), log).unwrap();
    assert_eq!(restarted.kernel.state().commit_rev, CommitRev(0));
    assert!(restarted.kernel.state().blocks.is_empty());

    let mut log = host.log.clone();
    log.truncate_to(3); // payload written, commit decision never reached
    let restarted = Host::recover(point(), host.history.clone(), log).unwrap();
    assert_eq!(restarted.kernel.state().commit_rev, CommitRev(0), "materialisation without commit is not a commit");

    let mut log = host.log.clone();
    log.tear_at(2); // the payload itself is only partly written
    let restarted = Host::recover(point(), host.history.clone(), log).unwrap();
    assert_eq!(restarted.kernel.state().commit_rev, CommitRev(0));
}

#[test]
fn torn_or_damaged_interior_record_fails_closed() {
    let host = committed_host(3);
    assert_eq!(host.log.records.len(), 8);

    let mut log = host.log.clone();
    log.tear_at(2); // first payload, but later commits exist
    assert!(
        matches!(Host::recover(point(), host.history.clone(), log), Err(RecoverError::PayloadMismatch { .. })),
        "damage inside a committed prefix must not fall back to an earlier state"
    );

    let mut log = host.log.clone();
    log.tear_at(3);
    assert!(matches!(Host::recover(point(), host.history.clone(), log), Err(RecoverError::PayloadMismatch { .. })));
}

#[test]
fn missing_payload_or_swapped_payloads_are_rejected() {
    let host = committed_host(3);

    let mut log = host.log.clone();
    log.remove(2); // payload for commit 1 gone, commit record remains
    assert!(matches!(Host::recover(point(), host.history.clone(), log), Err(RecoverError::OrphanCommit { .. })));

    let mut log = host.log.clone();
    log.swap_kind(2, 4); // payloads of two valid records exchanged
    assert!(matches!(Host::recover(point(), host.history.clone(), log), Err(RecoverError::PayloadMismatch { .. })));

    let mut log = host.log.clone();
    log.remove(3); // commit 1 present, payload of commit 2 remains alone
    assert!(matches!(Host::recover(point(), host.history.clone(), log), Err(RecoverError::PayloadMismatch { .. })));
}

#[test]
fn retry_after_acknowledgement_loss_cannot_reapply_an_old_proposal() {
    let h = hist(4);
    let mut host = Host::bootstrap(store(), h.clone()).unwrap();

    let v = host.kernel.issue_view(&h).unwrap();
    let vw = host.kernel.view(v).unwrap().clone();
    let p1 = host.kernel.prepare(&h, def(1, v, vec![fold(&vw, &[MsgId(1)], vec![], "one")], cover_with(&h, &[MsgId(1)]))).unwrap();
    let (_, d1) = host.accept(&p1).unwrap();
    assert_eq!(d1, Some(CommitRev(1)));

    // The second proposal is prepared against the state after commit 1 and is
    // then committed: prepare/accept bases are never retro-fitted.
    let p2 = host.kernel.prepare(&h, def(2, v, vec![fold(&vw, &[MsgId(2)], vec![], "two")], cover_with(&h, &[MsgId(2)]))).unwrap();
    assert_eq!(p2.proposal.kernel_rev, KernelRev(1));
    let (_, d2) = host.accept(&p2).unwrap();
    assert_eq!(d2, Some(CommitRev(2)));

    // (a) The commit decision is durable but its acknowledgement was lost: the
    // retry returns the receipt and must not apply the proposal a second time.
    let mut restarted = Host::recover(point(), h.clone(), host.log.clone()).unwrap();
    assert_eq!(restarted.kernel.state().commit_rev, CommitRev(2));
    assert_eq!(
        restarted.kernel.accept(&h, &p2).unwrap(),
        AcceptOutcome::Duplicate { commit_rev: CommitRev(2) }
    );
    assert_eq!(restarted.kernel.state().commit_rev, CommitRev(2));
    assert_eq!(restarted.kernel.state().blocks.len(), 2, "no block was duplicated");

    // (b) The commit decision never reached the log: the retry is not already
    // applied. Its refs were fenced by the restart, so replaying the same bytes is
    // refused outright — the host must re-present and re-plan in the incarnation
    // it is running in, rather than reapply a pre-crash capability.
    let mut log = host.log.clone();
    log.truncate_to(4);
    let mut restarted = Host::recover(point(), h.clone(), log).unwrap();
    assert_eq!(restarted.kernel.state().commit_rev, CommitRev(1));
    assert_eq!(
        restarted.kernel.accept(&h, &p2).unwrap_err(),
        Fault::Ref {
            op: 0,
            index: 0,
            err: RefError::StaleIncarnation { view: v, issued: Incarnation(1), current: Incarnation(2) }
        },
        "the pre-crash capability does not survive the restart"
    );

    let v3 = restarted.kernel.issue_view(&h).unwrap();
    let retry = restarted.kernel
        .prepare(&h, def(2, v3, vec![fold(restarted.kernel.view(v3).unwrap(), &[MsgId(2)], vec![], "two")], cover_with(&h, &[MsgId(2)])))
        .unwrap();
    let (outcome, durable) = restarted.accept(&retry).unwrap();
    assert!(matches!(outcome, AcceptOutcome::Committed { commit_rev: CommitRev(2), .. }));
    assert_eq!(durable, Some(CommitRev(2)));

    // (c) After a *later* commit the same retry still cannot reapply or move a
    // revision: the re-planned proposal holds id 2, so the pre-crash body is a
    // reuse of that token, and the committed state is untouched.
    let v2 = restarted.kernel.issue_view(&h).unwrap();
    let p3 = restarted.kernel.prepare(&h, def(3, v2, vec![fold(restarted.kernel.view(v2).unwrap(), &[MsgId(3)], vec![], "three")], cover_with(&h, &[MsgId(3)]))).unwrap();
    restarted.accept(&p3).unwrap();
    assert_eq!(restarted.kernel.state().commit_rev, CommitRev(3));
    assert_eq!(
        restarted.kernel.accept(&h, &p2).unwrap_err(),
        Fault::TokenReused(ProposalId(2))
    );
    assert_eq!(restarted.kernel.state().commit_rev, CommitRev(3));
    assert_eq!(restarted.kernel.state().blocks.len(), 3);
}

#[test]
fn recovery_lifts_allocation_counters_above_the_recovered_state() {
    let host = committed_host(2);
    let mut kernel = host.log.recovered_kernel().unwrap();
    let max_block = kernel.state().blocks.keys().map(|b| b.0).max().unwrap_or(0);
    let max_view = kernel.state().views.keys().map(|v| v.0).max().unwrap_or(0);

    let v = kernel.issue_view(&host.history).unwrap();
    assert!(v.0 >= max_view, "recovered view allocation must not reuse a live id");

    let ids = vec![MsgId(1)];
    let p = kernel.prepare(&host.history, def(9, v, vec![fold(kernel.view(v).unwrap(), &ids, vec![], "s")], retain_all(&host.history))).unwrap();
    let AcceptOutcome::Committed { blocks, .. } = kernel.accept(&host.history, &p).unwrap() else { panic!() };
    assert!(blocks[0].0 > max_block, "recovered block allocation must not reuse a live id");
}

#[test]
fn a_view_issued_after_the_last_commit_is_not_a_durable_capability() {
    let h = hist(3);
    let mut host = Host::bootstrap(store(), h.clone()).unwrap();
    let durable_log = host.log.clone();

    let v = host.kernel.issue_view(&h).unwrap(); // publication mutates in-memory state only
    assert_eq!(host.log, durable_log, "issuing a view writes no durable record");

    let restarted = Host::recover(point(), h.clone(), durable_log).unwrap();
    assert_eq!(restarted.kernel.view(v), None, "an unpublished view does not survive a restart");
    let k = restarted.kernel;
    assert_eq!(
        k.prepare(&h, def(1, v, vec![], retain_all(&h))).unwrap_err(),
        Fault::Defect(Defect::UnknownBaseView(v))
    );
}

#[test]
fn recovery_rejects_a_log_written_by_a_different_store() {
    let h = hist(3);
    let mut host = Host::bootstrap(other_store(), h.clone()).unwrap();
    accept_fold(&mut host, &h, 1, &[MsgId(1)]);

    // The caller's point names the store it owns; the records name another one.
    assert_eq!(
        Host::recover(point(), h.clone(), host.log.clone()).unwrap_err(),
        RecoverError::ForeignStore { expected: store(), found: other_store() },
        "recovery must not adopt records from another store"
    );
    // The point that matches the records recovers: the rejection is identity, not luck.
    assert!(Host::recover(RecoveryPoint::first(other_store()), h.clone(), host.log.clone()).is_ok());
}

#[test]
fn recovery_rejects_a_durable_view_cut_in_another_store() {
    let host = committed_host(1);
    let mut log = host.log.clone();
    for r in log.records.iter_mut() {
        if let Kind::Payload { state } = &mut r.kind {
            for v in state.views.values_mut() {
                v.store = other_store();
            }
        }
    }
    assert_eq!(
        Host::recover(point(), host.history.clone(), log).unwrap_err(),
        RecoverError::InvalidState(Fault::Defect(Defect::ForeignViewStore {
            view: ViewId(0),
            expected: store(),
            found: other_store()
        })),
        "a durable view naming another store is damage, not a record"
    );
}

#[test]
fn references_from_a_previous_incarnation_are_rejected_after_restart() {
    // Identity is `(incarnation, view id)`, not the bare view counter: restarting
    // reissues view ids from the last durable state, so the counter alone cannot
    // tell a capability minted before the crash from one minted after it.
    let h = hist(3);
    let mut host = Host::bootstrap(store(), h.clone()).unwrap();
    accept_fold(&mut host, &h, 1, &[MsgId(1)]);
    let durable_log = host.log.clone();

    // A view that only ever existed in RAM: no record of it is durable, so the
    // restart has no reason not to issue the same id again.
    let v = host.kernel.issue_view(&h).unwrap();
    let precrash = host.kernel.view(v).unwrap().msg_ref(MsgId(2)).unwrap();
    assert_eq!(host.log, durable_log, "issuing a view writes no durable record");

    let mut restarted = Host::recover(point(), h.clone(), durable_log).unwrap();
    let reissued = restarted.kernel.issue_view(&h).unwrap();
    assert_eq!(reissued, v, "the view id is reissued after restart");
    let fresh = restarted.kernel.view(reissued).unwrap().msg_ref(MsgId(2)).unwrap();
    assert_ne!(precrash, fresh, "same store, same view id, same content: only the incarnation differs");

    assert_eq!(
        restarted.kernel.validate_ref(&h, &precrash),
        Err(RefError::StaleIncarnation { view: v, issued: Incarnation(1), current: Incarnation(2) }),
        "the pre-crash capability is fenced even though its view id is live again"
    );
    assert_eq!(restarted.kernel.validate_ref(&h, &fresh), Ok(()), "the freshly issued ref validates");
}

#[test]
fn recovery_refuses_to_lower_the_incarnation() {
    let host = committed_host(1);

    assert_eq!(
        Host::recover(RecoveryPoint { store: store(), incarnation_floor: Incarnation(7) }, host.history.clone(), host.log.clone())
            .unwrap_err(),
        RecoverError::IncarnationRegressed { durable: Incarnation(1), floor: Incarnation(7) },
        "a floor above the durable incarnation is a rollback, not a restart"
    );

    // A floor exactly at the durable incarnation is the normal case and still
    // opens a new incarnation: the floor is a lower bound, not a ceiling.
    let ok = Host::recover(
        RecoveryPoint { store: store(), incarnation_floor: Incarnation(1) },
        host.history.clone(),
        host.log.clone(),
    )
    .unwrap();
    assert_eq!(ok.kernel.state().incarnation, Incarnation(2));
}

#[test]
fn a_stale_recovery_point_voids_the_fence_instead_of_detecting_the_rollback() {
    let h = hist(4);
    let mut host = Host::bootstrap(store(), h.clone()).unwrap();
    accept_fold(&mut host, &h, 1, &[MsgId(1)]);
    let backup = host.log.clone(); // an older durable image
    let checkpoint = host.recovery_point(); // the only evidence outside the log

    // The store keeps running after a restart: more work, and a capability that
    // will be abandoned by the rollback.
    let mut host = Host::recover(checkpoint, h.clone(), backup.clone()).unwrap();
    accept_fold(&mut host, &h, 2, &[MsgId(2)]);
    let v = host.kernel.issue_view(&h).unwrap();
    let abandoned = host.kernel.view(v).unwrap().msg_ref(MsgId(3)).unwrap();
    let newer = host.recovery_point();
    assert!(newer.incarnation_floor > checkpoint.incarnation_floor, "recovery advanced the floor");

    // Installing the backup over the live store is refused. Every counter inside
    // the backup agrees with itself, so the floor is the only thing that can tell.
    assert_eq!(
        Host::recover(newer, h.clone(), backup.clone()).unwrap_err(),
        RecoverError::IncarnationRegressed { durable: Incarnation(1), floor: newer.incarnation_floor }
    );

    // With the stale point the restore is accepted — and that is the whole
    // guarantee: the fence outranks the log, so the host who keeps the newer
    // floor stops here. A host that restores the *whole* backup set rolls the
    // incarnation back with it, and the fence has nothing left to compare.
    let mut rolled = Host::recover(checkpoint, h.clone(), backup).unwrap();
    assert_eq!(rolled.kernel.state().commit_rev, CommitRev(1), "the rollback lost the later commit");
    assert_eq!(rolled.kernel.state().incarnation, Incarnation(2), "the restored logs agree: this looks like the same restart");
    assert_eq!(
        rolled.kernel.validate_ref(&h, &abandoned),
        Err(RefError::UnknownView(v)),
        "the view itself did not survive the rollback"
    );

    // Re-publishing views over the same selection walks the restored counter
    // back up to the id the abandoned capability names. The kernel cannot tell
    // this world from the one it minted the capability in, and neither can the
    // host: documenting it beats pretending otherwise.
    let mut again = ViewId(0);
    for _ in 0..v.0 {
        again = rolled.kernel.issue_view(&h).unwrap();
    }
    assert_eq!(again, v, "the counter rolled back with the state and catches up again");
    assert_eq!(
        rolled.kernel.validate_ref(&h, &abandoned),
        Ok(()),
        "a self-consistent restore revives a capability minted after the snapshot"
    );
}

#[test]
fn recovery_with_a_matching_point_and_floor_succeeds_and_bumps_the_incarnation() {
    let (h, host) = accepted_fold(3, &[MsgId(1)]);
    let committed_view = *host.kernel.state().views.keys().next().unwrap();
    let precrash = host.kernel.view(committed_view).unwrap().msg_ref(MsgId(1)).unwrap();

    let mut restarted = Host::recover(host.recovery_point(), h.clone(), host.log.clone()).unwrap();
    assert_eq!(
        restarted.kernel.state().incarnation,
        Incarnation(2),
        "a matching point recovers, and every recovery opens a new incarnation"
    );
    assert!(restarted.kernel.state().views.contains_key(&committed_view), "committed views still load");
    assert_eq!(
        restarted.kernel.validate_ref(&h, &precrash),
        Err(RefError::StaleIncarnation {
            view: committed_view,
            issued: Incarnation(1),
            current: Incarnation(2)
        }),
        "a view that loads is not a live capability"
    );

    let p = fold_candidate(&mut restarted, &h, 2, &[MsgId(2)], cover_with(&h, &[MsgId(2)]));
    restarted.accept(&p).unwrap();
    let v = restarted.kernel.issue_view(&h).unwrap();
    let fresh = restarted.kernel.view(v).unwrap().msg_ref(MsgId(3)).unwrap();
    assert_eq!(restarted.kernel.validate_ref(&h, &fresh), Ok(()), "freshly issued refs validate");
    assert_eq!(restarted.recovery_point().incarnation_floor, Incarnation(2), "the point follows the kernel");
}

#[test]
fn restart_without_an_intervening_commit_recovers_after_the_fence_is_persisted() {
    // The incarnation bump lives only in memory until something durable records
    // it. A second restart then holds the log's older incarnation and the floor
    // the host legitimately persisted, and reports a normal restart as a
    // rollback: the store cannot start at all. `persist_fence` is the only way to
    // obtain a point that is already durable, and therefore safe to persist.
    let (h, host) = accepted_fold(3, &[MsgId(1)]);
    let mut first = Host::recover(host.recovery_point(), h.clone(), host.log.clone()).unwrap();
    assert_eq!(first.kernel.state().incarnation, Incarnation(2));
    assert_eq!(first.log, host.log, "recovery writes nothing");

    let records = first.log.records.len();
    let safe = first.persist_fence().unwrap();
    assert_eq!(first.log.records.len(), records + 2, "the fence records one payload/commit pair");
    assert_eq!(safe.incarnation_floor, Incarnation(2), "the returned point is the durable one");

    let second = Host::recover(safe, h.clone(), first.log.clone()).unwrap();
    assert_eq!(
        second.kernel.state().incarnation,
        Incarnation(3),
        "a restart after a durable fence recovers instead of reporting a rollback"
    );
}

#[test]
fn capabilities_minted_before_the_fence_was_persisted_are_fenced_after_the_next_restart() {
    // `(incarnation, view id)` separates capabilities only while the incarnation
    // is not reissued. Two restarts from an unchanged log both open
    // `Incarnation(2)`, both reissue `ViewId(1)`, and the abandoned capability
    // validates again — the identity repeats itself. Recording the bump makes the
    // second restart open `Incarnation(3)` and the old ref dies with its run.
    let (h, host) = accepted_fold(3, &[MsgId(1)]);

    let mut first = Host::recover(host.recovery_point(), h.clone(), host.log.clone()).unwrap();
    let safe = first.persist_fence().unwrap();
    // Issued after the fence, exactly as the host obligation prescribes; it is
    // still RAM-only, so the next restart has no reason not to reuse the id.
    let v = first.kernel.issue_view(&h).unwrap();
    let abandoned = first.kernel.view(v).unwrap().msg_ref(MsgId(2)).unwrap();

    let mut second = Host::recover(safe, h.clone(), first.log.clone()).unwrap();
    let reissued = second.kernel.issue_view(&h).unwrap();
    assert_eq!(reissued, v, "the view id is reissued from the durable state");
    assert_eq!(
        second.kernel.validate_ref(&h, &abandoned),
        Err(RefError::StaleIncarnation { view: v, issued: Incarnation(2), current: Incarnation(3) }),
        "the incarnation the capability was minted in never comes back"
    );
    let fresh = second.kernel.view(reissued).unwrap().msg_ref(MsgId(2)).unwrap();
    assert_eq!(second.kernel.validate_ref(&h, &fresh), Ok(()), "the freshly issued ref validates");
}

#[test]
fn a_commit_after_recovery_also_persists_the_incarnation() {
    // A commit records the whole state, incarnation included, so a host that does
    // work immediately after recovery does not need to call `persist_fence` first.
    let (h, host) = accepted_fold(3, &[MsgId(1)]);
    let mut restarted = Host::recover(host.recovery_point(), h.clone(), host.log.clone()).unwrap();
    accept_fold(&mut restarted, &h, 2, &[MsgId(2)]);

    let again = Host::recover(restarted.recovery_point(), h.clone(), restarted.log.clone()).unwrap();
    assert_eq!(again.kernel.state().incarnation, Incarnation(3), "the commit made the bump durable");
}


#[test]
fn rewrite_transitions_are_ordered_by_commit_revision() {
    let (mut h, mut host) = accepted_fold(3, &[MsgId(1)]);

    let authored = h.carry_all();
    h.rewrite(&authored).unwrap();
    host.history = h.clone();
    let (outcome, commit_rev) = host.reconcile().unwrap();
    assert!(matches!(outcome, Reconciliation::Reconciled { .. }));
    assert_eq!(commit_rev, Some(CommitRev(2)), "a rewrite transition occupies a commit revision");

    let restarted = Host::recover(point(), h.clone(), host.log.clone()).unwrap();
    assert_eq!(restarted.kernel.state().epoch, h.epoch());
    assert_eq!(restarted.kernel.state().commit_rev, CommitRev(2));
    assert_eq!(restarted.kernel.state().binding, Binding::of(&h));
    assert_eq!(restarted.kernel.state().blocks.len(), 1);
}

// ---------------------------------------------------------------------------
// display formatting is compatibility, not identity
// ---------------------------------------------------------------------------

#[test]
fn display_spelling_is_compatibility_only() {
    let mut h = History::new();
    h.append("first");
    assert_eq!(h.items()[0].display(), "m00001");
    for _ in 0..99_999 {
        h.append("filler");
    }
    assert_eq!(h.items()[99_999].display(), "m100000");
    assert_ne!(h.items()[0].display(), h.items()[99_999].display());
}

// ---------------------------------------------------------------------------
// acceptance re-derives the candidate instead of trusting it
// ---------------------------------------------------------------------------

#[test]
fn a_candidate_altered_after_validation_is_not_committed() {
    let h = hist(3);
    let mut k = Kernel::new(store(), &h);
    let v = k.issue_view(&h).unwrap();
    let vw = k.view(v).unwrap().clone();
    let ids = vec![MsgId(1)];
    let mut p = k
        .prepare(&h, def(1, v, vec![fold(&vw, &ids, vec![], "honest")], cover_with(&h, &ids)))
        .unwrap();
    let before = snapshot(&k);

    // The host approves a candidate and then the candidate itself is rewritten
    // (host-side adapter editing, a replayed copy, a stale buffer). Acceptance
    // must commit only what the kernel re-derives from the history, never the
    // bytes that happen to travel in the candidate.
    p.blocks[0].summary = "rewritten after validation".to_string();
    assert_eq!(k.accept(&h, &p), Err(Fault::Defect(Defect::PlanDrift)));
    assert_eq!(snapshot(&k), before, "a rejected candidate leaves no trace");

    // The same holds for a tampered source list: identity and order are part of
    // what was validated, so a substituted source is drift, not a new plan.
    let mut p = k
        .prepare(&h, def(1, v, vec![fold(&vw, &ids, vec![], "honest")], cover_with(&h, &ids)))
        .unwrap();
    p.blocks[0].sources[0].content = "different text".to_string();
    assert_eq!(k.accept(&h, &p), Err(Fault::Defect(Defect::PlanDrift)));
    assert_eq!(snapshot(&k), before);
}

#[test]
fn sources_must_be_declared_in_history_order() {
    let h = hist(3);
    let mut k = Kernel::new(store(), &h);
    let v = k.issue_view(&h).unwrap();
    let vw = k.view(v).unwrap().clone();
    let before = snapshot(&k);

    // Declaring message 2 before message 1 reorders the source material even
    // though both identities and their content are untouched.
    let ops = vec![fold(&vw, &[MsgId(2), MsgId(1)], vec![], "reordered")];
    let prepared = k.prepare(&h, def(1, v, ops, cover_with(&h, &[MsgId(1), MsgId(2)])));
    assert_eq!(prepared, Err(Fault::Defect(Defect::SourceOrder { op: 0 })));
    assert_eq!(snapshot(&k), before);
}

// ---------------------------------------------------------------------------
// review repair: epoch fencing vs receipts, explicit projection, view selection
// ---------------------------------------------------------------------------

#[test]
fn a_committed_proposal_from_an_older_epoch_is_rejected_not_receipted() {
    let mut h = hist(3);
    let mut host = Host::bootstrap(store(), h.clone()).unwrap();
    let v = host.kernel.issue_view(&h).unwrap();
    let ids = vec![MsgId(1)];
    let ops = vec![fold(host.kernel.view(v).unwrap(), &ids, vec![], "folded")];
    let p = host.kernel.prepare(&h, def(1, v, ops, cover_with(&h, &ids))).unwrap();
    host.accept(&p).unwrap();
    assert_eq!(host.kernel.receipt(ProposalId(1)), Some(CommitRev(1)));

    // Same epoch, same token: an acknowledgement-losing retry still gets its receipt.
    assert_eq!(host.kernel.accept(&h, &p).unwrap(), AcceptOutcome::Duplicate { commit_rev: CommitRev(1) });

    let authored = h.carry_all();
    h.rewrite(&authored).unwrap();
    host.history = h.clone();
    let (outcome, _) = host.reconcile().unwrap();
    assert!(matches!(outcome, Reconciliation::Reconciled { .. }));

    // The token now identifies a proposal from a dead epoch: replaying it is a
    // rejection, never a receipt, because acceptance would authorise an old
    // generation's view of the history.
    assert_eq!(host.kernel.accept(&h, &p), Err(Fault::EpochMismatch { expected: Epoch(1), found: Epoch(2) }));
    assert_eq!(host.kernel.receipt(ProposalId(1)), Some(CommitRev(1)), "the historical receipt stays readable");
}

#[test]
fn accepted_projection_is_explicit_and_survives_recovery() {
    let h = hist(4);
    let mut host = Host::bootstrap(store(), h.clone()).unwrap();
    let v = host.kernel.issue_view(&h).unwrap();
    let ids = vec![MsgId(1), MsgId(2), MsgId(3)];
    let ops = vec![fold(host.kernel.view(v).unwrap(), &ids, vec![], "folded 1..3")];
    let dispositions = vec![
        Disposition::cover(MsgId(1), 0),
        Disposition::cover(MsgId(2), 0),
        Disposition::pinned_cover(MsgId(3), 0),
        Disposition::omit(MsgId(4), OmitReason::PolicyBudget),
    ];
    let p = host.kernel.prepare(&h, def(1, v, ops, dispositions)).unwrap();
    host.accept(&p).unwrap();

    let block = *host.kernel.state().blocks.keys().next().expect("one committed block");
    let projection = host.kernel.projection().unwrap().expect("an accepted projection");
    assert_eq!(projection.len(), 4);
    assert_eq!(projection[0].accounted, Accounted { retain: false, cover: Some(block), omit: None });
    assert_eq!(projection[1].accounted, Accounted { retain: false, cover: Some(block), omit: None });
    assert_eq!(
        projection[2].accounted,
        Accounted { retain: true, cover: Some(block), omit: None },
        "retained *and* covered is a pinned item, not a contradiction"
    );
    assert_eq!(projection[3].accounted, Accounted { retain: false, cover: None, omit: Some(OmitReason::PolicyBudget) });

    let restarted = Host::recover(point(), host.history.clone(), host.log.clone()).unwrap();
    assert_eq!(restarted.kernel.projection().unwrap(), Some(projection), "the projection is committed state");
}

#[test]
fn a_rewrite_that_invalidates_coverage_leaves_an_explicit_gap() {
    let mut h = hist(3);
    let mut host = Host::bootstrap(store(), h.clone()).unwrap();
    let v = host.kernel.issue_view(&h).unwrap();
    let ids = vec![MsgId(1), MsgId(2)];
    let ops = vec![fold(host.kernel.view(v).unwrap(), &ids, vec![], "folded")];
    let dispositions =
        vec![Disposition::cover(MsgId(1), 0), Disposition::cover(MsgId(2), 0), Disposition::retain(MsgId(3))];
    let p = host.kernel.prepare(&h, def(1, v, ops, dispositions)).unwrap();
    host.accept(&p).unwrap();
    assert!(host.kernel.projection().unwrap().is_some());

    // Same raw identity, changed content: the block's source binding is broken.
    let authored = vec![
        Authored::carry(&h.items()[0]),
        Authored { carry: Some(MsgId(2)), content: "edited text".to_string(), group: None },
        Authored::carry(&h.items()[2]),
    ];
    h.rewrite(&authored).unwrap();
    host.history = h.clone();
    let (outcome, _) = host.reconcile().unwrap();
    assert!(matches!(outcome, Reconciliation::Reconciled { .. }));

    // Message 1 was represented only by the invalidated block: the accepted
    // projection now has a gap that must be re-planned, and saying so is the
    // point — a stale claim of coverage would be worse than an error.
    assert_eq!(host.kernel.projection(), Err(ProjectionError::Unaccounted(MsgId(1))));
    let st = host.kernel.state();
    assert!(st.blocks.is_empty(), "the invalidated block is dropped");
    assert_eq!(st.accounting.get(&MsgId(1)).and_then(|a| a.cover), None);
    assert_eq!(st.accounting.get(&MsgId(3)).map(|a| a.retain), Some(true), "unaffected retention survives");
}

#[test]
fn a_view_selection_with_an_unknown_identity_is_rejected_atomically() {
    let h = hist(3);
    let mut k = Kernel::new(store(), &h);
    let before = snapshot(&k);
    assert_eq!(k.issue_filtered_view(&h, &[MsgId(1), MsgId(99)]), Err(ViewError::UnknownMessage(MsgId(99))));
    assert_eq!(snapshot(&k), before, "no view is allocated and no partial selection is presented");
}

#[test]
fn a_view_selection_out_of_history_order_is_rejected_atomically() {
    let h = hist(3);
    let mut k = Kernel::new(store(), &h);
    let before = snapshot(&k);
    assert_eq!(
        k.issue_filtered_view(&h, &[MsgId(3), MsgId(1)]),
        Err(ViewError::NotAscending { previous: MsgId(3), found: MsgId(1) })
    );
    assert_eq!(snapshot(&k), before);
}

#[test]
fn a_retained_message_cannot_also_be_omitted() {
    let h = hist(2);
    let mut k = Kernel::new(store(), &h);
    let v = k.issue_view(&h).unwrap();
    let before = snapshot(&k);
    let dispositions = vec![
        Disposition { msg: MsgId(1), retain: true, cover: None, omit: Some(OmitReason::PolicyBudget) },
        Disposition::retain(MsgId(2)),
    ];
    assert_eq!(
        k.prepare(&h, def(1, v, vec![], dispositions)),
        Err(Fault::Defect(Defect::ContradictoryDisposition(MsgId(1))))
    );
    assert_eq!(snapshot(&k), before);
}

#[test]
fn a_reconciliation_attempt_without_a_rewrite_is_reported_and_writes_nothing() {
    let h = hist(3);
    let mut host = Host::bootstrap(store(), h.clone()).unwrap();
    let log = host.log.clone();
    let before = snapshot(&host.kernel);
    let (outcome, durable) = host.reconcile().expect("a non-rewrite reconciliation is a verdict, not a durability failure");
    assert_eq!(
        outcome,
        Reconciliation::Rejected(ReconcileReject::NotARewrite { kernel_epoch: Epoch(1), history_epoch: Epoch(1) })
    );
    assert_eq!(durable, None);
    assert_eq!(host.log, log, "a rejected reconciliation writes no journal record");
    assert_eq!(snapshot(&host.kernel), before);
}

#[test]
fn cross_store_references_are_rejected_even_with_identical_bytes() {
    // Two stores started from byte-identical history. Every counter in both begins
    // at zero, so the view ids collide and the refs are equal in every component
    // except the store: only the store can tell them apart. This is the case the
    // prototype previously reported as a documented boundary.
    let h_a = hist(3);
    let h_b = hist(3);
    let mut k_a = Kernel::new(store(), &h_a);
    let mut k_b = Kernel::new(other_store(), &h_b);
    let va = k_a.issue_view(&h_a).unwrap();
    let vb = k_b.issue_view(&h_b).unwrap();
    let foreign = k_b.view(vb).unwrap().msg_ref(MsgId(1)).unwrap();
    let own = k_a.view(va).unwrap().msg_ref(MsgId(1)).unwrap();

    assert_eq!(va, vb, "view ids are per-store counters");
    assert_eq!(
        k_a.validate_ref(&h_a, &foreign),
        Err(RefError::ForeignStore { expected: store(), found: other_store() }),
        "a ref minted by another store is foreign, not structurally indistinguishable"
    );
    assert_eq!(k_a.validate_ref(&h_a, &own), Ok(()), "the store's own refs still validate");
    assert_eq!(
        k_b.validate_ref(&h_b, &own),
        Err(RefError::ForeignStore { expected: other_store(), found: store() }),
        "the rejection is symmetric"
    );
}

#[test]
fn recovery_rejects_a_committed_projection_that_dangles() {
    let h = hist(3);
    let mut host = Host::bootstrap(store(), h.clone()).unwrap();
    assert_eq!(host.kernel.projection().unwrap(), None, "nothing is accepted before the first commit");
    let v = host.kernel.issue_view(&h).unwrap();
    let ids = vec![MsgId(1), MsgId(2)];
    let ops = vec![fold(host.kernel.view(v).unwrap(), &ids, vec![], "folded")];
    let p = host.kernel.prepare(&h, def(1, v, ops, cover_with(&h, &ids))).unwrap();
    host.accept(&p).unwrap();
    let block = *host.kernel.state().blocks.keys().next().unwrap();
    assert_eq!(host.kernel.projection().unwrap().unwrap()[0].accounted.cover, Some(block));

    // Damage the committed record so the accepted projection points at a block
    // the payload no longer contains: recovery must fail closed, not present a
    // projection it cannot substantiate.
    let mut log = host.log.clone();
    for r in log.records.iter_mut() {
        if let Kind::Payload { state } = &mut r.kind {
            state.blocks.clear();
        }
    }
    assert_eq!(
        Host::recover(point(), h.clone(), log).unwrap_err(),
        RecoverError::InvalidState(Fault::Projection(ProjectionError::DanglingCover { msg: MsgId(1), block }))
    );
}

// ---------------------------------------------------------------------------
// host durability gate is all-or-nothing across kernel and log
// ---------------------------------------------------------------------------

/// A failed durability gate must not leave the in-memory kernel ahead of the log.
#[test]
fn host_accept_rejected_by_the_durability_gate_does_not_advance_the_in_memory_kernel() {
    let (h, mut host) = accepted_fold(3, &[MsgId(1)]);
    assert_eq!(host.kernel.state().commit_rev, CommitRev(1));

    // Crash damage: the commit decision for revision 1 never reached the medium,
    // so the log ends at commit 0 while the kernel still believes it is at 1.
    host.log.records.pop();

    // A second proposal, prepared against a fresh view (view allocation itself is
    // ordinary in-memory progress, so the reference snapshot is taken after it).
    let p2 = fold_candidate(&mut host, &h, 2, &[MsgId(2)], cover_with(&h, &[MsgId(2)]));
    let before = snapshot(&host.kernel);
    let log_before = host.log.clone();
    assert_eq!(
        host.accept(&p2).unwrap_err(),
        HostError::NotDurable(DurabilityError::NotNextCommit { last: 0, candidate: 2 })
    );

    // All-or-nothing: no record was appended, and the kernel is byte-identical to
    // the state it had before the rejected call, so it cannot be a commit ahead.
    assert_eq!(
        host.kernel.state().commit_rev,
        before.commit_rev,
        "the in-memory kernel advanced past the durable log"
    );
    assert_eq!(snapshot(&host.kernel), before, "a failed durability gate rolls the in-memory kernel back");
    assert_eq!(host.log, log_before, "a failed durability gate appends nothing");
}

/// The same all-or-nothing rule on the rewrite path.
#[test]
fn host_reconcile_rejected_by_the_durability_gate_does_not_advance_the_in_memory_kernel() {
    let (mut h, mut host) = accepted_fold(3, &[MsgId(1)]);
    host.log.records.pop(); // the commit decision for revision 1 was lost

    let authored = h.carry_all();
    h.rewrite(&authored).unwrap();
    host.history = h.clone();
    let before = snapshot(&host.kernel);
    let log_before = host.log.clone();

    assert_eq!(
        host.reconcile().unwrap_err(),
        HostError::NotDurable(DurabilityError::NotNextCommit { last: 0, candidate: 2 })
    );

    assert_eq!(
        host.kernel.state().epoch,
        before.epoch,
        "the in-memory kernel moved into the new epoch without a durable record"
    );
    assert_eq!(snapshot(&host.kernel), before, "a failed durability gate rolls the in-memory kernel back");
    assert_eq!(host.log, log_before, "a failed durability gate appends nothing");
}

// ---------------------------------------------------------------------------
// load-time projection enforces the accept-time coverage predicate
// ---------------------------------------------------------------------------

/// Recovery must reject a cover that names a block which does not represent the message.
#[test]
fn recovery_rejects_coverage_by_a_block_that_does_not_cover_the_message() {
    let (h, host) = accepted_fold(3, &[MsgId(1), MsgId(2)]);
    let block = *host.kernel.state().blocks.keys().next().unwrap();
    assert!(host.kernel.projection().unwrap().is_some());

    // Forge the committed record: message 3 is now claimed as covered by the
    // block. The block exists and shares the epoch, but its sources are only
    // messages 1 and 2 — the claim is false and must not survive a restart.
    let mut log = host.log.clone();
    for r in log.records.iter_mut() {
        if let Kind::Payload { state } = &mut r.kind {
            if let Some(a) = state.accounting.get_mut(&MsgId(3)) {
                *a = Accounted { retain: false, cover: Some(block), omit: None };
            }
        }
    }
    assert_eq!(
        Host::recover(point(), h.clone(), log).unwrap_err(),
        RecoverError::InvalidState(Fault::Projection(ProjectionError::CoverNotInBlock { msg: MsgId(3), block }))
    );
}

/// Recovery must reject accounting for a message the committed binding does not hold.
#[test]
fn recovery_rejects_accounting_for_a_message_outside_the_binding() {
    let (h, host) = accepted_fold(3, &[MsgId(1), MsgId(2)]);

    // Forge a stale disposition for a message that no longer exists in the
    // committed binding: the projection is a disposition of *the* binding.
    let mut log = host.log.clone();
    for r in log.records.iter_mut() {
        if let Kind::Payload { state } = &mut r.kind {
            if !state.accounting.is_empty() {
                state.accounting.insert(MsgId(99), Accounted { retain: true, cover: None, omit: None });
            }
        }
    }
    assert_eq!(
        Host::recover(point(), h.clone(), log).unwrap_err(),
        RecoverError::InvalidState(Fault::Projection(ProjectionError::UnboundAccounting { msg: MsgId(99) }))
    );
}

/// Positive control: pinned coverage and a legal post-rewrite gap both still recover.
#[test]
fn recovery_accepts_pinned_coverage_and_a_legal_post_rewrite_gap() {
    let mut h = hist(3);
    let mut host = Host::bootstrap(store(), h.clone()).unwrap();
    let pinned = vec![
        Disposition::pinned_cover(MsgId(1), 0),
        Disposition::cover(MsgId(2), 0),
        Disposition::retain(MsgId(3)),
    ];
    let p = fold_candidate(&mut host, &h, 1, &[MsgId(1), MsgId(2)], pinned);
    host.accept(&p).unwrap();
    let block = *host.kernel.state().blocks.keys().next().unwrap();
    let projection = host.kernel.projection().unwrap().unwrap();
    assert_eq!(
        projection[0].accounted,
        Accounted { retain: true, cover: Some(block), omit: None },
        "retained and covered at once is legal"
    );

    // A retained-and-covered entry, and coverage of a message the block really
    // represents, are exactly what recovery must accept.
    let restarted = Host::recover(point(), h.clone(), host.log.clone()).unwrap();
    assert_eq!(restarted.kernel.projection().unwrap(), Some(projection), "pinned coverage survives recovery");

    // Same raw identity, changed content: the block's source binding is broken,
    // so coverage lapses into an explicit, legal gap that must be re-planned.
    let authored = vec![
        Authored::carry(&h.items()[0]),
        Authored { carry: Some(MsgId(2)), content: "edited text".to_string(), group: None },
        Authored::carry(&h.items()[2]),
    ];
    h.rewrite(&authored).unwrap();
    host.history = h.clone();
    let (outcome, durable) = host.reconcile().unwrap();
    assert!(matches!(outcome, Reconciliation::Reconciled { .. }));
    assert_eq!(durable, Some(CommitRev(2)));

    let restarted = Host::recover(point(), h.clone(), host.log.clone()).unwrap();
    assert_eq!(
        restarted.kernel.projection(),
        Err(ProjectionError::Unaccounted(MsgId(2))),
        "a legal gap still recovers; only a false coverage claim is rejected"
    );
}

// ---------------------------------------------------------------------------
// Recovery validates the supplied history against the committed binding
// ---------------------------------------------------------------------------

#[test]
fn recovery_rejects_a_history_that_contradicts_the_committed_binding() {
    let host = Host::bootstrap(store(), hist(3)).unwrap();
    let log = host.log.clone();

    // Same identities and order, different contents: a substituted or drifted
    // history. The durable binding names the original bytes, so recovery must
    // refuse the pairing rather than hand back two disagreeing authorities.
    let mut drifted = History::new();
    for i in 0..3 {
        drifted.append(format!("DIFFERENT {}", i + 1));
    }
    let err = Host::recover(point(), drifted, log.clone()).unwrap_err();
    assert!(
        matches!(err, RecoverError::InvalidState(Fault::Bind(BindError::PrefixDiverged { at: 0 }))),
        "recovery must reject a history that diverges from the committed binding, got {err:?}"
    );

    // The same log with the history it was bound to still recovers.
    let replay = Host::bootstrap(store(), hist(3)).unwrap();
    assert_eq!(replay.log, log, "bootstrap is deterministic for the same history");
    assert!(Host::recover(point(), hist(3), log).is_ok(), "the bound history must still recover");
}

#[test]
fn recovery_rejects_a_history_that_is_shorter_than_the_committed_binding() {
    let host = Host::bootstrap(store(), hist(3)).unwrap();
    let err = Host::recover(point(), hist(2), host.log.clone()).unwrap_err();
    assert!(
        matches!(err, RecoverError::InvalidState(Fault::Bind(BindError::Truncated { .. }))),
        "a history shorter than the committed binding cannot certify the store, got {err:?}"
    );
}
