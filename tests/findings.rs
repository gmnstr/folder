//! Discriminating tests for the five review findings on
//! `feat/kernel-reversible-lifecycle`. Each test fails on the reviewed commit for
//! the reason the finding names, and passes only once the guarantee it pins is
//! actually enforced. Adapter-level findings (restore exposure and lifecycle
//! retry idempotency) are pinned in `demo/codex-live/checks/lifecycle.ts`, because
//! they are host guarantees the kernel deliberately does not carry.

use acp_txn::history::History;
use acp_txn::identity::RecoveryPoint;
use acp_txn::journal::{Host, HostError, Kind, RecoverError};
use acp_txn::kernel::{AcceptOutcome, Defect, Disposition, Fault, FoldRange, Op, ProposalDef, RefError, View};
use acp_txn::{tiers, BlockId, CommitRev, Incarnation, MsgId, ProposalId, StoreId};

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

fn def(id: u64, base: acp_txn::ViewId, ops: Vec<Op>, dispositions: Vec<Disposition>) -> ProposalDef {
    ProposalDef {
        id: ProposalId(id),
        base_view: base,
        ops,
        dispositions,
    }
}

fn carry_all(h: &History) -> Vec<Disposition> {
    h.items().iter().map(|m| Disposition::carry(m.id)).collect()
}

fn cover_with(h: &History, covered: &[MsgId]) -> Vec<Disposition> {
    h.items()
        .iter()
        .map(|m| {
            if covered.contains(&m.id) {
                Disposition::cover(m.id, 0)
            } else {
                Disposition::retain(m.id)
            }
        })
        .collect()
}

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

fn commit_range(
    host: &mut Host,
    h: &History,
    proposal: u64,
    start: usize,
    end: usize,
    summary: &str,
    tier: u8,
) -> BlockId {
    let covered: Vec<MsgId> = h.items()[start..=end].iter().map(|m| m.id).collect();
    let view = host.kernel.issue_view(h).expect("view");
    let op = range_op(host.kernel.view(view).expect("view"), start, end, summary, tier);
    let p = host
        .kernel
        .prepare(h, def(proposal, view, vec![op], cover_with(h, &covered)))
        .expect("prepared");
    match host.accept(&p).expect("accepted").0 {
        AcceptOutcome::Committed { blocks, .. } => blocks[0],
        other => panic!("expected a commit, got {other:?}"),
    }
}

/// Fold the whole of a five-message history into one block, consuming `child`.
fn fold_parent_over(
    host: &mut Host,
    h: &History,
    proposal: u64,
    child: BlockId,
    tier: u8,
) -> Result<AcceptOutcome, HostError> {
    let view = host.kernel.issue_view(h).expect("view");
    let v = host.kernel.view(view).expect("view");
    let refs: Vec<_> = [0usize, 3, 4].iter().map(|&i| v.msg_ref_at(i).expect("ref")).collect();
    let op = Op::Fold {
        sources: refs,
        children: vec![child],
        summary: "the whole conversation".to_string(),
        tier,
    };
    let dispositions: Vec<Disposition> = h
        .items()
        .iter()
        .enumerate()
        .map(|(i, m)| {
            if (1..=2).contains(&i) {
                Disposition::carry(m.id)
            } else {
                Disposition::cover(m.id, 0)
            }
        })
        .collect();
    let p = host.kernel.prepare(h, def(proposal, view, vec![op], dispositions))?;
    Ok(host.accept(&p)?.0)
}

fn restore(host: &mut Host, h: &History, proposal: u64, block: BlockId) -> Result<AcceptOutcome, HostError> {
    let r = host.kernel.block_ref(block).expect("live block");
    let view = host.kernel.issue_view(h).expect("view");
    let p = host
        .kernel
        .prepare(h, def(proposal, view, vec![Op::Restore { block: r }], carry_all(h)))?;
    Ok(host.accept(&p)?.0)
}

fn refold(
    host: &mut Host,
    h: &History,
    proposal: u64,
    block: BlockId,
    summary: &str,
    tier: Option<u8>,
) -> Result<AcceptOutcome, HostError> {
    let r = host.kernel.block_ref(block).expect("live block");
    let view = host.kernel.issue_view(h).expect("view");
    let p = host.kernel.prepare(
        h,
        def(
            proposal,
            view,
            vec![Op::Refold {
                block: r,
                summary: summary.to_string(),
                tier,
            }],
            carry_all(h),
        ),
    )?;
    Ok(host.accept(&p)?.0)
}

// ---------------------------------------------------------------------------
// Finding 1: unfenced stale-capability recovery through `Host::recover`
// ---------------------------------------------------------------------------

#[test]
fn a_restart_refuses_a_capability_issued_by_the_dead_lifetime() {
    // `docs/recovery-contract-spec.md` I3/I8: a pre-recovery reference must fail the
    // incarnation check before epoch/view/content, and adopting a new identity must
    // never resurrect an earlier capability. A restart that keeps the dead lifetime
    // hands the host back the very capability the crash was supposed to kill.
    let h = hist(4);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let block = commit_range(&mut host, &h, 1, 0, 1, "the opening pair", 1);
    let block_ref = host.kernel.block_ref(block).expect("live block");
    let view = host.kernel.issue_view(&h).expect("view");
    let msg_ref = host.kernel.view(view).expect("view").msg_ref_at(2).expect("ref");

    // The restart mints its own lifetime: the one in the log died with the writer.
    let restarted = Host::recover(
        RecoveryPoint::fencing_only(StoreId(0)),
        h.clone(),
        host.log.clone(),
        Incarnation::new(7),
    )
    .expect("a fresh lifetime recovers");
    assert_eq!(
        restarted.kernel.state().commit_rev,
        CommitRev(1),
        "the committed state survives the restart"
    );

    assert!(
        matches!(
            restarted.kernel.validate_block_ref(&block_ref),
            Err(RefError::WrongIncarnation { .. })
        ),
        "a block capability from before the restart is not a capability now: {:?}",
        restarted.kernel.validate_block_ref(&block_ref)
    );
    assert!(
        matches!(
            restarted.kernel.validate_ref(&h, &msg_ref),
            Err(RefError::WrongIncarnation { .. })
        ),
        "a message capability from before the restart is not a capability now: {:?}",
        restarted.kernel.validate_ref(&h, &msg_ref)
    );
    let fresh = restarted
        .kernel
        .block_ref(block)
        .expect("the block is still live under the new lifetime");
    assert_eq!(restarted.kernel.validate_block_ref(&fresh), Ok(block));
}

#[test]
fn a_restart_names_the_dead_lifetime_before_the_view_it_never_committed() {
    // `docs/recovery-contract-spec.md` A3: precedence is only observable when one
    // reference is wrong in more than one way at once. A reference issued before
    // the restart is wrong in exactly two ways — it names the lifetime that died
    // with the writer, and it cites a view that never reached a committed payload.
    // `issue_view` registers the view in the live kernel only (`src/kernel.rs:724-737`);
    // it writes no journal record, and recovery rebuilds state from the last
    // committed payload (`Log::recover`, `src/journal.rs:231-243`), so the restarted
    // kernel holds no record of that view id at all — it is absent rather than
    // discarded, and recovery never runs reconciliation. The dead lifetime must be
    // the error reported, and correcting only the incarnation must then expose the
    // unrecorded view; otherwise "identity first" is asserted rather than tested,
    // and a dead capability could be mistaken for a merely stale render.
    let h = hist(4);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    commit_range(&mut host, &h, 1, 0, 1, "the opening pair", 1);
    let view = host.kernel.issue_view(&h).expect("view");
    let issued = host.kernel.view(view).expect("view").msg_ref_at(2).expect("ref");
    let dead = host.kernel.identity().1;

    let mut restarted = Host::recover(
        RecoveryPoint::fencing_only(StoreId(0)),
        h.clone(),
        host.log.clone(),
        Incarnation::new(7),
    )
    .expect("a fresh lifetime recovers");
    let revived = restarted.kernel.identity().1;
    assert_ne!(revived, dead, "recovery mints a lifetime the dead writer never used");

    let before = restarted.kernel.state().clone();

    // Two faults at once: the dead lifetime and the view that was never committed.
    assert_eq!(
        restarted.kernel.validate_ref(&h, &issued),
        Err(RefError::WrongIncarnation { expected: revived, found: dead }),
        "the dead lifetime is named before the unrecorded view"
    );

    // Control: the same reference with only the incarnation corrected is still
    // wrong, and wrong for the second reason — so the unrecorded view is a real,
    // independently detected fault, not an artefact of the lifetime check.
    let mut relived = issued.clone();
    relived.incarnation = revived;
    assert_eq!(
        restarted.kernel.validate_ref(&h, &relived),
        Err(RefError::UnknownView(view)),
        "the unrecorded view is rejected on its own once the lifetime is corrected"
    );

    assert_eq!(restarted.kernel.state(), &before, "validation mutates no accepted state");

    let fresh_view = restarted.kernel.issue_view(&h).expect("view");
    let fresh = restarted.kernel.view(fresh_view).expect("view").msg_ref_at(2).expect("ref");
    assert_eq!(
        restarted.kernel.validate_ref(&h, &fresh),
        Ok(()),
        "a reference issued by the recovered lifetime is still accepted"
    );
}

#[test]
fn a_restart_that_reuses_the_recovered_lifetime_is_refused() {
    // The other half of the same contract (A2/I11): the only way to keep a
    // capability alive across a restart would be to reuse the incarnation, so
    // recovery must refuse that outright instead of returning a kernel that
    // validates dead references.
    let h = hist(3);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    commit_range(&mut host, &h, 1, 0, 1, "pair", 1);
    let recovered_incarnation = host.kernel.identity().1;

    let err = Host::recover(
        RecoveryPoint::fencing_only(StoreId(0)),
        h.clone(),
        host.log.clone(),
        recovered_incarnation,
    )
    .expect_err("recovery must not hand back the lifetime the crash ended");
    assert!(
        matches!(err, RecoverError::IdentityReuse { incarnation } if incarnation == recovered_incarnation),
        "got {err:?}"
    );

    // A minted lifetime is accepted, and it is not the one that died.
    let restarted = Host::recover(
        RecoveryPoint::fencing_only(StoreId(0)),
        h.clone(),
        host.log.clone(),
        Incarnation::new(11),
    )
    .expect("restart");
    assert_ne!(
        restarted.kernel.identity().1,
        recovered_incarnation,
        "recovery must hand back a lifetime of its own"
    );
}

// ---------------------------------------------------------------------------
// Finding 4: tier ordering contradicts the declared invariant
// ---------------------------------------------------------------------------

#[test]
fn the_tier_policy_never_lowers_a_block_and_always_clears_its_children() {
    // `tiers` documents itself as "strictly above every child"; `deeper` used to
    // clamp to the deepest *named* rung, so `deeper(ARCHIVE) == ARCHIVE` and
    // `for_children(&[ARCHIVE]) == ARCHIVE`. A parent that ties its child is not
    // distinguishable from it, which is exactly what the module promises.
    assert_eq!(tiers::deeper(tiers::SUMMARY), tiers::ROLLUP);
    assert!(
        tiers::deeper(tiers::ARCHIVE) > tiers::ARCHIVE,
        "the scale is open above the last named rung"
    );
    assert!(
        tiers::deeper(200) > 200,
        "a tier the scale does not name is not silently lowered"
    );
    assert!(tiers::for_children(&[tiers::ARCHIVE]) > tiers::ARCHIVE);
    assert!(tiers::for_children(&[tiers::SUMMARY, tiers::ARCHIVE]) > tiers::ARCHIVE);
    assert_eq!(
        tiers::for_children_checked(&[u8::MAX]),
        None,
        "the policy reports the exhausted scale instead of returning a tie it cannot justify"
    );
}

#[test]
fn a_lifetime_from_an_earlier_recovery_is_not_handed_back() {
    // `docs/recovery-contract-spec.md` I1: two recoveries of one store never share an
    // incarnation. Comparing against the recovered state's *current* lifetime only
    // catches the immediate reuse; after one intervening recovery the older lifetime
    // is gone from that field but its capabilities are still addressable, so handing
    // it back would revive them. Every spent lifetime has to be refused.
    let h = hist(3);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    commit_range(&mut host, &h, 1, 0, 1, "pair", 1);
    let first = host.kernel.identity().1;

    let mut second = Host::recover(
        RecoveryPoint::fencing_only(StoreId(0)),
        h.clone(),
        host.log.clone(),
        Incarnation::new(21),
    )
    .expect("first restart");
    assert_ne!(second.kernel.identity().1, first);
    // A commit under the second lifetime makes the older lifetime non-current but
    // does not make it forgettable.
    commit_range(&mut second, &h, 2, 2, 2, "the tail", 1);

    let err = Host::recover(
        RecoveryPoint::fencing_only(StoreId(0)),
        h.clone(),
        second.log.clone(),
        first,
    )
    .expect_err("an abandoned lifetime must not be handed back after another recovery");
    assert!(
        matches!(err, RecoverError::IdentityReuse { incarnation } if incarnation == first),
        "got {err:?}"
    );

    // The lifetime the recovered state is currently wearing is refused the same way.
    let err = Host::recover(
        RecoveryPoint::fencing_only(StoreId(0)),
        h.clone(),
        second.log.clone(),
        Incarnation::new(21),
    )
    .expect_err("the current lifetime is not a fresh one");
    assert!(matches!(err, RecoverError::IdentityReuse { .. }), "got {err:?}");
}

#[test]
fn a_block_at_the_refold_limit_is_refused_rather_than_wrapped() {
    // The summary generation is a `u32`. Wrapping it would re-validate every
    // reference that named a summary the block has already replaced, so the limit
    // is a refusal, not a silent overflow.
    let h = hist(4);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let block = commit_range(&mut host, &h, 1, 0, 1, "the opening pair", 1);
    restore(&mut host, &h, 2, block).expect("restored");
    refold(&mut host, &h, 3, block, "tightened once", None).expect("refolded once");

    let mut corrupt = host.kernel.state().clone();
    let rev = CommitRev(corrupt.commit_rev.0 + 1);
    corrupt.commit_rev = rev;
    corrupt.blocks.get_mut(&block).expect("block").refolds = u32::MAX;
    let mut log = host.log.clone();
    log.push(Kind::Payload { state: corrupt });
    log.push(Kind::Commit { commit_rev: rev });

    let mut at_limit = Host::recover(
        RecoveryPoint::fencing_only(StoreId(0)),
        h.clone(),
        log,
        Incarnation::new(5),
    )
    .expect("a generation at the limit is still a legal state");

    // A refold needs a restore first, and the restore still works at the limit.
    restore(&mut at_limit, &h, 4, block).expect("restored under the new lifetime");

    let err = refold(&mut at_limit, &h, 5, block, "one too many", None)
        .expect_err("a generation with no room left must be refused");
    assert!(
        matches!(err, HostError::Rejected(Fault::Defect(Defect::RefoldLimit { block: b })) if b == block),
        "got {err:?}"
    );
}

#[test]
fn a_parent_folded_below_a_childs_tier_is_rejected() {
    // Contract I5 splits the guarantee: the *policy* aims strictly above every
    // child (pinned by the test above), the *kernel* rejects a parent that descends
    // below one it consumes. Equality is a naming choice the kernel tolerates.
    let h = hist(5);

    let mut host = Host::bootstrap(h.clone()).unwrap();
    let inner = commit_range(&mut host, &h, 1, 1, 2, "the inner pair", tiers::ARCHIVE);
    let below = fold_parent_over(&mut host, &h, 2, inner, tiers::ROLLUP).expect_err("a parent below its child");
    assert!(
        matches!(below, HostError::Rejected(Fault::Defect(Defect::TierBelowChild { child, .. })) if child == inner),
        "got {below:?}"
    );

    let mut host = Host::bootstrap(h.clone()).unwrap();
    let inner = commit_range(&mut host, &h, 1, 1, 2, "the inner pair", tiers::ARCHIVE);
    fold_parent_over(&mut host, &h, 2, inner, tiers::ARCHIVE).expect("a parent at its child's tier");

    let mut host = Host::bootstrap(h.clone()).unwrap();
    let inner = commit_range(&mut host, &h, 1, 1, 2, "the inner pair", tiers::ARCHIVE);
    fold_parent_over(&mut host, &h, 2, inner, tiers::ARCHIVE + 1).expect("a parent above its child");
}

#[test]
fn a_durable_state_that_descends_in_tier_is_refused_at_recovery() {
    // The invariant is a property of kernel state, not just of the proposals that
    // build it: a payload whose parent sits below its child is corrupt and must
    // fail closed, exactly like a broken provenance graph.
    let h = hist(5);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let inner = commit_range(&mut host, &h, 1, 1, 2, "the inner pair", tiers::ROLLUP);
    fold_parent_over(&mut host, &h, 2, inner, tiers::ARCHIVE).expect("a legal nesting");

    let mut corrupt = host.kernel.state().clone();
    let rev = CommitRev(corrupt.commit_rev.0 + 1);
    corrupt.commit_rev = rev;
    for b in corrupt.blocks.values_mut() {
        if b.children.contains(&inner) {
            b.tier = tiers::SUMMARY; // the parent now sits below its child
        }
    }
    let mut log = host.log.clone();
    log.push(Kind::Payload { state: corrupt });
    log.push(Kind::Commit { commit_rev: rev });

    let err = Host::recover(RecoveryPoint::fencing_only(StoreId(0)), h, log, Incarnation::new(3))
        .expect_err("a descending tier is not a recoverable state");
    assert!(
        matches!(
            err,
            RecoverError::InvalidState(Fault::Defect(Defect::TierBelowChild { .. }))
        ),
        "got {err:?}"
    );
}

// ---------------------------------------------------------------------------
// Finding 5: block identity versus summary-version authorization
// ---------------------------------------------------------------------------

#[test]
fn a_refold_supersedes_the_capabilities_that_named_the_old_summary() {
    // A `BlockRef` binds the block's identity and its anchor, and an anchor survives a
    // refold. So a capability minted before the refold — and the render view that
    // showed the old summary text — keeps authorizing restore/unfold/refold against a
    // summary the holder never saw. Identity is stable across a refold; the authority
    // to act on the projection is not.
    let h = hist(4);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let block = commit_range(&mut host, &h, 1, 0, 1, "the opening pair", 1);
    let stale = host.kernel.block_ref(block).expect("live block");
    let stale_view = host.kernel.issue_render_view(&h).expect("render view");
    let stale_slot = *stale_view.slot_block(0).expect("the slot that showed the old summary");

    restore(&mut host, &h, 2, block).expect("restored");
    refold(&mut host, &h, 3, block, "the opening exchange, tightened", None).expect("refolded");

    assert!(
        matches!(
            host.kernel.validate_block_ref(&stale),
            Err(RefError::SummarySuperseded { .. })
        ),
        "a capability from before the refold still authorizes the block: {:?}",
        host.kernel.validate_block_ref(&stale)
    );
    assert!(
        matches!(
            host.kernel.validate_block_ref(&stale_slot),
            Err(RefError::SummarySuperseded { .. })
        ),
        "a projection slot from before the refold still authorizes the block: {:?}",
        host.kernel.validate_block_ref(&stale_slot)
    );
    let fresh = host.kernel.block_ref(block).expect("the block is still live");
    assert_eq!(
        host.kernel.validate_block_ref(&fresh),
        Ok(block),
        "a re-minted capability addresses the new summary"
    );
}

#[test]
fn an_adopted_lifetime_is_only_fenced_once_it_is_written() {
    // Recovery must not write (recovery spec A5), so a lifetime it adopts leaves no
    // durable trace until the next commit. The kernel can refuse every lifetime the
    // store has *recorded*; an adoption that never committed is invisible to the next
    // recovery, and the capability it issued is therefore only fenced by the host's
    // own promise to mint a fresh identity per recovery (spec E1). This test pins the
    // boundary in both directions, so neither half can drift silently.
    let h = hist(4);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    commit_range(&mut host, &h, 1, 0, 1, "the opening pair", 1);

    let point = RecoveryPoint::fencing_only(StoreId(0));
    let before = host.log.clone();
    let adopted = Host::recover(point, h.clone(), host.log.clone(), Incarnation::new(7))
        .expect("a fresh lifetime recovers");
    assert_eq!(adopted.log, before, "recovery writes nothing (recovery spec A5)");
    let capability = adopted.kernel.block_ref(BlockId(1)).expect("the block is live");
    // Nothing committed under lifetime 7: the durable record still ends before it.
    drop(adopted);

    let again = Host::recover(point, h.clone(), host.log.clone(), Incarnation::new(7))
        .expect("nothing durable records lifetime 7");
    assert_eq!(
        again.kernel.state().incarnation,
        Incarnation::new(7),
        "the kernel cannot refuse a lifetime it never recorded"
    );
    assert_eq!(
        again.kernel.validate_block_ref(&capability),
        Ok(BlockId(1)),
        "and therefore cannot fence the capability that lifetime issued"
    );
    drop(again);

    // Once the lifetime commits, the ledger has it and the next recovery refuses it.
    let mut written =
        Host::recover(point, h.clone(), host.log.clone(), Incarnation::new(8)).expect("recovers");
    commit_range(&mut written, &h, 2, 2, 3, "a later pair", 1);
    let refusal = Host::recover(point, h.clone(), written.log.clone(), Incarnation::new(8));
    assert!(
        matches!(
            refusal,
            Err(RecoverError::IdentityReuse { incarnation }) if incarnation == Incarnation::new(8)
        ),
        "a lifetime that has written is refused: {:?}",
        refusal.err()
    );
}

#[test]
fn a_payload_whose_current_lifetime_is_unrecorded_is_refused() {
    // The ledger is only load-bearing if loading checks it: a journal payload can be
    // edited outside the kernel, and a payload whose current lifetime is absent from
    // its own ledger would be a state wearing a tag nobody recorded. Loading must
    // fail closed rather than hand that lifetime back as current.
    let h = hist(3);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    commit_range(&mut host, &h, 1, 0, 1, "pair", 1);

    let mut corrupt = host.kernel.state().clone();
    let rev = CommitRev(corrupt.commit_rev.0 + 1);
    corrupt.commit_rev = rev;
    corrupt.incarnation = Incarnation::new(99); // worn, never spent
    let mut log = host.log.clone();
    log.push(Kind::Payload { state: corrupt });
    log.push(Kind::Commit { commit_rev: rev });

    let err = Host::recover(RecoveryPoint::fencing_only(StoreId(0)), h, log, Incarnation::new(4))
        .expect_err("a lifetime the record does not carry is not a recoverable state");
    assert!(
        matches!(
            err,
            RecoverError::InvalidState(Fault::Defect(Defect::LifetimeUnrecorded { incarnation }))
                if incarnation == Incarnation::new(99)
        ),
        "got {err:?}"
    );
}

#[test]
fn the_trusted_assembler_route_exists() {
    // `crate::identity::adopt` is private, so the supported way into a recovered
    // kernel is `Host::recover`. The remaining route is the host's own: `State`'s
    // fields are public and `Kernel::from_state` adopts a state verbatim, so a
    // caller that can build a `State` can put a spent lifetime back on a kernel.
    // That is the trusted-assembler boundary of §5.12, and this test pins it in the
    // direction that matters for the documents: the route exists today, so no text
    // may claim the fence is closed while the surface is open.
    let h = hist(3);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let block = commit_range(&mut host, &h, 1, 0, 1, "pair", 1);
    let first = host.kernel.identity().1;
    assert!(
        host.kernel.state().spent.contains(&first),
        "the bootstrap lifetime is recorded"
    );

    let mut forged = host.kernel.state().clone();
    forged.incarnation = first;
    let assembled = acp_txn::kernel::Kernel::from_state(forged)
        .expect("from_state is the trusted assembler: it adopts the state it is given");
    let capability = assembled.block_ref(block).expect("the block is live");
    assert_eq!(
        assembled.validate_block_ref(&capability),
        Ok(block),
        "so a capability from the assembled lifetime validates, which is why §5.12 calls this a residual"
    );
}
