//! Executable conformance tests for the transactional prototype.
//!
//! One file, one binary, no filesystem access: everything runs in memory, so the
//! compiled test binary can be executed directly by a reviewer without cargo.

use folder_core::history::{Authored, GroupError, History};
use folder_core::identity::RecoveryPoint;
use folder_core::journal::{DurabilityError, Host, HostError, Kind, Log, RecoverError};
use folder_core::kernel::{
    AcceptOutcome, BindError, Binding, Defect, Disposition, Fault, FoldRange, Kernel, OmitReason, Op, Prepared,
    Accounted, BlockStatus, ProjectionError, ProposalDef, RefError, ReconcileReject, Reconciliation, Rendered,
    Retirement, State, View, ViewError,
};
use folder_core::{BlockId, CommitRev, Epoch, GroupId, Incarnation, KernelRev, MsgId, ProposalId, Seq, StoreId, ViewId};

// ---------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------

/// Recover the default namespace under a lifetime minted for this restart.
///
/// Recovery always takes an identity: the incarnation in the log died with the
/// process that wrote it. A test that recovers the same population twice must mint
/// its own second lifetime — two recoveries of one store never share one (recovery
/// spec I1) — which is why this helper deliberately is not the only entry point.
fn restart(h: History, log: Log) -> Result<Host, RecoverError> {
    Host::recover(RecoveryPoint::fencing_only(StoreId(0)), h, log, Incarnation::new(1))
}

fn hist(n: usize) -> History {
    let mut h = History::new();
    for i in 0..n {
        h.append(format!("message {}", i + 1));
    }
    h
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

/// The same fold selected by explicit range endpoints.
fn range_op(view: &View, start: usize, end: usize, summary: &str, tier: u8) -> Op {
    Op::FoldRange {
        range: FoldRange {
            start: view.msg_ref_at(start).expect("start ref").into(),
            end: view.msg_ref_at(end).expect("end ref").into(),
        },
        children: vec![],
        summary: summary.to_string(),
        tier,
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
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let p = fold_candidate(&mut host, &h, 1, ids, cover_with(&h, ids));
    host.accept(&p).unwrap();
    (h, host)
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
    let mut k = Kernel::new(&h);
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
    let mut k = Kernel::new(&h);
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
    let mut k = Kernel::new(&h);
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
    let mut k = Kernel::new(&h);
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
    let mut k = Kernel::new(&h);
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
    let mut k = Kernel::new(&h);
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
    let mut k = Kernel::new(&h);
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
    let mut k = Kernel::new(&h);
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
    let mut k = Kernel::new(&h);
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
    let mut k = Kernel::new(&h);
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
    let h = hist(5);
    let mut k = Kernel::new(&h);
    let v = k.issue_view(&h).unwrap();
    let ids = vec![MsgId(4), MsgId(5)];
    let p = k.prepare(&h, def(1, v, vec![fold(k.view(v).unwrap(), &ids, vec![], "s")], cover_with(&h, &ids))).unwrap();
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
    let mut k = Kernel::new(&h);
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
    let mut k = Kernel::new(&h);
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
    let mut k = Kernel::new(&h);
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
    let h = hist(3);
    let mut k = Kernel::new(&h);
    let v = k.issue_view(&h).unwrap();
    let ids = vec![MsgId(1), MsgId(2)];
    let p = k.prepare(&h, def(1, v, vec![fold(k.view(v).unwrap(), &ids, vec![], "s")], cover_with(&h, &ids))).unwrap();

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
    let mut k = Kernel::new(&h);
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
    let mut k = Kernel::new(&h);
    let v = k.issue_view(&h).unwrap();
    let vw = k.view(v).unwrap().clone();
    let ids = vec![MsgId(1)];
    let p = k.prepare(&h, def(1, v, vec![fold(&vw, &ids, vec![], "first")], cover_with(&h, &ids))).unwrap();
    k.accept(&h, &p).unwrap();

    // A different candidate: a different set of sources, so the proposal differs.
    // Covered material cannot be re-folded, so the second candidate takes 2..3.
    let other = k.prepare(&h, def(1, v, vec![fold(&vw, &[MsgId(2), MsgId(3)], vec![], "other")], cover_with(&h, &[MsgId(2), MsgId(3)]))).unwrap();
    assert_eq!(k.accept(&h, &other).unwrap_err(), Fault::TokenReused(ProposalId(1)));
}

#[test]
fn no_op_acceptance_does_not_advance_any_revision() {
    let h = hist(2);
    let mut k = Kernel::new(&h);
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
    let mut k = Kernel::new(h);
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
    assert!(
        k.state().blocks.values().all(|b| b.is_invalidated()),
        "raw id equality must not preserve dependent state"
    );
}

#[test]
fn invalidating_a_consuming_parent_drops_the_retired_child_that_names_it() {
    // Consumption is a one-way edge between two blocks: the child is retired and
    // names the parent, the parent lists the child. If a rewrite invalidates the
    // parent, dropping only the parent leaves the child retired under a parent
    // that no longer exists, and that state is invalid — `validate_provenance`
    // refuses it as `ConflictingBlockOps`. Invalidation therefore has to close
    // over the edge in both directions.
    let mut h = hist(6);
    let mut k = Kernel::new(&h);
    let v = k.issue_view(&h).unwrap();
    let inner = vec![MsgId(1), MsgId(2)];
    let ops = vec![fold(k.view(v).unwrap(), &inner, vec![], "inner")];
    let p = k.prepare(&h, def(1, v, ops, cover_with(&h, &inner))).unwrap();
    let AcceptOutcome::Committed { blocks, .. } = k.accept(&h, &p).unwrap() else { panic!() };
    let child = blocks[0];

    let outer = vec![MsgId(3), MsgId(4)];
    let v = k.issue_view(&h).unwrap();
    let ops = vec![fold(k.view(v).unwrap(), &outer, vec![child], "outer")];
    let p = k.prepare(&h, def(2, v, ops, cover_with(&h, &outer))).unwrap();
    let AcceptOutcome::Committed { blocks, .. } = k.accept(&h, &p).unwrap() else { panic!() };
    let parent = blocks[0];
    assert_eq!(
        k.state().blocks[&child].status,
        BlockStatus::Retired(Retirement::Consumed(parent)),
        "consumption must be recorded on the child"
    );
    assert!(k.state().validate_provenance().is_ok());

    // Rewrite the parent's own sources only: the child's material is untouched, so
    // nothing except the consumption edge itself could invalidate the child.
    let mut authored = h.carry_all();
    authored[2].content = "rewritten under the parent".to_string();
    h.rewrite(&authored).unwrap();

    let Reconciliation::Reconciled { kept, invalidated, .. } = k.reconcile(&h) else { panic!() };
    assert_eq!(
        invalidated,
        vec![child, parent],
        "the rewritten parent is invalidated and the child it consumed goes with it"
    );
    assert!(
        kept.is_empty(),
        "the child cannot outlive the parent that consumed it: it is retired under a block that is gone"
    );
    assert!(
        k.state().blocks.values().all(|b| b.is_invalidated()),
        "no block stays live after a rewrite that invalidates the only parent"
    );
    assert!(
        k.state().validate_provenance().is_ok(),
        "reconciliation must never leave a state the recovery path would refuse: {:?}",
        k.state().validate_provenance()
    );
}

#[test]
fn a_range_fold_refuses_a_parent_below_its_child_tier() {
    // Discriminates: the explicit-list form checks the child's tier and the range
    // form did not, so a range could bury a tier-2 block under a tier-1 parent and
    // reach only the provenance `debug_assert!` that a release build skips.
    let h = hist(6);
    let mut host = Host::bootstrap(h.clone()).unwrap();

    let view0 = host.kernel.issue_view(&h).unwrap();
    let inner_op = range_op(host.kernel.view(view0).unwrap(), 1, 2, "inner", 2);
    let inner_covered: Vec<MsgId> = h.items()[1..=2].iter().map(|m| m.id).collect();
    let p0 = host
        .kernel
        .prepare(&h, def(1, view0, vec![inner_op], cover_with(&h, &inner_covered)))
        .unwrap();
    let inner = match host.kernel.accept(&h, &p0).unwrap() {
        AcceptOutcome::Committed { blocks, .. } => blocks[0],
        other => panic!("expected a commit, got {other:?}"),
    };

    let view = host.kernel.issue_view(&h).unwrap();
    let mut outer = range_op(host.kernel.view(view).unwrap(), 0, 3, "outer", 1);
    if let Op::FoldRange { children, .. } = &mut outer {
        children.push(inner);
    }
    let dispositions: Vec<Disposition> = h
        .items()
        .iter()
        .enumerate()
        .map(|(i, m)| match i {
            0 | 3 => Disposition::cover(m.id, 0),
            1 | 2 => Disposition::carry(m.id),
            _ => Disposition::retain(m.id),
        })
        .collect();
    let err = host.kernel.prepare(&h, def(2, view, vec![outer], dispositions)).unwrap_err();
    assert_eq!(
        err,
        Fault::Defect(Defect::TierBelowChild { op: 0, child: inner, tier: 1, child_tier: 2 }),
        "a range parent must be at least as high as every child it consumes"
    );
}

#[test]
fn a_restore_before_a_range_shifts_the_cover_ordinal() {
    // Discriminates: `cover` indexes the block-producing ops of the proposal, while
    // range coverage compared it with the index among *all* ops. A restore ahead of
    // the range therefore shifted every cover by one and a valid batch was rejected.
    let h = hist(6);
    let mut host = Host::bootstrap(h.clone()).unwrap();

    let view0 = host.kernel.issue_view(&h).unwrap();
    let first = range_op(host.kernel.view(view0).unwrap(), 0, 1, "first pair", 1);
    let first_covered: Vec<MsgId> = h.items()[0..=1].iter().map(|m| m.id).collect();
    let p0 = host
        .kernel
        .prepare(&h, def(1, view0, vec![first], cover_with(&h, &first_covered)))
        .unwrap();
    let block = match host.kernel.accept(&h, &p0).unwrap() {
        AcceptOutcome::Committed { blocks, .. } => blocks[0],
        other => panic!("expected a commit, got {other:?}"),
    };

    let view = host.kernel.issue_view(&h).unwrap();
    let restore = Op::Restore { block: host.kernel.block_ref(block).expect("live block") };
    let second = range_op(host.kernel.view(view).unwrap(), 2, 3, "tail pair", 1);
    let dispositions: Vec<Disposition> = h
        .items()
        .iter()
        .enumerate()
        .map(|(i, m)| match i {
            0 | 1 => Disposition::carry(m.id),
            2 | 3 => Disposition::cover(m.id, 0),
            _ => Disposition::retain(m.id),
        })
        .collect();
    let p = host
        .kernel
        .prepare(&h, def(2, view, vec![restore, second], dispositions))
        .expect("the range is block-producing op 0 even though it is op 1");
    match host.kernel.accept(&h, &p).unwrap() {
        AcceptOutcome::Committed { blocks, .. } => assert_eq!(blocks.len(), 1),
        other => panic!("expected a commit, got {other:?}"),
    }
}

#[test]
fn two_summaries_that_share_a_provenance_anchor_still_render_at_distinct_slots() {
    let h = hist(6);
    let mut host = Host::bootstrap(h.clone()).unwrap();

    // Block A stands for messages 1 and 3 and is anchored at message 1.
    let view = host.kernel.issue_view(&h).unwrap();
    let a_ids: Vec<MsgId> = vec![h.items()[0].id, h.items()[2].id];
    let ops = vec![fold(host.kernel.view(view).unwrap(), &a_ids, vec![], "first")];
    let p = host.kernel.prepare(&h, def(1, view, ops, cover_with(&h, &a_ids))).unwrap();
    let a = match host.accept(&p).unwrap().0 {
        AcceptOutcome::Committed { blocks, .. } => blocks[0],
        other => panic!("expected a commit, got {other:?}"),
    };

    // Withdraw coverage of message 1 alone. A still names it as a source, so A
    // keeps its provenance anchor at message 1, but it now covers only message 3
    // and therefore prints at message 3.
    let view = host.kernel.issue_view(&h).unwrap();
    let withdrawn: Vec<Disposition> = h
        .items()
        .iter()
        .enumerate()
        .map(|(i, m)| if i == 0 { Disposition::retain(m.id) } else { Disposition::carry(m.id) })
        .collect();
    let p = host.kernel.prepare(&h, def(2, view, vec![], withdrawn)).unwrap();
    assert!(matches!(host.accept(&p).unwrap().0, AcceptOutcome::Committed { .. }));

    // Fold the withdrawn message with its neighbour into block B, which is
    // anchored at message 1 as well.
    let view = host.kernel.issue_view(&h).unwrap();
    let b_ids: Vec<MsgId> = vec![h.items()[0].id, h.items()[1].id];
    let ops = vec![fold(host.kernel.view(view).unwrap(), &b_ids, vec![], "second")];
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
    let p = host.kernel.prepare(&h, def(3, view, ops, dispositions)).unwrap();
    let b = match host.accept(&p).unwrap().0 {
        AcceptOutcome::Committed { blocks, .. } => blocks[0],
        other => panic!("expected a commit, got {other:?}"),
    };

    // Provenance order is not a position. Two blocks may share the anchor their
    // material starts at; what cannot coincide is the slot each is printed at,
    // and one cover per message already guarantees that.
    let anchor = |id| {
        let sources = host.kernel.transitive_sources(id);
        sources.iter().filter_map(|m| h.get(*m).map(|m| m.seq)).min()
    };
    assert_eq!(anchor(a), Some(h.items()[0].seq));
    assert_eq!(anchor(b), Some(h.items()[0].seq));

    let mut slots: Vec<(BlockId, Seq)> = host
        .kernel
        .render(&h)
        .expect("the accepted projection renders")
        .into_iter()
        .filter_map(|item| match item {
            Rendered::Summary { block, at, .. } => Some((block, at)),
            Rendered::Message { .. } => None,
        })
        .collect();
    slots.sort_by_key(|(_, at)| at.0);
    assert_eq!(slots, vec![(b, h.items()[0].seq), (a, h.items()[2].seq)]);
}

/// The durable host reports "nothing new became durable" when an accept moved no
/// commit revision, and the in-memory host treats that as unreachable. The
/// premise is this test's claim: a commit that reached history always advanced
/// the revision, and a duplicate submission never did.
#[test]
fn every_accepted_commit_advances_the_commit_revision() {
    let h = hist(3);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let before = host.kernel.state().commit_rev;
    let ids: Vec<MsgId> = vec![h.items()[0].id, h.items()[1].id];
    let p = fold_candidate(&mut host, &h, 1, &ids, cover_with(&h, &ids));
    assert!(matches!(host.accept(&p).unwrap().0, AcceptOutcome::Committed { .. }));
    let after = host.kernel.state().commit_rev;
    assert!(after.0 > before.0, "an accepted commit must advance the revision: {before:?} -> {after:?}");

    assert!(matches!(host.accept(&p).unwrap().0, AcceptOutcome::Duplicate { .. }));
    assert_eq!(host.kernel.state().commit_rev, after, "a duplicate submission moves nothing");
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
    let (mut k, v, _) = kernel_with_block(&mut h, &[MsgId(1), MsgId(2)]);

    h.append("next turn");
    assert_eq!(k.check_binding(&h), Ok(()), "a new unrelated item is append-safe");
    let r = k.view(v).unwrap().msg_ref(MsgId(1)).unwrap();
    assert_eq!(k.validate_ref(&h, &r), Ok(()));

    // A fold over the appended turn still prepares: appending did not disturb the
    // binding, and the new material is not covered by the existing block.
    let v2 = k.issue_view(&h).unwrap();
    let ids = vec![MsgId(3)];
    assert!(k.prepare(&h, def(2, v2, vec![fold(k.view(v2).unwrap(), &ids, vec![], "again")], cover_with(&h, &ids))).is_ok());
}

#[test]
fn aba_rewrite_back_to_identical_bytes_resurrects_nothing() {
    let mut h = hist(3);
    let mut k = Kernel::new(&h);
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
    assert!(
        k.state().blocks.values().all(|b| b.is_invalidated()),
        "the invalidated block stays as a tombstone but was not revived"
    );
}

// ---------------------------------------------------------------------------
// nested provenance
// ---------------------------------------------------------------------------

#[test]
fn transitive_coverage_crosses_child_blocks() {
    let h = hist(4);
    let mut k = Kernel::new(&h);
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
    let mut host = Host::bootstrap(h.clone()).unwrap();
    for i in 0..commits {
        h = host.history.clone();
        let v = host.kernel.issue_view(&h).unwrap();
        let ids = vec![MsgId(5 - i as u64)];
        let ops = vec![fold(host.kernel.view(v).unwrap(), &ids, vec![], "s")];
        // A fold the host does not attribute carries nothing: cover the folded
        // message so the block stands for material, and retain the rest.
        let dispositions: Vec<Disposition> = h
            .items()
            .iter()
            .map(|m| if ids.contains(&m.id) { Disposition::cover(m.id, 0) } else { Disposition::retain(m.id) })
            .collect();
        let p = host.kernel.prepare(&h, def(i as u64 + 1, v, ops, dispositions)).unwrap();
        host.accept(&p).unwrap();
    }
    host
}

#[test]
fn accept_commits_durably_and_advances_the_log_once() {
    let h = hist(3);
    let mut host = Host::bootstrap(h.clone()).unwrap();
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
    let mut host = Host::bootstrap(hist(4)).unwrap();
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
        let recovered = restart(h.clone(), log.clone());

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
                // Deterministic: recovering the same records twice yields the same
                // state. The second recovery is a different process, so it must be a
                // different lifetime (spec I1); continuity is remapping, so the state
                // is compared with the lifetime set aside.
                let again = Host::recover(
                    RecoveryPoint::fencing_only(StoreId(0)),
                    h.clone(),
                    log.clone(),
                    Incarnation::new(2),
                )
                .unwrap();
                let mut remapped = again.kernel.state().clone();
                assert_ne!(
                    remapped.incarnation, st.incarnation,
                    "a second recovery is a second lifetime"
                );
                let second = remapped.incarnation;
                remapped.incarnation = st.incarnation;
                // Each recovery also records its own lifetime in `spent`, so the
                // ledger is compared with that one substitution and nothing else.
                remapped.spent.remove(&second);
                remapped.spent.insert(st.incarnation);
                assert_eq!(&remapped, st);
                // And the recovered kernel continues to work.
                let mut again_kernel = again.kernel;
                let v = again_kernel.issue_view(&h).unwrap();
                // Message 4 was never folded, so it is legal in every recovered state.
                let ids = vec![MsgId(4)];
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
    let restarted = restart(host.history.clone(), log).unwrap();
    assert_eq!(restarted.kernel.state().commit_rev, CommitRev(0));
    assert!(restarted.kernel.state().blocks.is_empty());

    let mut log = host.log.clone();
    log.truncate_to(3); // payload written, commit decision never reached
    let restarted = restart(host.history.clone(), log).unwrap();
    assert_eq!(
        restarted.kernel.state().commit_rev,
        CommitRev(0),
        "materialisation without commit is not a commit"
    );
}

/// Replaces the old third case of `torn_tail_is_an_uncommitted_candidate_and_is_discarded`,
/// which expected a torn payload with its commit record behind it to be discarded as an
/// uncommitted tail. The commit record behind the payload *is* the decision, so a torn
/// payload under it is committed material, not an uncommitted tail.
#[test]
fn a_torn_payload_with_its_commit_decision_behind_it_is_damage() {
    let host = committed_host(1);
    let mut log = host.log.clone();
    log.tear_at(2); // the payload itself is only partly written, its commit is intact
    assert!(
        matches!(
            restart(host.history.clone(), log),
            Err(RecoverError::PayloadMismatch { .. })
        ),
        "damage under a commit decision must not fall back to an earlier state"
    );
}

#[test]
fn torn_or_damaged_interior_record_fails_closed() {
    let host = committed_host(3);
    assert_eq!(host.log.records.len(), 8);

    let mut log = host.log.clone();
    log.tear_at(2); // first payload, but later commits exist
    assert!(
        matches!(
            restart(host.history.clone(), log),
            Err(RecoverError::PayloadMismatch { .. })
        ),
        "damage inside a committed prefix must not fall back to an earlier state"
    );

    let mut log = host.log.clone();
    log.tear_at(3);
    assert!(matches!(
        restart(host.history.clone(), log),
        Err(RecoverError::PayloadMismatch { .. })
    ));
}

#[test]
fn damage_before_the_first_committed_pair_does_not_invent_a_revision() {
    let host = committed_host(3);
    let mut log = host.log.clone();
    log.tear_at(0); // nothing survived to say which revision this position should hold
    match restart(host.history.clone(), log) {
        Err(RecoverError::PayloadMismatch { at, expected, found }) => {
            assert_eq!(at, 0);
            assert_eq!(expected, None, "no committed revision exists yet");
            assert_eq!(found, None, "no payload survived to declare one");
        }
        other => panic!("expected a payload mismatch, got {other:?}"),
    }
}

#[test]
fn missing_payload_or_swapped_payloads_are_rejected() {
    let host = committed_host(3);

    let mut log = host.log.clone();
    log.remove(2); // payload for commit 1 gone, commit record remains
    assert!(matches!(
        restart(host.history.clone(), log),
        Err(RecoverError::OrphanCommit { .. })
    ));

    let mut log = host.log.clone();
    log.swap_kind(2, 4); // payloads of two valid records exchanged
    assert!(matches!(
        restart(host.history.clone(), log),
        Err(RecoverError::PayloadMismatch { .. })
    ));

    let mut log = host.log.clone();
    log.remove(3); // commit 1 present, payload of commit 2 remains alone
    assert!(matches!(
        restart(host.history.clone(), log),
        Err(RecoverError::PayloadMismatch { .. })
    ));
}

#[test]
fn retry_after_acknowledgement_loss_cannot_reapply_an_old_proposal() {
    let h = hist(4);
    let mut host = Host::bootstrap(h.clone()).unwrap();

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
    let mut restarted = restart(h.clone(), host.log.clone()).unwrap();
    assert_eq!(restarted.kernel.state().commit_rev, CommitRev(2));
    assert_eq!(
        restarted.kernel.accept(&h, &p2).unwrap(),
        AcceptOutcome::Duplicate { commit_rev: CommitRev(2) }
    );
    assert_eq!(restarted.kernel.state().commit_rev, CommitRev(2));
    assert_eq!(restarted.kernel.state().blocks.len(), 2, "no block was duplicated");

    // (b) The commit decision never reached the log: the retry is not already
    // applied, so it is applied exactly once, at the next commit revision. The
    // recovered host is a new lifetime, so continuity is remapping (§6.3): the
    // retry re-issues a view and re-derives its refs before resubmitting.
    let mut log = host.log.clone();
    log.truncate_to(4);
    let mut restarted = restart(h.clone(), log).unwrap();
    assert_eq!(restarted.kernel.state().commit_rev, CommitRev(1));

    let v_retry = restarted.kernel.issue_view(&h).unwrap();
    let retry = restarted
        .kernel
        .prepare(
            &h,
            def(
                2,
                v_retry,
                vec![fold(
                    restarted.kernel.view(v_retry).unwrap(),
                    &[MsgId(2)],
                    vec![],
                    "two",
                )],
                cover_with(&h, &[MsgId(2)]),
            ),
        )
        .unwrap();
    let (outcome, durable) = restarted.accept(&retry).unwrap();
    assert!(matches!(outcome, AcceptOutcome::Committed { commit_rev: CommitRev(2), .. }));
    assert_eq!(durable, Some(CommitRev(2)));

    // (c) After a *later* commit the same retry still cannot reapply or move a
    // revision: the receipt is returned and the committed state is untouched.
    let v2 = restarted.kernel.issue_view(&h).unwrap();
    let p3 = restarted.kernel.prepare(&h, def(3, v2, vec![fold(restarted.kernel.view(v2).unwrap(), &[MsgId(3)], vec![], "three")], cover_with(&h, &[MsgId(3)]))).unwrap();
    restarted.accept(&p3).unwrap();
    assert_eq!(restarted.kernel.state().commit_rev, CommitRev(3));
    assert_eq!(
        restarted.kernel.accept(&h, &retry).unwrap(),
        AcceptOutcome::Duplicate {
            commit_rev: CommitRev(2)
        }
    );
    assert_eq!(restarted.kernel.state().commit_rev, CommitRev(3));
    assert_eq!(restarted.kernel.state().blocks.len(), 3);
}

#[test]
fn recovery_lifts_allocation_counters_above_the_recovered_state() {
    let host = committed_host(2);
    let mut kernel = Kernel::from_state(host.log.recover().unwrap()).unwrap();
    let max_block = kernel.state().blocks.keys().map(|b| b.0).max().unwrap_or(0);
    let max_view = kernel.state().views.keys().map(|v| v.0).max().unwrap_or(0);

    let v = kernel.issue_view(&host.history).unwrap();
    assert!(v.0 >= max_view, "recovered view allocation must not reuse a live id");

    let ids = vec![MsgId(1)];
    let p = kernel.prepare(&host.history, def(9, v, vec![fold(kernel.view(v).unwrap(), &ids, vec![], "s")], cover_with(&host.history, &ids))).unwrap();
    let AcceptOutcome::Committed { blocks, .. } = kernel.accept(&host.history, &p).unwrap() else { panic!() };
    assert!(blocks[0].0 > max_block, "recovered block allocation must not reuse a live id");
}

#[test]
fn a_view_issued_after_the_last_commit_is_not_a_durable_capability() {
    let h = hist(3);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let durable_log = host.log.clone();

    let v = host.kernel.issue_view(&h).unwrap(); // publication mutates in-memory state only
    assert_eq!(host.log, durable_log, "issuing a view writes no durable record");

    let restarted = restart(h.clone(), durable_log).unwrap();
    assert_eq!(
        restarted.kernel.view(v),
        None,
        "an unpublished view does not survive a restart"
    );
    let k = restarted.kernel;
    assert_eq!(
        k.prepare(&h, def(1, v, vec![], retain_all(&h))).unwrap_err(),
        Fault::Defect(Defect::UnknownBaseView(v))
    );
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

    let restarted = restart(h.clone(), host.log.clone()).unwrap();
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
    let mut k = Kernel::new(&h);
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
    let mut k = Kernel::new(&h);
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
    let mut host = Host::bootstrap(h.clone()).unwrap();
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
    let mut host = Host::bootstrap(h.clone()).unwrap();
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

    let restarted = restart(host.history.clone(), host.log.clone()).unwrap();
    assert_eq!(
        restarted.kernel.projection().unwrap(),
        Some(projection),
        "the projection is committed state"
    );
}

#[test]
fn a_rewrite_that_invalidates_coverage_leaves_an_explicit_gap() {
    let mut h = hist(3);
    let mut host = Host::bootstrap(h.clone()).unwrap();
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
    assert!(
        st.blocks.values().all(|b| b.is_invalidated()),
        "the invalidated block is retired, not dropped"
    );
    assert_eq!(st.accounting.get(&MsgId(1)).and_then(|a| a.cover), None);
    assert_eq!(st.accounting.get(&MsgId(3)).map(|a| a.retain), Some(true), "unaffected retention survives");
}

#[test]
fn an_all_retain_reprojection_after_reconciliation_is_a_commit() {
    // The shortcut this test pins is only about pristine state: nothing committed,
    // no block, nothing accounted, so the projection already shows every message
    // verbatim and restating that writes nothing.
    let pristine = hist(3);
    let mut fresh = Kernel::new(&pristine);
    let v = fresh.issue_view(&pristine).unwrap();
    let p = fresh.prepare(&pristine, def(1, v, vec![], retain_all(&pristine))).unwrap();
    assert_eq!(
        fresh.accept(&pristine, &p).unwrap(),
        AcceptOutcome::NoOp,
        "an all-retain proposal on pristine state writes nothing"
    );

    // Fold every message so its accounting is coverage of one block and nothing else.
    let mut h = hist(12);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let ids: Vec<MsgId> = h.items().iter().map(|m| m.id).collect();
    let v = host.kernel.issue_view(&h).unwrap();
    let ops = vec![fold(host.kernel.view(v).unwrap(), &ids, vec![], "all twelve folded")];
    let p = host.kernel.prepare(&h, def(1, v, ops, cover_with(&h, &ids))).unwrap();
    let (outcome, _) = host.accept(&p).unwrap();
    assert!(matches!(outcome, AcceptOutcome::Committed { .. }));
    assert_eq!(host.kernel.state().accounting.values().filter(|a| a.cover.is_some()).count(), 12);

    // A rewrite to five rows breaks every source binding, so reconcile invalidates
    // the block; coverage was the only accounting those rows had, so the map empties
    // while the commit revisions stand. The block itself is retired in place rather
    // than deleted.
    let authored: Vec<Authored> = h.items()[..5].iter().map(Authored::carry).collect();
    h.rewrite(&authored).unwrap();
    host.history = h.clone();
    let before_reconcile = host.kernel.state().commit_rev;
    let (outcome, _) = host.reconcile().unwrap();
    assert!(matches!(outcome, Reconciliation::Reconciled { .. }));
    let reconciled = host.kernel.state().clone();
    assert_eq!(
        reconciled.commit_rev.0,
        before_reconcile.0 + 1,
        "reconciliation itself is exactly one commit, no more"
    );
    assert!(
        reconciled.blocks.values().all(|b| b.is_invalidated()),
        "every invalidated block is a tombstone, not a dropped id"
    );
    assert!(reconciled.accounting.is_empty(), "coverage was the only accounting");
    assert_eq!(
        host.kernel.projection(),
        Err(ProjectionError::Unaccounted(MsgId(1))),
        "the rewrite leaves a declared gap rather than a silent omission"
    );

    // The repair the kernel requires is an explicit all-retain re-projection. What
    // it records looks like pristine retention, but on a kernel that has committed
    // it is a new statement: the gap closes only when this commit lands.
    let v = host.kernel.issue_view(&h).unwrap();
    let p = host.kernel.prepare(&h, def(3, v, vec![], retain_all(&h))).unwrap();
    let (outcome, _) = host.accept(&p).unwrap();
    let commit_rev = match outcome {
        AcceptOutcome::Committed { commit_rev, .. } => commit_rev,
        other => panic!("re-projection after reconciliation must commit, got {other:?}"),
    };
    assert_eq!(commit_rev.0, reconciled.commit_rev.0 + 1, "the repair advances the commit revision exactly once");
    {
        let st = host.kernel.state();
        assert_eq!(st.accounting.len(), 5, "every surviving message is accounted again");
        assert!(st.accounting.values().all(|a| a.retain && a.cover.is_none() && a.omit.is_none()));
    }

    // The repaired accounting is complete and unchanged by a second identical
    // restatement, which must stay a no-op: the repair lands once, not every time
    // the host restates it.
    let v = host.kernel.issue_view(&h).unwrap();
    let p = host.kernel.prepare(&h, def(4, v, vec![], retain_all(&h))).unwrap();
    assert_eq!(host.accept(&p).unwrap().0, AcceptOutcome::NoOp, "a complete restatement writes nothing");

    // The repaired kernel projects and renders again, and still folds.
    assert_eq!(host.kernel.projection().unwrap().map(|p| p.len()), Some(5));
    assert_eq!(host.kernel.issue_render_view(&h).unwrap().slots.len(), 5);
    let surviving: Vec<MsgId> = h.items().iter().map(|m| m.id).collect();
    let v = host.kernel.issue_view(&h).unwrap();
    let ops = vec![fold(host.kernel.view(v).unwrap(), &surviving, vec![], "folded again")];
    let p = host.kernel.prepare(&h, def(4, v, ops, cover_with(&h, &surviving))).unwrap();
    let (outcome, _) = host.accept(&p).unwrap();
    assert!(matches!(outcome, AcceptOutcome::Committed { blocks, .. } if blocks.len() == 1));
    assert_eq!(host.kernel.issue_render_view(&h).unwrap().slots.len(), 1, "one summary stands in for five messages");
}

#[test]
fn a_view_selection_with_an_unknown_identity_is_rejected_atomically() {
    let h = hist(3);
    let mut k = Kernel::new(&h);
    let before = snapshot(&k);
    assert_eq!(k.issue_filtered_view(&h, &[MsgId(1), MsgId(99)]), Err(ViewError::UnknownMessage(MsgId(99))));
    assert_eq!(snapshot(&k), before, "no view is allocated and no partial selection is presented");
}

#[test]
fn a_view_selection_out_of_history_order_is_rejected_atomically() {
    let h = hist(3);
    let mut k = Kernel::new(&h);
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
    let mut k = Kernel::new(&h);
    let v = k.issue_view(&h).unwrap();
    let before = snapshot(&k);
    let dispositions = vec![
        Disposition { msg: MsgId(1), retain: true, cover: None, omit: Some(OmitReason::PolicyBudget), carry: false },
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
    let mut host = Host::bootstrap(h.clone()).unwrap();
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
fn documented_boundary_cross_store_refs_collide_without_a_store_id() {
    // Two stores initialised from identical bytes through the *default* identity:
    // `Kernel::new` fixes StoreId(0)/Incarnation(0), so both sides issue equal
    // references even though every reference now carries a store id and
    // `check_scope` would refuse a mismatched one. Deriving a store id from the
    // durable bytes is what this prototype deliberately does not model (see
    // REPORT.md limits and docs/store-identity-and-view-fencing.md).
    let h_a = hist(3);
    let h_b = hist(3);
    let mut k_a = Kernel::new(&h_a);
    let mut k_b = Kernel::new(&h_b);
    let va = k_a.issue_view(&h_a).unwrap();
    let vb = k_b.issue_view(&h_b).unwrap();
    let foreign = k_b.view(vb).unwrap().msg_ref(MsgId(1)).unwrap();

    assert_eq!(va, vb, "view ids are per-store counters");
    assert_eq!(k_a.validate_ref(&h_a, &foreign), Ok(()), "a foreign ref is structurally indistinguishable");
}

#[test]
fn recovery_rejects_a_committed_projection_that_dangles() {
    let h = hist(3);
    let mut host = Host::bootstrap(h.clone()).unwrap();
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
        restart(h.clone(), log).unwrap_err(),
        RecoverError::InvalidState(Fault::Projection(ProjectionError::DanglingCover {
            msg: MsgId(1),
            block
        }))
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
        restart(h.clone(), log).unwrap_err(),
        RecoverError::InvalidState(Fault::Projection(ProjectionError::CoverNotInBlock {
            msg: MsgId(3),
            block
        }))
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
        restart(h.clone(), log).unwrap_err(),
        RecoverError::InvalidState(Fault::Projection(ProjectionError::UnboundAccounting { msg: MsgId(99) }))
    );
}

/// Positive control: pinned coverage and a legal post-rewrite gap both still recover.
#[test]
fn recovery_accepts_pinned_coverage_and_a_legal_post_rewrite_gap() {
    let mut h = hist(3);
    let mut host = Host::bootstrap(h.clone()).unwrap();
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
    let restarted = restart(h.clone(), host.log.clone()).unwrap();
    assert_eq!(
        restarted.kernel.projection().unwrap(),
        Some(projection),
        "pinned coverage survives recovery"
    );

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

    let restarted = restart(h.clone(), host.log.clone()).unwrap();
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
    let host = Host::bootstrap(hist(3)).unwrap();
    let log = host.log.clone();

    // Same identities and order, different contents: a substituted or drifted
    // history. The durable binding names the original bytes, so recovery must
    // refuse the pairing rather than hand back two disagreeing authorities.
    let mut drifted = History::new();
    for i in 0..3 {
        drifted.append(format!("DIFFERENT {}", i + 1));
    }
    let err = restart(drifted, log.clone()).unwrap_err();
    assert!(
        matches!(err, RecoverError::InvalidState(Fault::Bind(BindError::PrefixDiverged { at: 0 }))),
        "recovery must reject a history that diverges from the committed binding, got {err:?}"
    );

    // The same log with the history it was bound to still recovers.
    let replay = Host::bootstrap(hist(3)).unwrap();
    assert_eq!(replay.log, log, "bootstrap is deterministic for the same history");
    assert!(restart(hist(3), log).is_ok(), "the bound history must still recover");
}

#[test]
fn recovery_rejects_a_history_that_is_shorter_than_the_committed_binding() {
    let host = Host::bootstrap(hist(3)).unwrap();
    let err = restart(hist(2), host.log.clone()).unwrap_err();
    assert!(
        matches!(err, RecoverError::InvalidState(Fault::Bind(BindError::Truncated { .. }))),
        "a history shorter than the committed binding cannot certify the store, got {err:?}"
    );
}

// ---------------------------------------------------------------------------
// Reference error precedence (recovery contract A3)
// ---------------------------------------------------------------------------
//
// A3 fixes the order of the *reference* checks: namespace, then host lifetime,
// then history generation, then the presenting view, then content/order.
// A reference that is wrong in more than one field must therefore fail on the
// first wrong field and name it, so a caller can tell a foreign store from a
// dead lifetime and a dead lifetime from a stale generation.

#[test]
fn a_message_reference_reports_the_first_wrong_field() {
    let h = hist(4);
    let mut k = Kernel::new(&h);
    let v = k.issue_view(&h).unwrap();
    let ids = vec![MsgId(1), MsgId(2)];
    let p = k.prepare(&h, def(1, v, vec![fold(k.view(v).unwrap(), &ids, vec![], "s")], cover_with(&h, &ids))).unwrap();
    let AcceptOutcome::Committed { blocks, .. } = k.accept(&h, &p).unwrap() else { panic!() };

    let (store, incarnation) = k.identity();
    let epoch = h.epoch();
    let issued = k.view(v).unwrap().msg_ref(MsgId(1)).expect("issued ref");
    let before = snapshot(&k);

    // The issued reference is accepted, and validation is not a transition: it
    // must leave the accepted state exactly as it found it.
    assert_eq!(k.validate_ref(&h, &issued), Ok(()));
    assert_eq!(k.block_ref(blocks[0]).and_then(|b| k.validate_block_ref(&b).ok()), Some(blocks[0]));
    assert_eq!(snapshot(&k), before, "validation must not change accepted state");

    // Single-error controls: each wrong field alone names itself.
    let mut only_store = issued.clone();
    only_store.store = StoreId(9);
    assert_eq!(
        k.validate_ref(&h, &only_store),
        Err(RefError::WrongStore { expected: store, found: StoreId(9) })
    );

    let mut only_incarnation = issued.clone();
    only_incarnation.incarnation = Incarnation(9);
    assert_eq!(
        k.validate_ref(&h, &only_incarnation),
        Err(RefError::WrongIncarnation { expected: incarnation, found: Incarnation(9) })
    );

    let mut only_epoch = issued.clone();
    only_epoch.epoch = Epoch(2);
    assert_eq!(
        k.validate_ref(&h, &only_epoch),
        Err(RefError::WrongEpoch { expected: epoch, found: Epoch(2) })
    );

    // Two wrong fields: store precedes incarnation, so the namespace is named.
    let mut foreign_and_dead = issued.clone();
    foreign_and_dead.store = StoreId(9);
    foreign_and_dead.incarnation = Incarnation(9);
    assert_eq!(
        k.validate_ref(&h, &foreign_and_dead),
        Err(RefError::WrongStore { expected: store, found: StoreId(9) }),
        "WrongStore precedes WrongIncarnation"
    );

    // Two wrong fields: incarnation precedes epoch, so the dead lifetime is named
    // rather than the stale generation.
    let mut dead_and_stale = issued.clone();
    dead_and_stale.incarnation = Incarnation(9);
    dead_and_stale.epoch = Epoch(2);
    assert_eq!(
        k.validate_ref(&h, &dead_and_stale),
        Err(RefError::WrongIncarnation { expected: incarnation, found: Incarnation(9) }),
        "WrongIncarnation precedes WrongEpoch"
    );

    // All three wrong: the earliest check still wins.
    let mut all_wrong = issued.clone();
    all_wrong.store = StoreId(9);
    all_wrong.incarnation = Incarnation(9);
    all_wrong.epoch = Epoch(2);
    assert_eq!(
        k.validate_ref(&h, &all_wrong),
        Err(RefError::WrongStore { expected: store, found: StoreId(9) })
    );

    // A rejected reference never becomes a transition either.
    assert_eq!(snapshot(&k), before, "a rejected reference leaves state untouched");
    assert_eq!(k.validate_ref(&h, &issued), Ok(()), "the issued reference is still the valid one");
}

#[test]
fn a_block_reference_reports_the_first_wrong_field() {
    let h = hist(4);
    let mut k = Kernel::new(&h);
    let v = k.issue_view(&h).unwrap();
    let ids = vec![MsgId(1), MsgId(2)];
    let p = k.prepare(&h, def(1, v, vec![fold(k.view(v).unwrap(), &ids, vec![], "s")], cover_with(&h, &ids))).unwrap();
    let AcceptOutcome::Committed { blocks, .. } = k.accept(&h, &p).unwrap() else { panic!() };
    let block = blocks[0];

    let (store, incarnation) = k.identity();
    let epoch = k.state().epoch;
    let issued = k.block_ref(block).expect("issued block ref");
    let before = snapshot(&k);

    // The issued capability resolves, and resolution does not mutate state.
    assert_eq!(k.validate_block_ref(&issued), Ok(block));
    assert_eq!(snapshot(&k), before, "validation must not change accepted state");

    let mut only_store = issued;
    only_store.store = StoreId(9);
    assert_eq!(
        k.validate_block_ref(&only_store),
        Err(RefError::WrongStore { expected: store, found: StoreId(9) })
    );

    let mut only_incarnation = issued;
    only_incarnation.incarnation = Incarnation(9);
    assert_eq!(
        k.validate_block_ref(&only_incarnation),
        Err(RefError::WrongIncarnation { expected: incarnation, found: Incarnation(9) })
    );

    let mut only_epoch = issued;
    only_epoch.epoch = Epoch(2);
    assert_eq!(
        k.validate_block_ref(&only_epoch),
        Err(RefError::WrongEpoch { expected: epoch, found: Epoch(2) })
    );

    let mut foreign_and_dead = issued;
    foreign_and_dead.store = StoreId(9);
    foreign_and_dead.incarnation = Incarnation(9);
    assert_eq!(
        k.validate_block_ref(&foreign_and_dead),
        Err(RefError::WrongStore { expected: store, found: StoreId(9) }),
        "WrongStore precedes WrongIncarnation"
    );

    let mut dead_and_stale = issued;
    dead_and_stale.incarnation = Incarnation(9);
    dead_and_stale.epoch = Epoch(2);
    assert_eq!(
        k.validate_block_ref(&dead_and_stale),
        Err(RefError::WrongIncarnation { expected: incarnation, found: Incarnation(9) }),
        "WrongIncarnation precedes WrongEpoch"
    );

    let mut all_wrong = issued;
    all_wrong.store = StoreId(9);
    all_wrong.incarnation = Incarnation(9);
    all_wrong.epoch = Epoch(2);
    assert_eq!(
        k.validate_block_ref(&all_wrong),
        Err(RefError::WrongStore { expected: store, found: StoreId(9) })
    );

    assert_eq!(snapshot(&k), before, "a rejected block reference leaves state untouched");
    assert_eq!(k.validate_block_ref(&issued), Ok(block), "the issued capability is still valid");
}
